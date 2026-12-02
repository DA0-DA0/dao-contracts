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
    let cw20_id = app.store_code(cw20_base_contract());
    let msg = cw20_base::msg::InstantiateMsg {
        name: String::from("Test"),
        symbol: String::from("TEST"),
        decimals: 6,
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
    // Instantiate cw20 contract
    let cw20_addr = instantiate_cw20(app, initial_balances);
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
    let (staking_addr, cw20_addr) = setup_test_case(&mut app, initial_balances, None);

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
    // the virtual share used against share inflation owns a sliver of
    // the rewards: floor(100 * 201 / 101) = 199.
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
    // floor(50 * 301 / 151) = 99. that is exactly 99% of the 100
    // staked, so the rounding loss guard accepts the stake.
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

#[test]
fn test_migrate_from_compatible() {
    let mut deps = mock_dependencies();
    // a contract instantiated at an earlier v2 release has no v1 config.
    seed_v2_contract(&mut deps.storage, &deps.api, "2.7.0", None);

    crate::contract::migrate(deps.as_mut(), mock_env(), MigrateMsg::FromCompatible {}).unwrap();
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
    victim_rejected: bool,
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

    // the victim's stake is rejected if it would lose more than 1% to
    // rounding.
    let victim_rejected = match stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(victim, &[]),
        Uint128::new(deposit),
    ) {
        Ok(_) => false,
        Err(err) => {
            assert_eq!(
                err.downcast::<ContractError>().unwrap(),
                ContractError::StakeRoundingLoss {}
            );
            true
        }
    };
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
        victim_rejected,
        victim_final: get_balance(&app, &cw20_addr, victim),
    }
}

/// Regression test for the first-depositor share inflation attack.
/// Without a defence the victim's deposit mints 0 shares (D <= S) or
/// rounds down to a handful of shares (D = 1.9S), and the attacker's
/// single share redeems the victim's tokens. The attacker must also
/// not be able to recover their donation by re-entering the pool
/// after it empties.
#[test]
fn test_first_depositor_inflation_attack_is_unprofitable() {
    let donation = 1_000_000u128;
    for (deposit, attacker_exits_first) in [
        (donation, false),
        (donation * 19 / 10, false),
        (donation, true),
        (donation * 19 / 10, true),
        // large enough to lose less than 1% to rounding, so accepted.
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
        if result.victim_rejected {
            // a deposit that would lose more than 1% to rounding is
            // rejected, and the victim keeps their tokens.
            assert!(deposit < donation * 100);
            assert_eq!(result.victim_final, Uint128::new(deposit));
        } else {
            assert!(
                !result.victim_shares.is_zero(),
                "victim received no shares for deposit {}",
                deposit,
            );
        }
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
/// held by the virtual share) is no longer tracked, so the next staker
/// into the empty pool can not collect it.
#[test]
fn test_leftover_balance_not_captured_after_full_exit() {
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

    // half the donation would mint 0 shares, so the stake is rejected
    // and the victim keeps their tokens.
    let err: ContractError = stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(ADDR2, &[]),
        Uint128::new(donation / 2),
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
/// rounding, and the attacker's single share collects it. The rounding
/// loss guard rejects the stakes that lose the most, so the attacker
/// still ends with less than they started with.
#[test]
fn test_multi_victim_inflation_attack_is_unprofitable() {
    let donation = 1_000_000u128;
    let attacker = ADDR1;
    let victims = [
        "victim1", "victim2", "victim3", "victim4", "victim5", "victim6", "victim7", "victim8",
        "victim9",
    ];
    // the first four land near the worst rounding boundaries and would
    // each lose 4% to 33%. the rest lose under 1%.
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

    for (i, (victim, deposit)) in victims.iter().zip(deposits).enumerate() {
        let res = stake_tokens(
            &mut app,
            &staking_addr,
            &cw20_addr,
            mock_info(victim, &[]),
            Uint128::new(deposit),
        );
        app.update_block(next_block);
        if i < 4 {
            let err: ContractError = res.unwrap_err().downcast().unwrap();
            assert_eq!(err, ContractError::StakeRoundingLoss {});
            assert_eq!(
                get_balance(&app, &cw20_addr, *victim),
                Uint128::new(deposit)
            );
            assert_eq!(
                query_staked_balance(&app, &staking_addr, *victim),
                Uint128::zero()
            );
        } else {
            res.unwrap();
            // accepted stakes keep at least 99% of their value.
            let value = query_staked_value(&app, &staking_addr, *victim);
            assert!(value.full_mul(100u128) >= Uint128::new(deposit).full_mul(99u128));
        }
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

/// In an ordinary pool with rewards, normal stakes are accepted and only
/// tiny ones, which would lose more than 1% to rounding, are rejected.
#[test]
fn test_stake_rounding_loss_in_pool_with_rewards() {
    let mut app = mock_app();
    let (staking_addr, cw20_addr) = setup_test_case(
        &mut app,
        vec![
            Cw20Coin {
                address: ADDR1.to_string(),
                amount: Uint128::new(2_000),
            },
            Cw20Coin {
                address: ADDR2.to_string(),
                amount: Uint128::new(1_000),
            },
        ],
        None,
    );
    stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(ADDR1, &[]),
        Uint128::new(1_000),
    )
    .unwrap();
    // rewards double the share price.
    fund_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        ADDR1,
        Uint128::new(1_000),
    )
    .unwrap();

    // 500 tokens mint floor(500 * 1001 / 2001) = 250 shares, worth
    // floor(250 * 2501 / 1251) = 499.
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
        Uint128::new(250)
    );
    assert_eq!(
        query_staked_value(&app, &staking_addr, ADDR2),
        Uint128::new(499)
    );

    // 3 tokens mint 1 share worth 2, a 33% loss, so it is rejected and
    // the staker keeps their tokens.
    let err: ContractError = stake_tokens(
        &mut app,
        &staking_addr,
        &cw20_addr,
        mock_info(ADDR2, &[]),
        Uint128::new(3),
    )
    .unwrap_err()
    .downcast()
    .unwrap();
    assert_eq!(err, ContractError::StakeRoundingLoss {});
    assert_eq!(get_balance(&app, &cw20_addr, ADDR2), Uint128::new(500));
    assert_eq!(
        query_staked_balance(&app, &staking_addr, ADDR2),
        Uint128::new(250)
    );
}
