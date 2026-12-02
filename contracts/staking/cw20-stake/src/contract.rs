#[cfg(not(feature = "library"))]
use cosmwasm_std::entry_point;

use cosmwasm_std::{
    from_json, to_json_binary, Addr, Binary, Deps, DepsMut, Empty, Env, MessageInfo, Reply,
    Response, StdError, StdResult, Uint128,
};
use cw2::{get_contract_version, set_contract_version, ContractVersion};
use cw20::{Cw20ReceiveMsg, TokenInfoResponse};
pub use cw20_base::allowances::{
    execute_burn_from, execute_decrease_allowance, execute_increase_allowance, execute_send_from,
    execute_transfer_from, query_allowance,
};
pub use cw20_base::contract::{
    execute_burn, execute_mint, execute_send, execute_transfer, execute_update_marketing,
    execute_upload_logo, query_balance, query_download_logo, query_marketing_info, query_minter,
    query_token_info,
};
pub use cw20_base::enumerable::{query_all_accounts, query_owner_allowances};
use cw_controllers::ClaimsResponse;
use cw_utils::Duration;
use dao_hooks::stake::{handle_stake_hook_reply, stake_hook_msgs, unstake_hook_msgs};
use dao_voting::duration::validate_duration;
use semver::Version;

use crate::math;
use crate::msg::{
    ExecuteMsg, GetHooksResponse, InstantiateMsg, ListStakersResponse, MigrateMsg, QueryMsg,
    ReceiveMsg, StakedBalanceAtHeightResponse, StakedValueResponse, StakerBalanceResponse,
    TotalStakedAtHeightResponse, TotalValueResponse,
};
use crate::state::{
    load_virtual_offset, Config, BALANCE, CLAIMS, CONFIG, HOOKS, MAX_CLAIMS, STAKED_BALANCES,
    STAKED_TOTAL, VIRTUAL_OFFSET,
};
use crate::ContractError;

pub(crate) const CONTRACT_NAME: &str = "crates.io:cw20-stake";
pub(crate) const CONTRACT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn instantiate(
    deps: DepsMut,
    env: Env,
    _info: MessageInfo,
    msg: InstantiateMsg,
) -> Result<Response<Empty>, ContractError> {
    cw_ownable::initialize_owner(deps.storage, deps.api, msg.owner.as_deref())?;
    // Smoke test that the provided cw20 contract responds to a
    // token_info query. It is not possible to determine if the
    // contract implements the entire cw20 standard and runtime,
    // though this provides some protection against mistakes where the
    // wrong address is provided.
    let token_address = deps.api.addr_validate(&msg.token_address)?;
    let token_info: TokenInfoResponse = deps
        .querier
        .query_wasm_smart(&token_address, &cw20::Cw20QueryMsg::TokenInfo {})
        .map_err(|_| ContractError::InvalidCw20 {})?;
    VIRTUAL_OFFSET.save(
        deps.storage,
        &math::virtual_offset_for_decimals(token_info.decimals),
    )?;

    validate_duration(msg.unstaking_duration)?;
    let config = Config {
        token_address,
        unstaking_duration: msg.unstaking_duration,
    };
    CONFIG.save(deps.storage, &config)?;

    // Initialize state to zero. We do this instead of using
    // `unwrap_or_default` where this is used as it protects us
    // against a scenerio where state is cleared by a bad actor and
    // `unwrap_or_default` carries on.
    STAKED_TOTAL.save(deps.storage, &Uint128::zero(), env.block.height)?;
    BALANCE.save(deps.storage, &Uint128::zero())?;

    set_contract_version(deps.storage, CONTRACT_NAME, CONTRACT_VERSION)?;

    Ok(Response::new())
}

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn execute(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    msg: ExecuteMsg,
) -> Result<Response<Empty>, ContractError> {
    match msg {
        ExecuteMsg::Receive(msg) => execute_receive(deps, env, info, msg),
        ExecuteMsg::Unstake { amount } => execute_unstake(deps, env, info, amount),
        ExecuteMsg::Claim {} => execute_claim(deps, env, info),
        ExecuteMsg::UpdateConfig { duration } => execute_update_config(info, deps, duration),
        ExecuteMsg::AddHook { addr } => execute_add_hook(deps, env, info, addr),
        ExecuteMsg::RemoveHook { addr } => execute_remove_hook(deps, env, info, addr),
        ExecuteMsg::UpdateOwnership(action) => execute_update_owner(deps, info, env, action),
    }
}

pub fn execute_update_config(
    info: MessageInfo,
    deps: DepsMut,
    duration: Option<Duration>,
) -> Result<Response, ContractError> {
    cw_ownable::assert_owner(deps.storage, &info.sender)?;

    validate_duration(duration)?;

    CONFIG.update(deps.storage, |mut config| -> Result<Config, StdError> {
        config.unstaking_duration = duration;
        Ok(config)
    })?;

    Ok(Response::new()
        .add_attribute("action", "update_config")
        .add_attribute(
            "unstaking_duration",
            duration
                .map(|d| format!("{d}"))
                .unwrap_or_else(|| "none".to_string()),
        ))
}

pub fn execute_receive(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    wrapper: Cw20ReceiveMsg,
) -> Result<Response, ContractError> {
    let config = CONFIG.load(deps.storage)?;
    if info.sender != config.token_address {
        return Err(ContractError::InvalidToken {
            received: info.sender,
            expected: config.token_address,
        });
    }
    let msg: ReceiveMsg = from_json(&wrapper.msg)?;
    let sender = deps.api.addr_validate(&wrapper.sender)?;
    match msg {
        ReceiveMsg::Stake {} => execute_stake(deps, env, sender, wrapper.amount),
        ReceiveMsg::Fund {} => execute_fund(deps, env, &sender, wrapper.amount),
    }
}

pub fn execute_stake(
    deps: DepsMut,
    env: Env,
    sender: Addr,
    amount: Uint128,
) -> Result<Response, ContractError> {
    let balance = BALANCE.load(deps.storage)?;
    let staked_total = STAKED_TOTAL.load(deps.storage)?;
    let offset = load_virtual_offset(deps.storage)?;
    let amount_to_stake = math::amount_to_stake(staked_total, balance, amount, offset);
    // the tokens would be added to the pool without giving the sender
    // any shares or voting power.
    if amount_to_stake.is_zero() {
        return Err(ContractError::StakeTooSmall {});
    }
    let new_balance = balance.checked_add(amount).map_err(StdError::overflow)?;
    STAKED_BALANCES.update(
        deps.storage,
        &sender,
        env.block.height,
        |bal| -> StdResult<Uint128> { Ok(bal.unwrap_or_default().checked_add(amount_to_stake)?) },
    )?;
    STAKED_TOTAL.update(
        deps.storage,
        env.block.height,
        |total| -> StdResult<Uint128> {
            // Initialized during instantiate - OK to unwrap.
            Ok(total.unwrap().checked_add(amount_to_stake)?)
        },
    )?;
    BALANCE.save(deps.storage, &new_balance)?;
    let hook_msgs = stake_hook_msgs(HOOKS, deps.storage, sender.clone(), amount_to_stake)?;
    Ok(Response::new()
        .add_submessages(hook_msgs)
        .add_attribute("action", "stake")
        .add_attribute("from", sender)
        .add_attribute("amount", amount))
}

pub fn execute_unstake(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    amount: Uint128,
) -> Result<Response, ContractError> {
    let config = CONFIG.load(deps.storage)?;
    let balance = BALANCE.load(deps.storage)?;
    let staked_total = STAKED_TOTAL.load(deps.storage)?;
    // `amount <= staked_total` is the invariant `amount_to_claim`
    // needs. the other two checks guard behaviour.
    if staked_total.is_zero() {
        return Err(ContractError::NothingStaked {});
    }
    if amount.saturating_add(balance) == Uint128::MAX {
        return Err(ContractError::Cw20InvaraintViolation {});
    }
    if amount > staked_total {
        return Err(ContractError::ImpossibleUnstake {});
    }
    let offset = load_virtual_offset(deps.storage)?;
    let amount_to_claim = math::amount_to_claim(staked_total, balance, amount, offset);
    STAKED_BALANCES.update(
        deps.storage,
        &info.sender,
        env.block.height,
        |bal| -> StdResult<Uint128> { Ok(bal.unwrap_or_default().checked_sub(amount)?) },
    )?;
    STAKED_TOTAL.update(
        deps.storage,
        env.block.height,
        |total| -> StdResult<Uint128> {
            // Initialized during instantiate - OK to unwrap.
            Ok(total.unwrap().checked_sub(amount)?)
        },
    )?;
    let new_balance = if amount == staked_total {
        // the last stake has left. whatever remains is the value held
        // by the virtual shares (see `math::virtual_offset_for_decimals`). stop
        // tracking it so it stays locked in the contract. otherwise the
        // next staker into the empty pool, minted 1:1, would collect
        // it, and an inflation attacker could recover their donation.
        Uint128::zero()
    } else {
        balance
            .checked_sub(amount_to_claim)
            .map_err(StdError::overflow)?
    };
    BALANCE.save(deps.storage, &new_balance)?;
    let hook_msgs = unstake_hook_msgs(HOOKS, deps.storage, info.sender.clone(), amount)?;
    match config.unstaking_duration {
        None => {
            let cw_send_msg = cw20::Cw20ExecuteMsg::Transfer {
                recipient: info.sender.to_string(),
                amount: amount_to_claim,
            };
            let wasm_msg = cosmwasm_std::WasmMsg::Execute {
                contract_addr: config.token_address.to_string(),
                msg: to_json_binary(&cw_send_msg)?,
                funds: vec![],
            };
            Ok(Response::new()
                .add_message(wasm_msg)
                .add_submessages(hook_msgs)
                .add_attribute("action", "unstake")
                .add_attribute("from", info.sender)
                .add_attribute("amount", amount)
                .add_attribute("claim_duration", "None"))
        }
        Some(duration) => {
            let outstanding_claims = CLAIMS.query_claims(deps.as_ref(), &info.sender)?.claims;
            if outstanding_claims.len() + 1 > MAX_CLAIMS as usize {
                return Err(ContractError::TooManyClaims {});
            }

            CLAIMS.create_claim(
                deps.storage,
                &info.sender,
                amount_to_claim,
                duration.after(&env.block),
            )?;
            Ok(Response::new()
                .add_attribute("action", "unstake")
                .add_submessages(hook_msgs)
                .add_attribute("from", info.sender)
                .add_attribute("amount", amount)
                .add_attribute("claim_duration", format!("{duration}")))
        }
    }
}

pub fn execute_claim(
    deps: DepsMut,
    _env: Env,
    info: MessageInfo,
) -> Result<Response, ContractError> {
    let release = CLAIMS.claim_tokens(deps.storage, &info.sender, &_env.block, None)?;
    if release.is_zero() {
        return Err(ContractError::NothingToClaim {});
    }
    let config = CONFIG.load(deps.storage)?;
    let cw_send_msg = cw20::Cw20ExecuteMsg::Transfer {
        recipient: info.sender.to_string(),
        amount: release,
    };
    let wasm_msg = cosmwasm_std::WasmMsg::Execute {
        contract_addr: config.token_address.to_string(),
        msg: to_json_binary(&cw_send_msg)?,
        funds: vec![],
    };
    Ok(Response::new()
        .add_message(wasm_msg)
        .add_attribute("action", "claim")
        .add_attribute("from", info.sender)
        .add_attribute("amount", release))
}

pub fn execute_fund(
    deps: DepsMut,
    _env: Env,
    sender: &Addr,
    amount: Uint128,
) -> Result<Response, ContractError> {
    // with nothing staked there is no one to receive the rewards, and
    // the first staker would take them all.
    if STAKED_TOTAL.load(deps.storage)?.is_zero() {
        return Err(ContractError::FundWhileNothingStaked {});
    }
    BALANCE.update(deps.storage, |balance| -> StdResult<_> {
        balance.checked_add(amount).map_err(StdError::overflow)
    })?;
    Ok(Response::new()
        .add_attribute("action", "fund")
        .add_attribute("from", sender)
        .add_attribute("amount", amount))
}

pub fn execute_add_hook(
    deps: DepsMut,
    _env: Env,
    info: MessageInfo,
    addr: String,
) -> Result<Response, ContractError> {
    cw_ownable::assert_owner(deps.storage, &info.sender)?;
    let hook = deps.api.addr_validate(&addr)?;
    HOOKS.add_hook(deps.storage, hook)?;
    Ok(Response::new()
        .add_attribute("action", "add_hook")
        .add_attribute("hook", addr))
}

pub fn execute_remove_hook(
    deps: DepsMut,
    _env: Env,
    info: MessageInfo,
    addr: String,
) -> Result<Response, ContractError> {
    cw_ownable::assert_owner(deps.storage, &info.sender)?;
    let hook = deps.api.addr_validate(&addr)?;
    HOOKS.remove_hook(deps.storage, hook)?;
    Ok(Response::new()
        .add_attribute("action", "remove_hook")
        .add_attribute("hook", addr))
}

pub fn execute_update_owner(
    deps: DepsMut,
    info: MessageInfo,
    env: Env,
    action: cw_ownable::Action,
) -> Result<Response, ContractError> {
    let ownership = cw_ownable::update_ownership(deps, &env.block, &info.sender, action)?;
    Ok(Response::default().add_attributes(ownership.into_attributes()))
}

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn query(deps: Deps, env: Env, msg: QueryMsg) -> StdResult<Binary> {
    match msg {
        QueryMsg::GetConfig {} => to_json_binary(&query_config(deps)?),
        QueryMsg::StakedBalanceAtHeight { address, height } => {
            to_json_binary(&query_staked_balance_at_height(deps, env, address, height)?)
        }
        QueryMsg::TotalStakedAtHeight { height } => {
            to_json_binary(&query_total_staked_at_height(deps, env, height)?)
        }
        QueryMsg::StakedValue { address } => {
            to_json_binary(&query_staked_value(deps, env, address)?)
        }
        QueryMsg::TotalValue {} => to_json_binary(&query_total_value(deps, env)?),
        QueryMsg::Claims { address } => to_json_binary(&query_claims(deps, address)?),
        QueryMsg::GetHooks {} => to_json_binary(&query_hooks(deps)?),
        QueryMsg::ListStakers { start_after, limit } => {
            query_list_stakers(deps, start_after, limit)
        }
        QueryMsg::Ownership {} => to_json_binary(&cw_ownable::get_ownership(deps.storage)?),
    }
}

pub fn query_staked_balance_at_height(
    deps: Deps,
    env: Env,
    address: String,
    height: Option<u64>,
) -> StdResult<StakedBalanceAtHeightResponse> {
    let address = deps.api.addr_validate(&address)?;
    let height = height.unwrap_or(env.block.height);
    let balance = STAKED_BALANCES
        .may_load_at_height(deps.storage, &address, height)?
        .unwrap_or_default();
    Ok(StakedBalanceAtHeightResponse { balance, height })
}

pub fn query_total_staked_at_height(
    deps: Deps,
    _env: Env,
    height: Option<u64>,
) -> StdResult<TotalStakedAtHeightResponse> {
    let height = height.unwrap_or(_env.block.height);
    let total = STAKED_TOTAL
        .may_load_at_height(deps.storage, height)?
        .unwrap_or_default();
    Ok(TotalStakedAtHeightResponse { total, height })
}

pub fn query_staked_value(
    deps: Deps,
    _env: Env,
    address: String,
) -> StdResult<StakedValueResponse> {
    let address = deps.api.addr_validate(&address)?;
    let balance = BALANCE.load(deps.storage).unwrap_or_default();
    let staked = STAKED_BALANCES
        .load(deps.storage, &address)
        .unwrap_or_default();
    let total = STAKED_TOTAL.load(deps.storage)?;
    if balance == Uint128::zero() || staked == Uint128::zero() || total == Uint128::zero() {
        Ok(StakedValueResponse {
            value: Uint128::zero(),
        })
    } else {
        // matches what unstaking `staked` would return. staked <=
        // total, which is the invariant for `amount_to_claim`.
        let value =
            math::amount_to_claim(total, balance, staked, load_virtual_offset(deps.storage)?);
        Ok(StakedValueResponse { value })
    }
}

pub fn query_total_value(deps: Deps, _env: Env) -> StdResult<TotalValueResponse> {
    let balance = BALANCE.load(deps.storage)?;
    Ok(TotalValueResponse { total: balance })
}

pub fn query_config(deps: Deps) -> StdResult<Config> {
    let config = CONFIG.load(deps.storage)?;
    Ok(config)
}

pub fn query_claims(deps: Deps, address: String) -> StdResult<ClaimsResponse> {
    CLAIMS.query_claims(deps, &deps.api.addr_validate(&address)?)
}

pub fn query_hooks(deps: Deps) -> StdResult<GetHooksResponse> {
    Ok(GetHooksResponse {
        hooks: HOOKS.query_hooks(deps)?.hooks,
    })
}

pub fn query_list_stakers(
    deps: Deps,
    start_after: Option<String>,
    limit: Option<u32>,
) -> StdResult<Binary> {
    let start_at = start_after
        .map(|addr| deps.api.addr_validate(&addr))
        .transpose()?;

    let stakers = cw_paginate_storage::paginate_snapshot_map(
        deps,
        &STAKED_BALANCES,
        start_at.as_ref(),
        limit,
        cosmwasm_std::Order::Ascending,
    )?;

    let stakers = stakers
        .into_iter()
        .map(|(address, balance)| StakerBalanceResponse {
            address: address.into_string(),
            balance,
        })
        .collect();

    to_json_binary(&ListStakersResponse { stakers })
}

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn reply(deps: DepsMut, _env: Env, msg: Reply) -> Result<Response, ContractError> {
    // hook failures must never block staking or unstaking, and must not remove
    // the hook. record the failure and let the transaction succeed.
    handle_stake_hook_reply(HOOKS, deps.as_ref(), &msg)?
        .ok_or(ContractError::UnknownReplyId { id: msg.id })
}

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn migrate(deps: DepsMut, env: Env, msg: MigrateMsg) -> Result<Response, ContractError> {
    use cw20_stake_v1 as v1;

    // Only v2 and later contracts store their config under the v2 key. A
    // contract migrated from v1 still holds its stale v1 config, so this, not
    // the v1 config, tells the two apart.
    let is_v1 = CONFIG.may_load(deps.storage)?.is_none();

    match msg {
        MigrateMsg::FromV1 {} => {
            // Re-running the v1 migration on a v2 contract would reset its
            // owner to the stale v1 owner. v1 contracts were deployed under
            // more than one contract name, so the stored name and version are
            // not checked here.
            if !is_v1 {
                return Err(ContractError::AlreadyMigrated {});
            }

            let config = v1::state::CONFIG.load(deps.storage)?;
            cw_ownable::initialize_owner(
                deps.storage,
                deps.api,
                config.owner.map(|a| a.into_string()).as_deref(),
            )?;
            let config = Config {
                token_address: config.token_address,
                unstaking_duration: config.unstaking_duration.map(|duration| match duration {
                    cw_utils_v1::Duration::Time(t) => Duration::Time(t),
                    cw_utils_v1::Duration::Height(h) => Duration::Height(h),
                }),
            };
            CONFIG.save(deps.storage, &config)?;
        }
        MigrateMsg::FromCompatible {} => {
            if is_v1 {
                return Err(ContractError::MigrateFromV1Required {});
            }

            let ContractVersion { contract, version } = get_contract_version(deps.storage)?;
            if contract != CONTRACT_NAME {
                return Err(ContractError::MigrationErrorIncorrectContract {
                    expected: CONTRACT_NAME.to_string(),
                    actual: contract,
                });
            }

            // Migrating from a version to a new one implies that the new
            // version must be newer.
            let storage_version: Version = version.parse()?;
            let new_version: Version = CONTRACT_VERSION.parse()?;
            if storage_version >= new_version {
                return Err(ContractError::AlreadyMigrated {});
            }
        }
    }

    // set the virtual offset used against share inflation from the
    // token's decimals. for an existing pool with rewards this moves
    // the share price by a rounding-sized amount: the virtual shares
    // hold about offset / (staked_total + offset) of the rewards. a pool
    // with only a few base units staked but a large reward balance (the
    // state an inflation attack leaves behind) hands most of those
    // rewards to the locked virtual shares.
    let token_address = CONFIG.load(deps.storage)?.token_address;
    let token_info: TokenInfoResponse = deps
        .querier
        .query_wasm_smart(&token_address, &cw20::Cw20QueryMsg::TokenInfo {})?;
    VIRTUAL_OFFSET.save(
        deps.storage,
        &math::virtual_offset_for_decimals(token_info.decimals),
    )?;

    set_contract_version(deps.storage, CONTRACT_NAME, CONTRACT_VERSION)?;

    return_unstaked_balance(deps, &env, &token_address)
}

/// Sends a reward balance held while nothing is staked to the owner,
/// after starting a missing total staked and balance at zero.
///
/// earlier versions accepted `Fund` with nothing staked, leaving the
/// pool with a balance but no shares. the first staker into that pool
/// would be minted shares 1:1 and collect the whole balance. the owner
/// of a DAO's staking contract is the DAO (`dao-voting-cw20-staked`
/// instantiates it with the DAO as owner, and only the owner can hand
/// ownership on), so the balance goes back to it.
///
/// with no owner there is no one to trust with the tokens, so the
/// balance is left in place and only reported.
///
/// pending claims are not part of `BALANCE` (unstaking moves the
/// claimed amount out of it), so this never moves tokens owed to
/// unstakers. pools with anything staked are left alone.
fn return_unstaked_balance(
    deps: DepsMut,
    env: &Env,
    token_address: &Addr,
) -> Result<Response, ContractError> {
    // v1 only wrote these on first use, and this version expects them
    // to exist (staking into a v1 pool that was never staked into would
    // fail without it), so start them at zero.
    let staked_total = match STAKED_TOTAL.may_load(deps.storage)? {
        Some(total) => total,
        None => {
            STAKED_TOTAL.save(deps.storage, &Uint128::zero(), env.block.height)?;
            Uint128::zero()
        }
    };
    let balance = match BALANCE.may_load(deps.storage)? {
        Some(balance) => balance,
        None => {
            BALANCE.save(deps.storage, &Uint128::zero())?;
            Uint128::zero()
        }
    };
    if !staked_total.is_zero() || balance.is_zero() {
        return Ok(Response::default());
    }

    match cw_ownable::get_ownership(deps.storage)?.owner {
        Some(owner) => {
            BALANCE.save(deps.storage, &Uint128::zero())?;
            let transfer = cosmwasm_std::WasmMsg::Execute {
                contract_addr: token_address.to_string(),
                msg: to_json_binary(&cw20::Cw20ExecuteMsg::Transfer {
                    recipient: owner.to_string(),
                    amount: balance,
                })?,
                funds: vec![],
            };
            Ok(Response::default()
                .add_message(transfer)
                .add_attribute("unstaked_balance_returned", balance)
                .add_attribute("unstaked_balance_recipient", owner))
        }
        None => Ok(Response::default().add_attribute("unstaked_balance_kept", balance)),
    }
}
