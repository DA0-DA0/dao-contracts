use anyhow::Result as AnyResult;
use cosmwasm_std::testing::{mock_dependencies, mock_env, mock_info};
use cosmwasm_std::{
    attr, to_json_binary, Addr, MessageInfo, Reply, SubMsgResponse, SubMsgResult, Uint128, WasmMsg,
};
use cw20::Cw20Coin;
use cw_controllers::{Claim, ClaimsResponse};
use cw_multi_test::{next_block, App, AppResponse, Executor};
use cw_ownable::{Action, Ownership, OwnershipError};
use cw_utils::Duration;
use cw_utils::Expiration::AtHeight;
use dao_testing::contracts::{cw20_base_contract, cw20_stake_contract, v1::cw20_stake_v1_contract};
use dao_voting::duration::UnstakingDurationError;
use std::borrow::BorrowMut;

use crate::msg::{
    ExecuteMsg, ListStakersResponse, MigrateMsg, QueryMsg, ReceiveMsg,
    StakedBalanceAtHeightResponse, StakedValueResponse, StakerBalanceResponse,
    TotalStakedAtHeightResponse, TotalValueResponse,
};
use crate::state::{Config, MAX_CLAIMS};
use cw20_stake::ContractError;

use cw20_stake_v1 as v1;

const ADDR1: &str = "addr0001";
const ADDR2: &str = "addr0002";
const ADDR3: &str = "addr0003";
const ADDR4: &str = "addr0004";
const OWNER: &str = "owner";

#[test]
fn stake_hook_reply_error_is_non_fatal_and_observable() {
    let mut deps = mock_dependencies();
    let response = crate::contract::reply(
        deps.as_mut(),
        mock_env(),
        Reply {
            id: dao_hooks::stake::STAKE_HOOK_REPLY_ID_BASE,
            result: SubMsgResult::Err("codespace: wasm, code: 5".to_string()),
        },
    )
    .unwrap();

    assert_eq!(
        response.attributes,
        vec![
            attr("action", "stake_hook_failed"),
            attr("hook", "stake"),
            attr("addr", "unknown"),
            attr("error", "codespace: wasm, code: 5"),
        ]
    );
}

#[test]
fn stake_hook_reply_success_is_empty() {
    let mut deps = mock_dependencies();
    let response = crate::contract::reply(
        deps.as_mut(),
        mock_env(),
        Reply {
            id: dao_hooks::stake::UNSTAKE_HOOK_REPLY_ID_BASE,
            result: SubMsgResult::Ok(SubMsgResponse {
                events: vec![],
                data: None,
            }),
        },
    )
    .unwrap();

    assert!(response.attributes.is_empty());
}

#[test]
fn unknown_reply_id_is_rejected() {
    let mut deps = mock_dependencies();
    let err = crate::contract::reply(
        deps.as_mut(),
        mock_env(),
        Reply {
            id: 99,
            result: SubMsgResult::Err("irrelevant".to_string()),
        },
    )
    .unwrap_err();

    assert_eq!(err, crate::ContractError::UnknownReplyId { id: 99 });
}

fn mock_app() -> App {
    App::default()
}

fn get_balance<T: Into<String>, U: Into<String>>(
    app: &App,
    contract_addr: T,
    address: U,
) -> Uint128 {
    let msg = cw20::Cw20QueryMsg::Balance {
        address: address.into(),
    };
    let result: cw20::BalanceResponse = app.wrap().query_wasm_smart(contract_addr, &msg).unwrap();
    result.balance
}

fn instantiate_cw20(app: &mut App, initial_balances: Vec<Cw20Coin>) -> Addr {
    instantiate_cw20_with_decimals(app, initial_balances, 6)
}

fn instantiate_cw20_with_decimals(
    app: &mut App,
    initial_balances: Vec<Cw20Coin>,
    decimals: u8,
) -> Addr {
    let cw20_id = app.store_code(cw20_base_contract());
    let msg = cw20_base::msg::InstantiateMsg {
        name: String::from("Test"),
        symbol: String::from("TEST"),
        decimals,
        initial_balances,
        mint: None,
        marketing: None,
    };

    app.instantiate_contract(cw20_id, Addr::unchecked(ADDR1), &msg, &[], "cw20", None)
        .unwrap()
}

fn instantiate_staking(app: &mut App, cw20: Addr, unstaking_duration: Option<Duration>) -> Addr {
    let staking_code_id = app.store_code(cw20_stake_contract());
    let msg = crate::msg::InstantiateMsg {
        owner: Some(OWNER.to_string()),
        token_address: cw20.to_string(),
        unstaking_duration,
    };
    app.instantiate_contract(
        staking_code_id,
        Addr::unchecked(ADDR1),
        &msg,
        &[],
        "staking",
        Some("admin".to_string()),
    )
    .unwrap()
}

fn setup_test_case(
    app: &mut App,
    initial_balances: Vec<Cw20Coin>,
    unstaking_duration: Option<Duration>,
) -> (Addr, Addr) {
    setup_test_case_with_decimals(app, initial_balances, unstaking_duration, 6)
}

/// Like `setup_test_case`, with a token of `decimals` decimals. The
/// virtual offset is `10^min(decimals, 6)`.
fn setup_test_case_with_decimals(
    app: &mut App,
    initial_balances: Vec<Cw20Coin>,
    unstaking_duration: Option<Duration>,
    decimals: u8,
) -> (Addr, Addr) {
    // Instantiate cw20 contract
    let cw20_addr = instantiate_cw20_with_decimals(app, initial_balances, decimals);
    app.update_block(next_block);
    // Instantiate staking contract
    let staking_addr = instantiate_staking(app, cw20_addr.clone(), unstaking_duration);
    app.update_block(next_block);
    (staking_addr, cw20_addr)
}

fn query_staked_balance<T: Into<String>, U: Into<String>>(
    app: &App,
    contract_addr: T,
    address: U,
) -> Uint128 {
    let msg = QueryMsg::StakedBalanceAtHeight {
        address: address.into(),
        height: None,
    };
    let result: StakedBalanceAtHeightResponse =
        app.wrap().query_wasm_smart(contract_addr, &msg).unwrap();
    result.balance
}

fn query_config<T: Into<String>>(app: &App, contract_addr: T) -> Config {
    let msg = QueryMsg::GetConfig {};
    app.wrap().query_wasm_smart(contract_addr, &msg).unwrap()
}

fn query_owner<T: Into<String>>(app: &App, contract: T) -> Ownership<Addr> {
    app.wrap()
        .query_wasm_smart(contract, &QueryMsg::Ownership {})
        .unwrap()
}

fn query_virtual_offset(app: &App, contract_addr: &Addr) -> Option<Uint128> {
    app.wrap()
        .query_wasm_raw(contract_addr, b"virtual_offset".as_slice())
        .unwrap()
        .map(|raw| cosmwasm_std::from_json(raw).unwrap())
}

fn query_total_staked<T: Into<String>>(app: &App, contract_addr: T) -> Uint128 {
    let msg = QueryMsg::TotalStakedAtHeight { height: None };
    let result: TotalStakedAtHeightResponse =
        app.wrap().query_wasm_smart(contract_addr, &msg).unwrap();
    result.total
}

fn query_staked_value<T: Into<String>, U: Into<String>>(
    app: &App,
    contract_addr: T,
    address: U,
) -> Uint128 {
    let msg = QueryMsg::StakedValue {
        address: address.into(),
    };
    let result: StakedValueResponse = app.wrap().query_wasm_smart(contract_addr, &msg).unwrap();
    result.value
}

fn query_total_value<T: Into<String>>(app: &App, contract_addr: T) -> Uint128 {
    let msg = QueryMsg::TotalValue {};
    let result: TotalValueResponse = app.wrap().query_wasm_smart(contract_addr, &msg).unwrap();
    result.total
}

fn query_claims<T: Into<String>, U: Into<String>>(
    app: &App,
    contract_addr: T,
    address: U,
) -> Vec<Claim> {
    let msg = QueryMsg::Claims {
        address: address.into(),
    };
    let result: ClaimsResponse = app.wrap().query_wasm_smart(contract_addr, &msg).unwrap();
    result.claims
}

fn stake_tokens(
    app: &mut App,
    staking_addr: &Addr,
    cw20_addr: &Addr,
    info: MessageInfo,
    amount: Uint128,
) -> AnyResult<AppResponse> {
    let msg = cw20::Cw20ExecuteMsg::Send {
        contract: staking_addr.to_string(),
        amount,
        msg: to_json_binary(&ReceiveMsg::Stake {}).unwrap(),
    };
    app.execute_contract(info.sender, cw20_addr.clone(), &msg, &[])
}

fn update_config(
    app: &mut App,
    staking_addr: &Addr,
    info: MessageInfo,
    duration: Option<Duration>,
) -> AnyResult<AppResponse> {
    let msg = ExecuteMsg::UpdateConfig { duration };
    app.execute_contract(info.sender, staking_addr.clone(), &msg, &[])
}

fn unstake_tokens(
    app: &mut App,
    staking_addr: &Addr,
    info: MessageInfo,
    amount: Uint128,
) -> AnyResult<AppResponse> {
    let msg = ExecuteMsg::Unstake { amount };
    app.execute_contract(info.sender, staking_addr.clone(), &msg, &[])
}

fn claim_tokens(app: &mut App, staking_addr: &Addr, info: MessageInfo) -> AnyResult<AppResponse> {
    let msg = ExecuteMsg::Claim {};
    app.execute_contract(info.sender, staking_addr.clone(), &msg, &[])
}

#[test]
#[should_panic(expected = "Invalid unstaking duration, unstaking duration cannot be 0")]
fn test_instantiate_invalid_unstaking_duration() {
    let mut app = mock_app();
    let amount1 = Uint128::from(100u128);
    let _token_address = Addr::unchecked("token_address");
    let initial_balances = vec![Cw20Coin {
        address: ADDR1.to_string(),
        amount: amount1,
    }];
    let (_staking_addr, _cw20_addr) =
        setup_test_case(&mut app, initial_balances, Some(Duration::Height(0)));
}

#[test]
#[should_panic(expected = "Provided cw20 errored in response to TokenInfo query")]
fn test_instantiate_with_non_cw20_token() {
    let app = &mut mock_app();
    instantiate_staking(app, Addr::unchecked("ekez"), None);
}

#[test]
fn test_update_config() {
    let mut app = mock_app();
    let amount1 = Uint128::from(100u128);
    let initial_balances = vec![Cw20Coin {
        address: ADDR1.to_string(),
        amount: amount1,
    }];
    let (staking_addr, _cw20_addr) = setup_test_case(&mut app, initial_balances, None);

    // Owner can update configuration.
    let info = mock_info(OWNER, &[]);
    update_config(&mut app, &staking_addr, info, Some(Duration::Height(1234))).unwrap();
    let config = query_config(&app, &staking_addr);
    assert_eq!(config.unstaking_duration, Some(Duration::Height(1234)));

    // Non owner may not update configuration.
    let info = mock_info(ADDR1, &[]);
    let err: ContractError = update_config(&mut app, &staking_addr, info, None)
        .unwrap_err()
        .downcast()
        .unwrap();
    assert_eq!(err, ContractError::Ownership(OwnershipError::NotOwner));

    // Zero durations not allowed.
    let info = mock_info(OWNER, &[]);
    let err: ContractError =
        update_config(&mut app, &staking_addr, info, Some(Duration::Height(0)))
            .unwrap_err()
            .downcast()
            .unwrap();
    assert_eq!(
        err,
        ContractError::UnstakingDurationError(UnstakingDurationError::InvalidUnstakingDuration {})
    );

    let info = mock_info(OWNER, &[]);
    let err: ContractError = update_config(&mut app, &staking_addr, info, Some(Duration::Time(0)))
        .unwrap_err()
        .downcast()
        .unwrap();
    assert_eq!(
        err,
        ContractError::UnstakingDurationError(UnstakingDurationError::InvalidUnstakingDuration {})
    );
}

#[test]
fn test_staking() {
    let _deps = mock_dependencies();

    let mut app = mock_app();
    let amount1 = Uint128::from(100u128);
    let _token_address = Addr::unchecked("token_address");
    let initial_balances = vec![Cw20Coin {
        address: ADDR1.to_string(),
        amount: amount1,
    }];
    let (staking_addr, cw20_addr) = setup_test_case(&mut app, initial_balances, None);

    let info = mock_info(ADDR1, &[]);
    let _env = mock_env();

    // Successful bond
    let amount = Uint128::new(50);
    stake_tokens(&mut app, &staking_addr, &cw20_addr, info.clone(), amount).unwrap();

    // Very important that this balances is not reflected until
    // the next block. This protects us from flash loan hostile
    // takeovers.
    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR1.to_string()),
        Uint128::zero()
    );

    app.update_block(next_block);

    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR1.to_string()),
        Uint128::from(50u128)
    );
    assert_eq!(
        query_total_staked(&app, &staking_addr),
        Uint128::from(50u128)
    );
    assert_eq!(
        get_balance(&app, &cw20_addr, ADDR1.to_string()),
        Uint128::from(50u128)
    );

    // Can't transfer bonded amount
    let msg = cw20::Cw20ExecuteMsg::Transfer {
        recipient: ADDR2.to_string(),
        amount: Uint128::from(51u128),
    };
    let _err = app
        .borrow_mut()
        .execute_contract(info.sender.clone(), cw20_addr.clone(), &msg, &[])
        .unwrap_err();

    // Sucessful transfer of unbonded amount
    let msg = cw20::Cw20ExecuteMsg::Transfer {
        recipient: ADDR2.to_string(),
        amount: Uint128::from(20u128),
    };
    let _res = app
        .borrow_mut()
        .execute_contract(info.sender, cw20_addr.clone(), &msg, &[])
        .unwrap();

    assert_eq!(get_balance(&app, &cw20_addr, ADDR1), Uint128::from(30u128));
    assert_eq!(get_balance(&app, &cw20_addr, ADDR2), Uint128::from(20u128));

    // Addr 2 successful bond
    let info = mock_info(ADDR2, &[]);
    stake_tokens(&mut app, &staking_addr, &cw20_addr, info, Uint128::new(20)).unwrap();

    app.update_block(next_block);

    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR2),
        Uint128::from(20u128)
    );
    assert_eq!(
        query_total_staked(&app, &staking_addr),
        Uint128::from(70u128)
    );
    assert_eq!(get_balance(&app, &cw20_addr, ADDR2), Uint128::zero());

    // Can't unstake more than you have staked
    let info = mock_info(ADDR2, &[]);
    let _err = unstake_tokens(&mut app, &staking_addr, info, Uint128::new(100)).unwrap_err();

    // Successful unstake
    let info = mock_info(ADDR2, &[]);
    let _res = unstake_tokens(&mut app, &staking_addr, info, Uint128::new(10)).unwrap();
    app.update_block(next_block);

    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR2),
        Uint128::from(10u128)
    );
    assert_eq!(
        query_total_staked(&app, &staking_addr),
        Uint128::from(60u128)
    );
    assert_eq!(get_balance(&app, &cw20_addr, ADDR2), Uint128::from(10u128));

    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR1),
        Uint128::from(50u128)
    );
    assert_eq!(get_balance(&app, &cw20_addr, ADDR1), Uint128::from(30u128));
}

#[test]
fn text_max_claims() {
    let mut app = mock_app();
    let amount1 = Uint128::from(MAX_CLAIMS + 1);
    let unstaking_blocks = 1u64;
    let _token_address = Addr::unchecked("token_address");
    let initial_balances = vec![Cw20Coin {
        address: ADDR1.to_string(),
        amount: amount1,
    }];
    let (staking_addr, cw20_addr) = setup_test_case(
        &mut app,
        initial_balances,
        Some(Duration::Height(unstaking_blocks)),
    );

    let info = mock_info(ADDR1, &[]);
    stake_tokens(&mut app, &staking_addr, &cw20_addr, info.clone(), amount1).unwrap();

    // Create the max number of claims
    for _ in 0..MAX_CLAIMS {
        unstake_tokens(&mut app, &staking_addr, info.clone(), Uint128::new(1)).unwrap();
    }

    // Additional unstaking attempts ought to fail.
    unstake_tokens(&mut app, &staking_addr, info.clone(), Uint128::new(1)).unwrap_err();

    // Clear out the claims list.
    app.update_block(next_block);
    claim_tokens(&mut app, &staking_addr, info.clone()).unwrap();

    // Unstaking now allowed again.
    unstake_tokens(&mut app, &staking_addr, info.clone(), Uint128::new(1)).unwrap();
    app.update_block(next_block);
    claim_tokens(&mut app, &staking_addr, info).unwrap();

    assert_eq!(get_balance(&app, &cw20_addr, ADDR1), amount1);
}

#[test]
fn test_unstaking_with_claims() {
    let _deps = mock_dependencies();

    let mut app = mock_app();
    let amount1 = Uint128::from(100u128);
    let unstaking_blocks = 10u64;
    let _token_address = Addr::unchecked("token_address");
    let initial_balances = vec![Cw20Coin {
        address: ADDR1.to_string(),
        amount: amount1,
    }];
    let (staking_addr, cw20_addr) = setup_test_case(
        &mut app,
        initial_balances,
        Some(Duration::Height(unstaking_blocks)),
    );

    let info = mock_info(ADDR1, &[]);

    // Successful bond
    let _res = stake_tokens(&mut app, &staking_addr, &cw20_addr, info, Uint128::new(50)).unwrap();
    app.update_block(next_block);

    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR1),
        Uint128::from(50u128)
    );
    assert_eq!(
        query_total_staked(&app, &staking_addr),
        Uint128::from(50u128)
    );
    assert_eq!(get_balance(&app, &cw20_addr, ADDR1), Uint128::from(50u128));

    // Unstake
    let info = mock_info(ADDR1, &[]);
    let _res = unstake_tokens(&mut app, &staking_addr, info, Uint128::new(10)).unwrap();
    app.update_block(next_block);

    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR1),
        Uint128::from(40u128)
    );
    assert_eq!(
        query_total_staked(&app, &staking_addr),
        Uint128::from(40u128)
    );
    assert_eq!(get_balance(&app, &cw20_addr, ADDR1), Uint128::from(50u128));

    // Cannot claim when nothing is available
    let info = mock_info(ADDR1, &[]);
    let _err: ContractError = claim_tokens(&mut app, &staking_addr, info)
        .unwrap_err()
        .downcast()
        .unwrap();
    assert_eq!(_err, ContractError::NothingToClaim {});

    // Successful claim
    app.update_block(|b| b.height += unstaking_blocks);
    let info = mock_info(ADDR1, &[]);
    let _res = claim_tokens(&mut app, &staking_addr, info).unwrap();
    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR1),
        Uint128::from(40u128)
    );
    assert_eq!(
        query_total_staked(&app, &staking_addr),
        Uint128::from(40u128)
    );
    assert_eq!(get_balance(&app, &cw20_addr, ADDR1), Uint128::from(60u128));

    // Unstake and claim multiple
    let _info = mock_info(ADDR1, &[]);
    let info = mock_info(ADDR1, &[]);
    let _res = unstake_tokens(&mut app, &staking_addr, info, Uint128::new(5)).unwrap();
    app.update_block(next_block);

    let _info = mock_info(ADDR1, &[]);
    let info = mock_info(ADDR1, &[]);
    let _res = unstake_tokens(&mut app, &staking_addr, info, Uint128::new(5)).unwrap();
    app.update_block(next_block);

    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR1),
        Uint128::from(30u128)
    );
    assert_eq!(
        query_total_staked(&app, &staking_addr),
        Uint128::from(30u128)
    );
    assert_eq!(get_balance(&app, &cw20_addr, ADDR1), Uint128::from(60u128));

    app.update_block(|b| b.height += unstaking_blocks);
    let info = mock_info(ADDR1, &[]);
    let _res = claim_tokens(&mut app, &staking_addr, info).unwrap();
    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR1),
        Uint128::from(30u128)
    );
    assert_eq!(
        query_total_staked(&app, &staking_addr),
        Uint128::from(30u128)
    );
    assert_eq!(get_balance(&app, &cw20_addr, ADDR1), Uint128::from(70u128));
}

#[test]
fn multiple_address_staking() {
    let amount1 = Uint128::from(100u128);
    let initial_balances = vec![
        Cw20Coin {
            address: ADDR1.to_string(),
            amount: amount1,
        },
        Cw20Coin {
            address: ADDR2.to_string(),
            amount: amount1,
        },
        Cw20Coin {
            address: ADDR3.to_string(),
            amount: amount1,
        },
        Cw20Coin {
            address: ADDR4.to_string(),
            amount: amount1,
        },
    ];
    let mut app = mock_app();
    let amount1 = Uint128::from(100u128);
    let unstaking_blocks = 10u64;
    let _token_address = Addr::unchecked("token_address");
    let (staking_addr, cw20_addr) = setup_test_case(
        &mut app,
        initial_balances,
        Some(Duration::Height(unstaking_blocks)),
    );

    let info = mock_info(ADDR1, &[]);
    // Successful bond
    let _res = stake_tokens(&mut app, &staking_addr, &cw20_addr, info, amount1).unwrap();
    app.update_block(next_block);

    let info = mock_info(ADDR2, &[]);
    // Successful bond
    let _res = stake_tokens(&mut app, &staking_addr, &cw20_addr, info, amount1).unwrap();
    app.update_block(next_block);

    let info = mock_info(ADDR3, &[]);
    // Successful bond
    let _res = stake_tokens(&mut app, &staking_addr, &cw20_addr, info, amount1).unwrap();
    app.update_block(next_block);

    let info = mock_info(ADDR4, &[]);
    // Successful bond
    let _res = stake_tokens(&mut app, &staking_addr, &cw20_addr, info, amount1).unwrap();
    app.update_block(next_block);

    assert_eq!(query_staked_balance(&app, &staking_addr, ADDR1), amount1);
    assert_eq!(query_staked_balance(&app, &staking_addr, ADDR2), amount1);
    assert_eq!(query_staked_balance(&app, &staking_addr, ADDR3), amount1);
    assert_eq!(query_staked_balance(&app, &staking_addr, ADDR4), amount1);

    assert_eq!(
        query_total_staked(&app, &staking_addr),
        amount1.checked_mul(Uint128::new(4)).unwrap()
    );

    assert_eq!(get_balance(&app, &cw20_addr, ADDR1), Uint128::zero());
    assert_eq!(get_balance(&app, &cw20_addr, ADDR2), Uint128::zero());
    assert_eq!(get_balance(&app, &cw20_addr, ADDR3), Uint128::zero());
    assert_eq!(get_balance(&app, &cw20_addr, ADDR4), Uint128::zero());
}

#[test]
fn test_auto_compounding_staking() {
    let _deps = mock_dependencies();

    let mut app = mock_app();
    let amount1 = Uint128::from(1000u128);
    let _token_address = Addr::unchecked("token_address");
    let initial_balances = vec![Cw20Coin {
        address: ADDR1.to_string(),
        amount: amount1,
    }];
    // a 0-decimal token gives a virtual offset of 1, so this test checks
    // the reward maths on small numbers. with a 6-decimal token the 10^6
    // virtual shares would keep almost all of these tiny rewards (see
    // `test_rewards_with_six_decimals`).
    let (staking_addr, cw20_addr) =
        setup_test_case_with_decimals(&mut app, initial_balances, None, 0);

    let info = mock_info(ADDR1, &[]);
    let _env = mock_env();

    // Successful bond
    let amount = Uint128::new(100);
    stake_tokens(&mut app, &staking_addr, &cw20_addr, info, amount).unwrap();
    app.update_block(next_block);
    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR1.to_string()),
        Uint128::from(100u128)
    );
    assert_eq!(
        query_total_staked(&app, &staking_addr),
        Uint128::from(100u128)
    );
    assert_eq!(
        query_staked_value(&app, &staking_addr, ADDR1.to_string()),
        Uint128::from(100u128)
    );
    assert_eq!(
        query_total_value(&app, &staking_addr),
        Uint128::from(100u128)
    );
    assert_eq!(
        get_balance(&app, &cw20_addr, ADDR1.to_string()),
        Uint128::from(900u128)
    );

    // Add compounding rewards
    let msg = cw20::Cw20ExecuteMsg::Send {
        contract: staking_addr.to_string(),
        amount: Uint128::from(100u128),
        msg: to_json_binary(&ReceiveMsg::Fund {}).unwrap(),
    };
    let _res = app
        .borrow_mut()
        .execute_contract(Addr::unchecked(ADDR1), cw20_addr.clone(), &msg, &[])
        .unwrap();
    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR1.to_string()),
        Uint128::from(100u128)
    );
    assert_eq!(
        query_total_staked(&app, &staking_addr),
        Uint128::from(100u128)
    );
    // the virtual share used against share inflation (offset 1 for a
    // 0-decimal token) owns a sliver of the rewards:
    // floor(100 * 201 / 101) = 199.
    assert_eq!(
        query_staked_value(&app, &staking_addr, ADDR1.to_string()),
        Uint128::from(199u128)
    );
    assert_eq!(
        query_total_value(&app, &staking_addr),
        Uint128::from(200u128)
    );
    assert_eq!(
        get_balance(&app, &cw20_addr, ADDR1.to_string()),
        Uint128::from(800u128)
    );

    // Sucessful transfer of unbonded amount
    let msg = cw20::Cw20ExecuteMsg::Transfer {
        recipient: ADDR2.to_string(),
        amount: Uint128::from(100u128),
    };
    let _res = app
        .borrow_mut()
        .execute_contract(Addr::unchecked(ADDR1), cw20_addr.clone(), &msg, &[])
        .unwrap();

    assert_eq!(get_balance(&app, &cw20_addr, ADDR1), Uint128::from(700u128));
    assert_eq!(get_balance(&app, &cw20_addr, ADDR2), Uint128::from(100u128));

    // Addr 2 successful bond
    let info = mock_info(ADDR2, &[]);
    stake_tokens(&mut app, &staking_addr, &cw20_addr, info, Uint128::new(100)).unwrap();

    app.update_block(next_block);

    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR2),
        Uint128::from(50u128)
    );
    assert_eq!(
        query_total_staked(&app, &staking_addr),
        Uint128::from(150u128)
    );
    // floor(50 * 301 / 151) = 99
    assert_eq!(
        query_staked_value(&app, &staking_addr, ADDR2.to_string()),
        Uint128::from(99u128)
    );
    assert_eq!(
        query_total_value(&app, &staking_addr),
        Uint128::from(300u128)
    );
    assert_eq!(get_balance(&app, &cw20_addr, ADDR2), Uint128::zero());

    // Can't unstake more than you have staked
    let info = mock_info(ADDR2, &[]);
    let _err = unstake_tokens(&mut app, &staking_addr, info, Uint128::new(51)).unwrap_err();

    // Add compounding rewards
    let msg = cw20::Cw20ExecuteMsg::Send {
        contract: staking_addr.to_string(),
        amount: Uint128::from(90u128),
        msg: to_json_binary(&ReceiveMsg::Fund {}).unwrap(),
    };
    let _res = app
        .borrow_mut()
        .execute_contract(Addr::unchecked(ADDR1), cw20_addr.clone(), &msg, &[])
        .unwrap();

    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR1.to_string()),
        Uint128::from(100u128)
    );
    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR2),
        Uint128::from(50u128)
    );
    assert_eq!(
        query_total_staked(&app, &staking_addr),
        Uint128::from(150u128)
    );
    assert_eq!(
        query_staked_value(&app, &staking_addr, ADDR1.to_string()),
        // floor(100 * 391 / 151) = 258
        Uint128::from(258u128)
    );
    assert_eq!(
        query_staked_value(&app, &staking_addr, ADDR2.to_string()),
        // floor(50 * 391 / 151) = 129
        Uint128::from(129u128)
    );
    assert_eq!(
        query_total_value(&app, &staking_addr),
        Uint128::from(390u128)
    );
    assert_eq!(
        get_balance(&app, &cw20_addr, ADDR1.to_string()),
        Uint128::from(610u128)
    );

    // Successful unstake
    let info = mock_info(ADDR2, &[]);
    let _res = unstake_tokens(&mut app, &staking_addr, info, Uint128::new(25)).unwrap();
    app.update_block(next_block);

    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR2),
        Uint128::from(25u128)
    );
    assert_eq!(
        query_total_staked(&app, &staking_addr),
        Uint128::from(125u128)
    );
    // floor(25 * 391 / 151) = 64
    assert_eq!(get_balance(&app, &cw20_addr, ADDR2), Uint128::from(64u128));
}

#[test]
fn test_simple_unstaking_with_duration() {
    let _deps = mock_dependencies();

    let mut app = mock_app();
    let amount1 = Uint128::from(100u128);
    let _token_address = Addr::unchecked("token_address");
    let initial_balances = vec![
        Cw20Coin {
            address: ADDR1.to_string(),
            amount: amount1,
        },
        Cw20Coin {
            address: ADDR2.to_string(),
            amount: amount1,
        },
    ];
    let (staking_addr, cw20_addr) =
        setup_test_case(&mut app, initial_balances, Some(Duration::Height(1)));

    // Bond Address 1
    let info = mock_info(ADDR1, &[]);
    let _env = mock_env();
    let amount = Uint128::new(100);
    stake_tokens(&mut app, &staking_addr, &cw20_addr, info, amount).unwrap();

    // Bond Address 2
    let info = mock_info(ADDR2, &[]);
    let _env = mock_env();
    let amount = Uint128::new(100);
    stake_tokens(&mut app, &staking_addr, &cw20_addr, info, amount).unwrap();
    app.update_block(next_block);
    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR1.to_string()),
        Uint128::from(100u128)
    );
    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR1.to_string()),
        Uint128::from(100u128)
    );

    // Unstake Addr1
    let info = mock_info(ADDR1, &[]);
    let _env = mock_env();
    let amount = Uint128::new(100);
    unstake_tokens(&mut app, &staking_addr, info, amount).unwrap();

    // Unstake Addr2
    let info = mock_info(ADDR2, &[]);
    let _env = mock_env();
    let amount = Uint128::new(100);
    unstake_tokens(&mut app, &staking_addr, info, amount).unwrap();

    app.update_block(next_block);

    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR1.to_string()),
        Uint128::from(0u128)
    );
    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR2.to_string()),
        Uint128::from(0u128)
    );

    // Claim
    assert_eq!(
        query_claims(&app, &staking_addr, ADDR1),
        vec![Claim {
            amount: Uint128::new(100),
            release_at: AtHeight(12349)
        }]
    );
    assert_eq!(
        query_claims(&app, &staking_addr, ADDR2),
        vec![Claim {
            amount: Uint128::new(100),
            release_at: AtHeight(12349)
        }]
    );

    let info = mock_info(ADDR1, &[]);
    claim_tokens(&mut app, &staking_addr, info).unwrap();
    assert_eq!(get_balance(&app, &cw20_addr, ADDR1), Uint128::from(100u128));

    let info = mock_info(ADDR2, &[]);
    claim_tokens(&mut app, &staking_addr, info).unwrap();
    assert_eq!(get_balance(&app, &cw20_addr, ADDR2), Uint128::from(100u128));
}

#[test]
fn test_double_unstake_at_height() {
    let mut app = App::default();

    let (staking_addr, cw20_addr) = setup_test_case(
        &mut app,
        vec![Cw20Coin {
            address: "ekez".to_string(),
            amount: Uint128::new(10),
        }],
        None,
    );

    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info("ekez", &[]),
        Uint128::new(10),
    )
    .unwrap();

    app.update_block(next_block);

    unstake_tokens(
        &mut app,
        &staking_addr,
        mock_info("ekez", &[]),
        Uint128::new(1),
    )
    .unwrap();

    unstake_tokens(
        &mut app,
        &staking_addr,
        mock_info("ekez", &[]),
        Uint128::new(9),
    )
    .unwrap();

    app.update_block(next_block);

    // Unstaked balances are not reflected until the following
    // block. Same behavior as staked balances. This is important
    // because otherwise weird things could happen like:
    //
    // 1. I create a proposal (and am allowed to because I have a
    //    staked balance)
    // 2. I unstake all my tokens in the same block.
    //
    // Now there is some strangeness as for part of the block I had a
    // staked balance and was allowed to take actions as if I did, and
    // part of it I did not.
    let balance: StakedBalanceAtHeightResponse = app
        .wrap()
        .query_wasm_smart(
            staking_addr.clone(),
            &QueryMsg::StakedBalanceAtHeight {
                address: "ekez".to_string(),
                height: Some(app.block_info().height - 1),
            },
        )
        .unwrap();

    assert_eq!(balance.balance, Uint128::new(10));

    let balance: StakedBalanceAtHeightResponse = app
        .wrap()
        .query_wasm_smart(
            staking_addr,
            &QueryMsg::StakedBalanceAtHeight {
                address: "ekez".to_string(),
                height: Some(app.block_info().height),
            },
        )
        .unwrap();

    assert_eq!(balance.balance, Uint128::zero())
}

#[test]
fn test_query_list_stakers() {
    let mut app = App::default();

    let (staking_addr, cw20_addr) = setup_test_case(
        &mut app,
        vec![
            Cw20Coin {
                address: "ekez1".to_string(),
                amount: Uint128::new(10),
            },
            Cw20Coin {
                address: "ekez2".to_string(),
                amount: Uint128::new(20),
            },
            Cw20Coin {
                address: "ekez3".to_string(),
                amount: Uint128::new(30),
            },
            Cw20Coin {
                address: "ekez4".to_string(),
                amount: Uint128::new(40),
            },
        ],
        None,
    );

    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info("ekez1", &[]),
        Uint128::new(10),
    )
    .unwrap();

    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info("ekez2", &[]),
        Uint128::new(20),
    )
    .unwrap();

    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info("ekez3", &[]),
        Uint128::new(30),
    )
    .unwrap();

    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info("ekez4", &[]),
        Uint128::new(40),
    )
    .unwrap();

    // check first 2
    let stakers: ListStakersResponse = app
        .wrap()
        .query_wasm_smart(
            staking_addr.clone(),
            &QueryMsg::ListStakers {
                start_after: None,
                limit: Some(2),
            },
        )
        .unwrap();

    let test_res = ListStakersResponse {
        stakers: vec![
            StakerBalanceResponse {
                address: "ekez1".to_string(),
                balance: Uint128::new(10),
            },
            StakerBalanceResponse {
                address: "ekez2".to_string(),
                balance: Uint128::new(20),
            },
        ],
    };

    assert_eq!(stakers, test_res);

    // skip first and grab 2
    let stakers: ListStakersResponse = app
        .wrap()
        .query_wasm_smart(
            staking_addr,
            &QueryMsg::ListStakers {
                start_after: Some("ekez1".to_string()),
                limit: Some(2),
            },
        )
        .unwrap();

    let test_res = ListStakersResponse {
        stakers: vec![
            StakerBalanceResponse {
                address: "ekez2".to_string(),
                balance: Uint128::new(20),
            },
            StakerBalanceResponse {
                address: "ekez3".to_string(),
                balance: Uint128::new(30),
            },
        ],
    };

    assert_eq!(stakers, test_res)
}

#[test]
fn test_ownership_transfer() {
    let mut app = App::default();
    let cw20_addr = instantiate_cw20(
        &mut app,
        vec![cw20::Cw20Coin {
            address: OWNER.to_string(),
            amount: Uint128::from(1000u64),
        }],
    );
    let staking_addr = instantiate_staking(&mut app, cw20_addr, None);

    app.execute_contract(
        Addr::unchecked(OWNER),
        staking_addr.clone(),
        &ExecuteMsg::UpdateOwnership(Action::TransferOwnership {
            new_owner: ADDR1.to_string(),
            expiry: None,
        }),
        &[],
    )
    .unwrap();

    let ownership = query_owner(&app, &staking_addr);
    assert_eq!(
        ownership,
        Ownership::<Addr> {
            owner: Some(Addr::unchecked(OWNER)),
            pending_owner: Some(Addr::unchecked(ADDR1)),
            pending_expiry: None
        }
    );

    app.execute_contract(
        Addr::unchecked(ADDR1),
        staking_addr.clone(),
        &ExecuteMsg::UpdateOwnership(Action::AcceptOwnership),
        &[],
    )
    .unwrap();

    let ownership = query_owner(&app, &staking_addr);
    assert_eq!(
        ownership,
        Ownership::<Addr> {
            owner: Some(Addr::unchecked(ADDR1)),
            pending_owner: None,
            pending_expiry: None
        }
    );
}

#[test]
fn test_migrate_from_v1() {
    let mut app = App::default();
    let cw20_addr = instantiate_cw20(
        &mut app,
        vec![cw20::Cw20Coin {
            address: OWNER.to_string(),
            amount: Uint128::from(1000u64),
        }],
    );

    let v1_code = app.store_code(cw20_stake_v1_contract());
    let v2_code = app.store_code(cw20_stake_contract());

    let staking = app
        .instantiate_contract(
            v1_code,
            Addr::unchecked(OWNER),
            &v1::msg::InstantiateMsg {
                owner: Some(OWNER.to_string()),
                manager: Some(OWNER.to_string()),
                token_address: cw20_addr.to_string(),
                unstaking_duration: None,
            },
            &[],
            "staking".to_string(),
            Some(OWNER.to_string()),
        )
        .unwrap();

    app.execute(
        Addr::unchecked(OWNER),
        WasmMsg::Migrate {
            contract_addr: staking.to_string(),
            new_code_id: v2_code,
            msg: to_json_binary(&MigrateMsg::FromV1 {}).unwrap(),
        }
        .into(),
    )
    .unwrap();

    // can not migrate more than once.
    let err: ContractError = app
        .execute(
            Addr::unchecked(OWNER),
            WasmMsg::Migrate {
                contract_addr: staking.to_string(),
                new_code_id: v2_code,
                msg: to_json_binary(&MigrateMsg::FromV1 {}).unwrap(),
            }
            .into(),
        )
        .unwrap_err()
        .downcast()
        .unwrap();
    assert_eq!(err, ContractError::AlreadyMigrated {});

    // owner is moved into cw_ownable.
    let ownership = query_owner(&app, &staking);
    assert_eq!(
        ownership,
        Ownership::<Addr> {
            owner: Some(Addr::unchecked(OWNER)),
            pending_owner: None,
            pending_expiry: None
        }
    );

    // config is loadable and has no manager, but is otherwise
    // unchanged.
    let config = query_config(&app, &staking);
    assert_eq!(
        config,
        Config {
            token_address: cw20_addr,
            unstaking_duration: None,
        }
    );

    // the virtual offset is set from the 6-decimal token.
    assert_eq!(
        query_virtual_offset(&app, &staking),
        Some(Uint128::new(1_000_000))
    );
}

/// Seeds storage as a v2 contract at `version`, owned by `OWNER`, optionally
/// with the stale v1 config left behind by an earlier `FromV1` migration.
fn seed_v2_contract(
    storage: &mut dyn cosmwasm_std::Storage,
    api: &dyn cosmwasm_std::Api,
    version: &str,
    stale_v1_owner: Option<&str>,
) {
    cw2::set_contract_version(storage, "crates.io:cw20-stake", version).unwrap();
    crate::state::CONFIG
        .save(
            storage,
            &Config {
                token_address: Addr::unchecked("token"),
                unstaking_duration: None,
            },
        )
        .unwrap();
    cw_ownable::initialize_owner(storage, api, Some(OWNER)).unwrap();
    if let Some(stale_v1_owner) = stale_v1_owner {
        v1::state::CONFIG
            .save(
                storage,
                &v1::state::Config {
                    owner: Some(Addr::unchecked(stale_v1_owner)),
                    manager: None,
                    token_address: Addr::unchecked("token"),
                    unstaking_duration: None,
                },
            )
            .unwrap();
    }
}

fn assert_owner(storage: &dyn cosmwasm_std::Storage, owner: &str) {
    assert_eq!(
        cw_ownable::get_ownership(storage).unwrap().owner,
        Some(Addr::unchecked(owner))
    );
}

/// Answers every wasm smart query with a cw20 `TokenInfo` response for
/// a token with `decimals` decimals.
fn mock_token_info(
    deps: &mut cosmwasm_std::OwnedDeps<
        cosmwasm_std::MemoryStorage,
        cosmwasm_std::testing::MockApi,
        cosmwasm_std::testing::MockQuerier,
    >,
    decimals: u8,
) {
    deps.querier.update_wasm(move |_| {
        cosmwasm_std::SystemResult::Ok(cosmwasm_std::ContractResult::Ok(
            to_json_binary(&cw20::TokenInfoResponse {
                name: "Test".to_string(),
                symbol: "TEST".to_string(),
                decimals,
                total_supply: Uint128::zero(),
            })
            .unwrap(),
        ))
    });
}

#[test]
fn test_migrate_from_compatible() {
    let mut deps = mock_dependencies();
    // a contract instantiated at an earlier v2 release has no v1 config.
    seed_v2_contract(&mut deps.storage, &deps.api, "2.7.0", None);
    mock_token_info(&mut deps, 18);
    // before migrating, no offset is stored and 1 is used.
    assert_eq!(
        crate::state::VIRTUAL_OFFSET
            .may_load(&deps.storage)
            .unwrap(),
        None
    );

    crate::contract::migrate(deps.as_mut(), mock_env(), MigrateMsg::FromCompatible {}).unwrap();
    // the offset is set from the token's decimals, capped at 10^6.
    assert_eq!(
        crate::state::load_virtual_offset(&deps.storage).unwrap(),
        Uint128::new(1_000_000)
    );
    assert_eq!(
        cw2::get_contract_version(&deps.storage).unwrap().version,
        crate::contract::CONTRACT_VERSION
    );
    assert_owner(&deps.storage, OWNER);

    // can not migrate to the same version again.
    let err = crate::contract::migrate(deps.as_mut(), mock_env(), MigrateMsg::FromCompatible {})
        .unwrap_err();
    assert_eq!(err, crate::ContractError::AlreadyMigrated {});
}

#[test]
fn test_migrate_from_v1_rejects_v2_contracts() {
    // instantiated at v2: there is no v1 config to migrate.
    let mut deps = mock_dependencies();
    seed_v2_contract(&mut deps.storage, &deps.api, "2.7.0", None);
    let err =
        crate::contract::migrate(deps.as_mut(), mock_env(), MigrateMsg::FromV1 {}).unwrap_err();
    assert_eq!(err, crate::ContractError::AlreadyMigrated {});

    // migrated from v1 at an earlier v2 release, with ownership transferred
    // since: re-running the v1 migration must not restore the stale v1 owner.
    let mut deps = mock_dependencies();
    seed_v2_contract(
        &mut deps.storage,
        &deps.api,
        "2.7.0",
        Some("stale_v1_owner"),
    );
    let err =
        crate::contract::migrate(deps.as_mut(), mock_env(), MigrateMsg::FromV1 {}).unwrap_err();
    assert_eq!(err, crate::ContractError::AlreadyMigrated {});
    assert_owner(&deps.storage, OWNER);
    assert_eq!(
        cw2::get_contract_version(&deps.storage).unwrap().version,
        "2.7.0"
    );
}

#[test]
fn test_migrate_from_compatible_rejects_v1_contracts() {
    let mut deps = mock_dependencies();
    cw2::set_contract_version(&mut deps.storage, "crates.io:cw20-stake", "0.2.6").unwrap();
    v1::state::CONFIG
        .save(
            &mut deps.storage,
            &v1::state::Config {
                owner: Some(Addr::unchecked(OWNER)),
                manager: None,
                token_address: Addr::unchecked("token"),
                unstaking_duration: None,
            },
        )
        .unwrap();

    let err = crate::contract::migrate(deps.as_mut(), mock_env(), MigrateMsg::FromCompatible {})
        .unwrap_err();
    assert_eq!(err, crate::ContractError::MigrateFromV1Required {});
}

#[test]
fn test_migrate_rejects_other_contracts() {
    let mut deps = mock_dependencies();
    seed_v2_contract(&mut deps.storage, &deps.api, "2.7.0", None);
    cw2::set_contract_version(&mut deps.storage, "crates.io:other", "0.1.0").unwrap();
    let err = crate::contract::migrate(deps.as_mut(), mock_env(), MigrateMsg::FromCompatible {})
        .unwrap_err();
    assert_eq!(
        err,
        crate::ContractError::MigrationErrorIncorrectContract {
            expected: "crates.io:cw20-stake".to_string(),
            actual: "crates.io:other".to_string(),
        }
    );
}

fn fund_tokens(
    app: &mut App,
    staking_addr: &Addr,
    cw20_addr: &Addr,
    sender: &str,
    amount: Uint128,
) -> AnyResult<AppResponse> {
    let msg = cw20::Cw20ExecuteMsg::Send {
        contract: staking_addr.to_string(),
        amount,
        msg: to_json_binary(&ReceiveMsg::Fund {}).unwrap(),
    };
    app.execute_contract(Addr::unchecked(sender), cw20_addr.clone(), &msg, &[])
}

/// Outcome of `run_inflation_attack`.
struct InflationAttackResult {
    attacker_initial: Uint128,
    attacker_final: Uint128,
    victim_shares: Uint128,
    victim_final: Uint128,
}

/// Runs the first-depositor share inflation attack, including the
/// attempt to recover the donation through the empty pool:
///
/// 1. the attacker stakes 1 unit into an empty pool and donates
///    `donation` with `Fund`.
/// 2. the victim stakes `deposit`.
/// 3. both exit, emptying the pool. if `attacker_exits_first`, the
///    attacker unstakes their single share before the victim leaves
///    (front-running the victim's exit). otherwise the victim leaves
///    first.
/// 4. the attacker stakes all of their tokens into the empty pool and
///    unstakes them again, to collect anything left in the pool.
fn run_inflation_attack(
    donation: u128,
    deposit: u128,
    attacker_exits_first: bool,
) -> InflationAttackResult {
    let attacker = ADDR1;
    let victim = ADDR2;
    let mut app = mock_app();
    let (staking_addr, cw20_addr) = setup_test_case(
        &mut app,
        vec![
            Cw20Coin {
                address: attacker.to_string(),
                amount: Uint128::new(donation + 1),
            },
            Cw20Coin {
                address: victim.to_string(),
                amount: Uint128::new(deposit),
            },
        ],
        None,
    );
    let attacker_initial = get_balance(&app, &cw20_addr, attacker);

    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(attacker, &[]),
        Uint128::one(),
    )
    .unwrap();
    fund_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        attacker,
        Uint128::new(donation),
    )
    .unwrap();
    app.update_block(next_block);

    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(victim, &[]),
        Uint128::new(deposit),
    )
    .unwrap();
    app.update_block(next_block);
    let victim_shares = query_staked_balance(&app, &staking_addr, victim);

    let victim_exit = |app: &mut App| {
        if !victim_shares.is_zero() {
            unstake_tokens(app, &staking_addr, mock_info(victim, &[]), victim_shares).unwrap();
        }
    };
    let attacker_exit = |app: &mut App| {
        unstake_tokens(app, &staking_addr, mock_info(attacker, &[]), Uint128::one()).unwrap();
    };
    if attacker_exits_first {
        attacker_exit(&mut app);
        victim_exit(&mut app);
    } else {
        victim_exit(&mut app);
        attacker_exit(&mut app);
    }
    app.update_block(next_block);
    assert_eq!(query_total_staked(&app, &staking_addr), Uint128::zero());

    // re-enter the now empty pool and exit again.
    let attacker_tokens = get_balance(&app, &cw20_addr, attacker);
    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(attacker, &[]),
        attacker_tokens,
    )
    .unwrap();
    app.update_block(next_block);
    let attacker_shares = query_staked_balance(&app, &staking_addr, attacker);
    unstake_tokens(
        &mut app,
        &staking_addr,
        mock_info(attacker, &[]),
        attacker_shares,
    )
    .unwrap();

    InflationAttackResult {
        attacker_initial,
        attacker_final: get_balance(&app, &cw20_addr, attacker),
        victim_shares,
        victim_final: get_balance(&app, &cw20_addr, victim),
    }
}

/// Regression test for the first-depositor share inflation attack.
/// Without a defence the victim's deposit mints 0 shares (D <= S) or
/// rounds down to a handful of shares (D = 1.9S), and the attacker's
/// single share redeems the victim's tokens. The attacker must also
/// not be able to recover their donation by re-entering the pool
/// after it empties. The test token has 6 decimals, so the virtual
/// offset is 10^6.
#[test]
fn test_first_depositor_inflation_attack_is_unprofitable() {
    let donation = 1_000_000u128;
    for (deposit, attacker_exits_first) in [
        (donation, false),
        (donation * 19 / 10, false),
        (donation, true),
        (donation * 19 / 10, true),
        (donation * 100, false),
        (donation * 100, true),
    ] {
        let result = run_inflation_attack(donation, deposit, attacker_exits_first);
        assert!(
            result.attacker_final < result.attacker_initial,
            "attack profitable with deposit {} (attacker exits first: {}): attacker started \
             with {} and ended with {}",
            deposit,
            attacker_exits_first,
            result.attacker_initial,
            result.attacker_final,
        );
        assert!(
            !result.victim_shares.is_zero(),
            "victim received no shares for deposit {}",
            deposit,
        );
        // rounding can still cost the victim, but never more than it
        // costs the attacker: this is griefing, not theft.
        let attacker_loss = result.attacker_initial - result.attacker_final;
        let victim_loss = Uint128::new(deposit) - result.victim_final;
        assert!(
            victim_loss <= attacker_loss,
            "victim lost {} but attacker only lost {} with deposit {} (attacker exits first: {})",
            victim_loss,
            attacker_loss,
            deposit,
            attacker_exits_first,
        );
    }
}

/// When the last staker leaves, what remains in the pool (the value
/// held by the virtual shares) is no longer tracked, so the next staker
/// into the empty pool can not collect it.
#[test]
fn test_leftover_balance_not_captured_after_full_exit() {
    let mut app = mock_app();
    // a 0-decimal token (virtual offset 1) keeps the leftover small and
    // the numbers readable.
    let (staking_addr, cw20_addr) = setup_test_case_with_decimals(
        &mut app,
        vec![
            Cw20Coin {
                address: ADDR1.to_string(),
                amount: Uint128::new(1000),
            },
            Cw20Coin {
                address: ADDR2.to_string(),
                amount: Uint128::new(1000),
            },
        ],
        None,
        0,
    );
    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(ADDR1, &[]),
        Uint128::new(100),
    )
    .unwrap();
    // rewards from a non-staker.
    fund_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        ADDR2,
        Uint128::new(100),
    )
    .unwrap();
    app.update_block(next_block);
    // floor(100 * 201 / 101) = 199
    assert_eq!(
        query_staked_value(&app, &staking_addr, ADDR1),
        Uint128::new(199)
    );

    unstake_tokens(
        &mut app,
        &staking_addr,
        mock_info(ADDR1, &[]),
        Uint128::new(100),
    )
    .unwrap();
    app.update_block(next_block);
    assert_eq!(get_balance(&app, &cw20_addr, ADDR1), Uint128::new(1099));
    // the 1 token left belongs to the virtual share. it stays in the
    // contract but is no longer counted.
    assert_eq!(get_balance(&app, &cw20_addr, &staking_addr), Uint128::one());
    assert_eq!(query_total_staked(&app, &staking_addr), Uint128::zero());
    assert_eq!(query_total_value(&app, &staking_addr), Uint128::zero());

    // a new staker into the empty pool gets shares 1:1 and can only
    // take back what they put in.
    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(ADDR2, &[]),
        Uint128::new(500),
    )
    .unwrap();
    app.update_block(next_block);
    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR2),
        Uint128::new(500)
    );
    assert_eq!(
        query_staked_value(&app, &staking_addr, ADDR2),
        Uint128::new(500)
    );
    assert_eq!(query_total_value(&app, &staking_addr), Uint128::new(500));
    unstake_tokens(
        &mut app,
        &staking_addr,
        mock_info(ADDR2, &[]),
        Uint128::new(500),
    )
    .unwrap();
    assert_eq!(get_balance(&app, &cw20_addr, ADDR2), Uint128::new(900));
    assert_eq!(get_balance(&app, &cw20_addr, &staking_addr), Uint128::one());
}

#[test]
fn test_stake_rejects_zero_shares() {
    let donation = 1_000_000u128;
    let mut app = mock_app();
    let (staking_addr, cw20_addr) = setup_test_case(
        &mut app,
        vec![
            Cw20Coin {
                address: ADDR1.to_string(),
                amount: Uint128::new(donation + 1),
            },
            Cw20Coin {
                address: ADDR2.to_string(),
                amount: Uint128::new(donation),
            },
        ],
        None,
    );
    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(ADDR1, &[]),
        Uint128::one(),
    )
    .unwrap();
    fund_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        ADDR1,
        Uint128::new(donation),
    )
    .unwrap();

    // with the 10^6 virtual offset the share price is now about 2, so
    // a 1-unit stake would mint 0 shares. it is rejected and the victim
    // keeps their tokens.
    let err: ContractError = stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(ADDR2, &[]),
        Uint128::one(),
    )
    .unwrap_err()
    .downcast()
    .unwrap();
    assert_eq!(err, ContractError::StakeTooSmall {});
    assert_eq!(get_balance(&app, &cw20_addr, ADDR2), Uint128::new(donation));
    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR2),
        Uint128::zero()
    );
    assert_eq!(
        query_total_value(&app, &staking_addr),
        Uint128::new(donation + 1)
    );
}

#[test]
fn test_fund_rejected_while_nothing_staked() {
    let mut app = mock_app();
    let (staking_addr, cw20_addr) = setup_test_case(
        &mut app,
        vec![
            Cw20Coin {
                address: ADDR1.to_string(),
                amount: Uint128::new(1000),
            },
            Cw20Coin {
                address: ADDR2.to_string(),
                amount: Uint128::new(1000),
            },
        ],
        None,
    );

    // nothing staked yet.
    let err: ContractError = fund_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        ADDR1,
        Uint128::new(100),
    )
    .unwrap_err()
    .downcast()
    .unwrap();
    assert_eq!(err, ContractError::FundWhileNothingStaked {});

    // funding works once something is staked, including from an
    // address that has not staked.
    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(ADDR1, &[]),
        Uint128::new(100),
    )
    .unwrap();
    fund_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        ADDR2,
        Uint128::new(100),
    )
    .unwrap();
    assert_eq!(query_total_value(&app, &staking_addr), Uint128::new(200));

    // and is rejected again after everyone unstakes.
    unstake_tokens(
        &mut app,
        &staking_addr,
        mock_info(ADDR1, &[]),
        Uint128::new(100),
    )
    .unwrap();
    assert_eq!(query_total_staked(&app, &staking_addr), Uint128::zero());
    let err: ContractError = fund_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        ADDR1,
        Uint128::new(100),
    )
    .unwrap_err()
    .downcast()
    .unwrap();
    assert_eq!(err, ContractError::FundWhileNothingStaked {});
}

/// Many victims staking into an inflated pool each lose a little to
/// rounding, and the attacker's single share collects it. With an
/// offset of 1 these deposits made the attacker a profit. With the
/// 10^6 offset of a 6-decimal token, every stake is accepted, each
/// victim loses at most a unit to rounding, and the attacker still
/// ends with less than they started with.
#[test]
fn test_multi_victim_inflation_attack_is_unprofitable() {
    let donation = 1_000_000u128;
    let attacker = ADDR1;
    let victims = [
        "victim1", "victim2", "victim3", "victim4", "victim5", "victim6", "victim7", "victim8",
        "victim9",
    ];
    // the first four land near the worst rounding boundaries for an
    // offset of 1.
    let deposits = [
        1_000_001u128,
        1_333_335,
        1_666_668,
        2_000_002,
        50_000_001,
        75_000_003,
        100_000_007,
        123_456_789,
        200_000_001,
    ];
    let mut initial_balances = vec![Cw20Coin {
        address: attacker.to_string(),
        amount: Uint128::new(donation + 1),
    }];
    for (victim, deposit) in victims.iter().zip(deposits) {
        initial_balances.push(Cw20Coin {
            address: victim.to_string(),
            amount: Uint128::new(deposit),
        });
    }
    let mut app = mock_app();
    let (staking_addr, cw20_addr) = setup_test_case(&mut app, initial_balances, None);

    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(attacker, &[]),
        Uint128::one(),
    )
    .unwrap();
    fund_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        attacker,
        Uint128::new(donation),
    )
    .unwrap();

    for (victim, deposit) in victims.iter().zip(deposits) {
        stake_tokens(
            &mut app,
            &staking_addr,
            &cw20_addr,
            mock_info(victim, &[]),
            Uint128::new(deposit),
        )
        .unwrap();
        app.update_block(next_block);
    }
    for (victim, deposit) in victims.iter().zip(deposits) {
        // each victim keeps all but at most one unit of their deposit.
        let value = query_staked_value(&app, &staking_addr, *victim);
        assert!(value + Uint128::one() >= Uint128::new(deposit));
    }

    unstake_tokens(
        &mut app,
        &staking_addr,
        mock_info(attacker, &[]),
        Uint128::one(),
    )
    .unwrap();
    let attacker_final = get_balance(&app, &cw20_addr, attacker);
    assert!(
        attacker_final < Uint128::new(donation + 1),
        "attacker started with {} and ended with {}",
        donation + 1,
        attacker_final,
    );
}

/// An attacker who inflates the share price can only stop stakes
/// smaller than one share price. A moderate stake made after a whale
/// joined the pool is accepted and keeps its value. (A guard that
/// rejected stakes losing over 1% to rounding would have turned this
/// into a lockout for every stake under about 100 share prices.)
#[test]
fn test_moderate_stake_accepted_after_inflation() {
    let attacker = ADDR1;
    let whale = ADDR2;
    let member = ADDR3;
    // 100 whole tokens of a 6-decimal token.
    let donation = 100_000_000u128;
    let whale_stake = 10_000_000_000_000u128;
    let member_stake = 4_000_000_000u128;
    let mut app = mock_app();
    let (staking_addr, cw20_addr) = setup_test_case(
        &mut app,
        vec![
            Cw20Coin {
                address: attacker.to_string(),
                amount: Uint128::new(donation + 1),
            },
            Cw20Coin {
                address: whale.to_string(),
                amount: Uint128::new(whale_stake),
            },
            Cw20Coin {
                address: member.to_string(),
                amount: Uint128::new(member_stake + 1_000_000),
            },
        ],
        None,
    );
    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(attacker, &[]),
        Uint128::one(),
    )
    .unwrap();
    fund_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        attacker,
        Uint128::new(donation),
    )
    .unwrap();
    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(whale, &[]),
        Uint128::new(whale_stake),
    )
    .unwrap();

    // the share price is about 101 units, so the member's 4,000 tokens
    // mint floor(4 * 10^9 * (T + 10^6) / (B + 10^6)) = 39,603,999
    // shares, worth 3,999,999,938: less than one share price lost.
    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(member, &[]),
        Uint128::new(member_stake),
    )
    .unwrap();
    app.update_block(next_block);
    assert_eq!(
        query_staked_balance(&app, &staking_addr, member),
        Uint128::new(39_603_999)
    );
    assert_eq!(
        query_staked_value(&app, &staking_addr, member),
        Uint128::new(3_999_999_938)
    );

    // a single whole token is accepted too: 9,900 shares worth
    // 999,899 units.
    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(member, &[]),
        Uint128::new(1_000_000),
    )
    .unwrap();
    app.update_block(next_block);
    assert_eq!(
        query_staked_balance(&app, &staking_addr, member),
        Uint128::new(39_603_999 + 9_900)
    );

    // the attacker lost almost all of the donation to the virtual
    // shares.
    unstake_tokens(
        &mut app,
        &staking_addr,
        mock_info(attacker, &[]),
        Uint128::one(),
    )
    .unwrap();
    assert!(get_balance(&app, &cw20_addr, attacker) < Uint128::new(1_000));
}

/// The virtual offset is set from the token's decimals at instantiate:
/// 10^decimals, capped at 10^6.
#[test]
fn test_virtual_offset_set_from_decimals() {
    for (decimals, offset) in [(0u8, 1u128), (2, 100), (6, 1_000_000), (18, 1_000_000)] {
        let mut app = mock_app();
        let (staking_addr, _) = setup_test_case_with_decimals(&mut app, vec![], None, decimals);
        assert_eq!(
            query_virtual_offset(&app, &staking_addr),
            Some(Uint128::new(offset)),
            "decimals {}",
            decimals
        );
    }
}

/// A contract that has not stored an offset (not yet migrated to this
/// version) uses an offset of 1.
#[test]
fn test_unset_virtual_offset_is_one() {
    let mut deps = mock_dependencies();
    assert_eq!(
        crate::state::load_virtual_offset(&deps.storage).unwrap(),
        Uint128::one()
    );
    // 100 shares staked with 100 tokens of rewards: with offset 1
    // they are worth floor(100 * 201 / 101) = 199.
    let owner = Addr::unchecked(OWNER);
    crate::state::STAKED_BALANCES
        .save(&mut deps.storage, &owner, &Uint128::new(100), 1)
        .unwrap();
    crate::state::STAKED_TOTAL
        .save(&mut deps.storage, &Uint128::new(100), 1)
        .unwrap();
    crate::state::BALANCE
        .save(&mut deps.storage, &Uint128::new(200))
        .unwrap();
    let res =
        crate::contract::query_staked_value(deps.as_ref(), mock_env(), OWNER.to_string()).unwrap();
    assert_eq!(res.value, Uint128::new(199));
}

/// With a 6-decimal token and realistic amounts, the 10^6 virtual
/// shares only take a small cut of rewards, and auto-compounding works
/// as before.
#[test]
fn test_rewards_with_six_decimals() {
    let mut app = mock_app();
    let (staking_addr, cw20_addr) = setup_test_case(
        &mut app,
        vec![
            Cw20Coin {
                address: ADDR1.to_string(),
                amount: Uint128::new(200_000_000),
            },
            Cw20Coin {
                address: ADDR2.to_string(),
                amount: Uint128::new(100_000_000),
            },
        ],
        None,
    );
    // 100 whole tokens staked, then 100 whole tokens of rewards.
    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(ADDR1, &[]),
        Uint128::new(100_000_000),
    )
    .unwrap();
    fund_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        ADDR1,
        Uint128::new(100_000_000),
    )
    .unwrap();
    app.update_block(next_block);
    // floor(10^8 * (2 * 10^8 + 10^6) / (10^8 + 10^6)) = 199,009,900:
    // the virtual shares keep about 1% of the 100 tokens of rewards
    // (about 0.5% of the 200-token pool).
    assert_eq!(
        query_staked_value(&app, &staking_addr, ADDR1),
        Uint128::new(199_009_900)
    );

    // a second staker buys in at the current share price and keeps
    // their stake's value, up to rounding.
    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(ADDR2, &[]),
        Uint128::new(100_000_000),
    )
    .unwrap();
    app.update_block(next_block);
    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR2),
        Uint128::new(50_248_756)
    );
    assert_eq!(
        query_staked_value(&app, &staking_addr, ADDR2),
        Uint128::new(99_999_999)
    );
    unstake_tokens(
        &mut app,
        &staking_addr,
        mock_info(ADDR2, &[]),
        Uint128::new(50_248_756),
    )
    .unwrap();
    assert_eq!(
        get_balance(&app, &cw20_addr, ADDR2),
        Uint128::new(99_999_999)
    );
}

/// Instantiates a v1 staking contract owned by `owner` (admin `OWNER`)
/// for a 6-decimal token, and stores the current code. returns
/// `(staking, cw20, current_code_id)`.
fn setup_v1_pool(
    app: &mut App,
    owner: Option<&str>,
    unstaking_duration: Option<cw_utils_v1::Duration>,
) -> (Addr, Addr, u64) {
    let cw20_addr = instantiate_cw20(
        app,
        vec![
            Cw20Coin {
                address: ADDR1.to_string(),
                amount: Uint128::new(1000),
            },
            Cw20Coin {
                address: ADDR2.to_string(),
                amount: Uint128::new(1000),
            },
        ],
    );
    let v1_code = app.store_code(cw20_stake_v1_contract());
    let current_code = app.store_code(cw20_stake_contract());
    let staking = app
        .instantiate_contract(
            v1_code,
            Addr::unchecked(OWNER),
            &v1::msg::InstantiateMsg {
                owner: owner.map(str::to_string),
                manager: None,
                token_address: cw20_addr.to_string(),
                unstaking_duration,
            },
            &[],
            "staking".to_string(),
            Some(OWNER.to_string()),
        )
        .unwrap();
    (staking, cw20_addr, current_code)
}

fn migrate_from_v1(app: &mut App, staking: &Addr, code_id: u64) -> AppResponse {
    app.execute(
        Addr::unchecked(OWNER),
        WasmMsg::Migrate {
            contract_addr: staking.to_string(),
            new_code_id: code_id,
            msg: to_json_binary(&MigrateMsg::FromV1 {}).unwrap(),
        }
        .into(),
    )
    .unwrap()
}

/// the value of `key` in the staking contract's wasm event, if any.
fn wasm_attr(res: &AppResponse, staking: &Addr, key: &str) -> Option<String> {
    res.events
        .iter()
        .filter(|e| {
            e.ty == "wasm"
                && e.attributes
                    .iter()
                    .any(|a| a.key == "_contract_address" && a.value == staking.as_str())
        })
        .flat_map(|e| e.attributes.iter())
        .find(|a| a.key == key)
        .map(|a| a.value.clone())
}

#[test]
fn test_migrate_returns_unstaked_balance_to_owner() {
    let mut app = mock_app();
    let (staking, cw20_addr, code) = setup_v1_pool(&mut app, Some(OWNER), None);

    // v1 accepted rewards while nothing was staked.
    fund_tokens(&mut app, &staking, &cw20_addr, ADDR1, Uint128::new(100)).unwrap();
    assert_eq!(query_total_value(&app, &staking), Uint128::new(100));

    let res = migrate_from_v1(&mut app, &staking, code);
    assert_eq!(
        wasm_attr(&res, &staking, "unstaked_balance_returned"),
        Some("100".to_string())
    );
    assert_eq!(
        wasm_attr(&res, &staking, "unstaked_balance_recipient"),
        Some(OWNER.to_string())
    );
    assert_eq!(get_balance(&app, &cw20_addr, OWNER), Uint128::new(100));
    assert_eq!(get_balance(&app, &cw20_addr, &staking), Uint128::zero());
    assert_eq!(query_total_value(&app, &staking), Uint128::zero());

    // the next staker gets shares 1:1 and can only take out what they
    // put in.
    stake_tokens(
        &mut app,
        &staking,
        &cw20_addr,
        mock_info(ADDR2, &[]),
        Uint128::new(500),
    )
    .unwrap();
    app.update_block(next_block);
    assert_eq!(
        query_staked_balance(&app, &staking, ADDR2),
        Uint128::new(500)
    );
    assert_eq!(query_staked_value(&app, &staking, ADDR2), Uint128::new(500));
    unstake_tokens(&mut app, &staking, mock_info(ADDR2, &[]), Uint128::new(500)).unwrap();
    assert_eq!(get_balance(&app, &cw20_addr, ADDR2), Uint128::new(1000));
}

#[test]
fn test_migrate_keeps_balance_with_stakers() {
    let mut app = mock_app();
    let (staking, cw20_addr, code) = setup_v1_pool(&mut app, Some(OWNER), None);

    stake_tokens(
        &mut app,
        &staking,
        &cw20_addr,
        mock_info(ADDR2, &[]),
        Uint128::new(100),
    )
    .unwrap();
    fund_tokens(&mut app, &staking, &cw20_addr, ADDR1, Uint128::new(50)).unwrap();
    app.update_block(next_block);

    let res = migrate_from_v1(&mut app, &staking, code);
    assert_eq!(wasm_attr(&res, &staking, "unstaked_balance_returned"), None);
    assert_eq!(wasm_attr(&res, &staking, "unstaked_balance_kept"), None);
    assert_eq!(get_balance(&app, &cw20_addr, OWNER), Uint128::zero());
    assert_eq!(get_balance(&app, &cw20_addr, &staking), Uint128::new(150));
    assert_eq!(query_total_value(&app, &staking), Uint128::new(150));
    assert_eq!(query_total_staked(&app, &staking), Uint128::new(100));
}

#[test]
fn test_migrate_without_owner_keeps_unstaked_balance() {
    let mut app = mock_app();
    let (staking, cw20_addr, code) = setup_v1_pool(&mut app, None, None);
    fund_tokens(&mut app, &staking, &cw20_addr, ADDR1, Uint128::new(100)).unwrap();

    let res = migrate_from_v1(&mut app, &staking, code);
    assert_eq!(query_owner(&app, &staking).owner, None);
    assert_eq!(
        wasm_attr(&res, &staking, "unstaked_balance_kept"),
        Some("100".to_string())
    );
    assert_eq!(wasm_attr(&res, &staking, "unstaked_balance_returned"), None);
    assert_eq!(get_balance(&app, &cw20_addr, &staking), Uint128::new(100));
    assert_eq!(query_total_value(&app, &staking), Uint128::new(100));
}

#[test]
fn test_migrate_returning_unstaked_balance_preserves_claims() {
    let mut app = mock_app();
    let (staking, cw20_addr, code) = setup_v1_pool(
        &mut app,
        Some(OWNER),
        Some(cw_utils_v1::Duration::Height(5)),
    );

    // ADDR2 leaves the pool with a pending claim, then rewards arrive
    // while nothing is staked.
    stake_tokens(
        &mut app,
        &staking,
        &cw20_addr,
        mock_info(ADDR2, &[]),
        Uint128::new(100),
    )
    .unwrap();
    app.update_block(next_block);
    unstake_tokens(&mut app, &staking, mock_info(ADDR2, &[]), Uint128::new(100)).unwrap();
    fund_tokens(&mut app, &staking, &cw20_addr, ADDR1, Uint128::new(40)).unwrap();
    assert_eq!(query_total_value(&app, &staking), Uint128::new(40));
    assert_eq!(get_balance(&app, &cw20_addr, &staking), Uint128::new(140));

    let res = migrate_from_v1(&mut app, &staking, code);
    assert_eq!(
        wasm_attr(&res, &staking, "unstaked_balance_returned"),
        Some("40".to_string())
    );
    assert_eq!(get_balance(&app, &cw20_addr, OWNER), Uint128::new(40));

    // only the claim is left, and the contract still holds all of it.
    let claimed: Uint128 = query_claims(&app, &staking, ADDR2)
        .iter()
        .map(|c| c.amount)
        .sum();
    assert_eq!(claimed, Uint128::new(100));
    assert_eq!(get_balance(&app, &cw20_addr, &staking), claimed);

    app.update_block(|b| b.height += 5);
    claim_tokens(&mut app, &staking, mock_info(ADDR2, &[])).unwrap();
    assert_eq!(get_balance(&app, &cw20_addr, ADDR2), Uint128::new(1000));
    assert_eq!(get_balance(&app, &cw20_addr, &staking), Uint128::zero());
}

#[test]
fn test_migrate_from_compatible_returns_unstaked_balance() {
    let height = mock_env().block.height;

    // nothing staked: the balance goes to the owner.
    let mut deps = mock_dependencies();
    seed_v2_contract(&mut deps.storage, &deps.api, "2.7.0", None);
    mock_token_info(&mut deps, 6);
    crate::state::STAKED_TOTAL
        .save(&mut deps.storage, &Uint128::zero(), height)
        .unwrap();
    crate::state::BALANCE
        .save(&mut deps.storage, &Uint128::new(70))
        .unwrap();
    let res =
        crate::contract::migrate(deps.as_mut(), mock_env(), MigrateMsg::FromCompatible {}).unwrap();
    assert_eq!(
        res.messages.into_iter().map(|m| m.msg).collect::<Vec<_>>(),
        vec![WasmMsg::Execute {
            contract_addr: "token".to_string(),
            msg: to_json_binary(&cw20::Cw20ExecuteMsg::Transfer {
                recipient: OWNER.to_string(),
                amount: Uint128::new(70),
            })
            .unwrap(),
            funds: vec![],
        }
        .into()]
    );
    assert_eq!(
        res.attributes,
        vec![
            attr("unstaked_balance_returned", "70"),
            attr("unstaked_balance_recipient", OWNER),
        ]
    );
    assert_eq!(
        crate::state::BALANCE.load(&deps.storage).unwrap(),
        Uint128::zero()
    );

    // something staked: nothing moves.
    let mut deps = mock_dependencies();
    seed_v2_contract(&mut deps.storage, &deps.api, "2.7.0", None);
    mock_token_info(&mut deps, 6);
    crate::state::STAKED_TOTAL
        .save(&mut deps.storage, &Uint128::new(1), height)
        .unwrap();
    crate::state::BALANCE
        .save(&mut deps.storage, &Uint128::new(70))
        .unwrap();
    let res =
        crate::contract::migrate(deps.as_mut(), mock_env(), MigrateMsg::FromCompatible {}).unwrap();
    assert!(res.messages.is_empty());
    assert!(res.attributes.is_empty());
    assert_eq!(
        crate::state::BALANCE.load(&deps.storage).unwrap(),
        Uint128::new(70)
    );
}
