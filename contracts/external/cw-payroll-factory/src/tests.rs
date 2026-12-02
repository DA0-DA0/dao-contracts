use cosmwasm_std::{coins, to_json_binary, Addr, Uint128};
use cw20::{Cw20Coin, Cw20ExecuteMsg};
use cw_denom::UncheckedDenom;
use cw_multi_test::{App, BankSudo, Executor, SudoMsg};
use cw_ownable::OwnershipError;
use cw_vesting::{
    msg::{InstantiateMsg as PayrollInstantiateMsg, QueryMsg as PayrollQueryMsg},
    vesting::{Schedule, Status, Vest},
};
use dao_testing::contracts::{
    cw20_base_contract, cw_payroll_factory_contract, cw_vesting_contract,
};

use crate::{
    msg::{ExecuteMsg, InstantiateMsg, QueryMsg, ReceiveMsg},
    state::VestingContract,
};
use cw_payroll_factory::ContractError;

const ALICE: &str = "alice";
const BOB: &str = "bob";
const INITIAL_BALANCE: u128 = 1000000000;
const NATIVE_DENOM: &str = "denom";

#[test]
pub fn test_instantiate_native_payroll_contract() {
    let mut app = App::default();
    let code_id = app.store_code(cw_payroll_factory_contract());
    let cw_vesting_code_id = app.store_code(cw_vesting_contract());

    // Instantiate factory with only Alice allowed to instantiate payroll contracts
    let instantiate = InstantiateMsg {
        owner: Some(ALICE.to_string()),
        vesting_code_id: cw_vesting_code_id,
    };
    let factory_addr = app
        .instantiate_contract(
            code_id,
            Addr::unchecked("CREATOR"),
            &instantiate,
            &[],
            "cw-admin-factory",
            None,
        )
        .unwrap();

    // Mint alice and bob native tokens
    app.sudo(SudoMsg::Bank({
        BankSudo::Mint {
            to_address: ALICE.to_string(),
            amount: coins(INITIAL_BALANCE, NATIVE_DENOM),
        }
    }))
    .unwrap();
    app.sudo(SudoMsg::Bank({
        BankSudo::Mint {
            to_address: BOB.to_string(),
            amount: coins(INITIAL_BALANCE, NATIVE_DENOM),
        }
    }))
    .unwrap();

    let amount = Uint128::new(1000000);
    let unchecked_denom = UncheckedDenom::Native(NATIVE_DENOM.to_string());

    let instantiate_payroll_msg = ExecuteMsg::InstantiateNativePayrollContract {
        instantiate_msg: PayrollInstantiateMsg {
            owner: Some(ALICE.to_string()),
            recipient: BOB.to_string(),
            title: "title".to_string(),
            description: Some("desc".to_string()),
            total: amount,
            denom: unchecked_denom,
            schedule: Schedule::SaturatingLinear,
            vesting_duration_seconds: 200,
            unbonding_duration_seconds: 2592000, // 30 days
            start_time: None,
        },
        label: "Payroll".to_string(),
    };

    let res = app
        .execute_contract(
            Addr::unchecked(ALICE),
            factory_addr.clone(),
            &instantiate_payroll_msg,
            &coins(amount.into(), NATIVE_DENOM),
        )
        .unwrap();

    // BOB can't instantiate as owner is configured
    let err: ContractError = app
        .execute_contract(
            Addr::unchecked(BOB),
            factory_addr.clone(),
            &instantiate_payroll_msg,
            &coins(amount.into(), NATIVE_DENOM),
        )
        .unwrap_err()
        .downcast()
        .unwrap();
    assert_eq!(err, ContractError::Unauthorized {});

    // Get the payroll address from the instantiate event
    let instantiate_event = &res.events[2];
    assert_eq!(instantiate_event.ty, "instantiate");
    let cw_vesting_addr = instantiate_event.attributes[0].value.clone();

    // Check that admin of contract is owner specified in Instantiation Message
    let contract_info = app
        .wrap()
        .query_wasm_contract_info(cw_vesting_addr)
        .unwrap();
    assert_eq!(contract_info.admin, Some(ALICE.to_string()));

    // Test query list of contracts
    let contracts: Vec<VestingContract> = app
        .wrap()
        .query_wasm_smart(
            factory_addr.clone(),
            &QueryMsg::ListVestingContracts {
                start_after: None,
                limit: None,
            },
        )
        .unwrap();
    assert_eq!(contracts.len(), 1);

    // Test query by instantiator
    let contracts: Vec<VestingContract> = app
        .wrap()
        .query_wasm_smart(
            factory_addr.clone(),
            &QueryMsg::ListVestingContractsByInstantiator {
                instantiator: ALICE.to_string(),
                start_after: None,
                limit: None,
            },
        )
        .unwrap();
    assert_eq!(contracts.len(), 1);

    // Test query by instantiator with no results
    let contracts: Vec<VestingContract> = app
        .wrap()
        .query_wasm_smart(
            factory_addr.clone(),
            &QueryMsg::ListVestingContractsByInstantiator {
                instantiator: BOB.to_string(),
                start_after: None,
                limit: None,
            },
        )
        .unwrap();
    assert_eq!(contracts.len(), 0);

    // Test query by recipient
    let contracts: Vec<VestingContract> = app
        .wrap()
        .query_wasm_smart(
            factory_addr.clone(),
            &QueryMsg::ListVestingContractsByRecipient {
                recipient: BOB.to_string(),
                start_after: None,
                limit: None,
            },
        )
        .unwrap();
    assert_eq!(contracts.len(), 1);

    // Test query by recipient no results
    let contracts: Vec<VestingContract> = app
        .wrap()
        .query_wasm_smart(
            factory_addr,
            &QueryMsg::ListVestingContractsByRecipient {
                recipient: ALICE.to_string(),
                start_after: None,
                limit: None,
            },
        )
        .unwrap();
    assert_eq!(contracts.len(), 0);
}

#[test]
pub fn test_instantiate_cw20_payroll_contract() {
    let mut app = App::default();
    let code_id = app.store_code(cw_payroll_factory_contract());
    let cw20_code_id = app.store_code(cw20_base_contract());
    let cw_vesting_code_id = app.store_code(cw_vesting_contract());

    // Instantiate cw20 contract with balances for Alice
    let cw20_addr = app
        .instantiate_contract(
            cw20_code_id,
            Addr::unchecked(ALICE),
            &cw20_base::msg::InstantiateMsg {
                name: "cw20 token".to_string(),
                symbol: "cwtwenty".to_string(),
                decimals: 6,
                initial_balances: vec![Cw20Coin {
                    address: ALICE.to_string(),
                    amount: Uint128::new(INITIAL_BALANCE),
                }],
                mint: None,
                marketing: None,
            },
            &[],
            "cw20-base",
            None,
        )
        .unwrap();

    let instantiate = InstantiateMsg {
        owner: Some(ALICE.to_string()),
        vesting_code_id: cw_vesting_code_id,
    };
    let factory_addr = app
        .instantiate_contract(
            code_id,
            Addr::unchecked("CREATOR"),
            &instantiate,
            &[],
            "cw-admin-factory",
            None,
        )
        .unwrap();

    // Mint alice native tokens
    app.sudo(SudoMsg::Bank({
        BankSudo::Mint {
            to_address: ALICE.to_string(),
            amount: coins(INITIAL_BALANCE, NATIVE_DENOM),
        }
    }))
    .unwrap();

    let amount = Uint128::new(1000000);
    let unchecked_denom = UncheckedDenom::Cw20(cw20_addr.to_string());

    let instantiate_payroll_msg = PayrollInstantiateMsg {
        owner: Some(ALICE.to_string()),
        recipient: BOB.to_string(),
        title: "title".to_string(),
        description: Some("desc".to_string()),
        total: amount,
        denom: unchecked_denom,
        schedule: Schedule::SaturatingLinear,
        vesting_duration_seconds: 200,
        unbonding_duration_seconds: 2592000, // 30 days
        start_time: None,
    };

    // Attempting to call InstantiatePayrollContract directly with cw20 fails
    app.execute_contract(
        Addr::unchecked(ALICE),
        factory_addr.clone(),
        &ExecuteMsg::InstantiateNativePayrollContract {
            instantiate_msg: instantiate_payroll_msg.clone(),
            label: "Payroll".to_string(),
        },
        &coins(amount.into(), NATIVE_DENOM),
    )
    .unwrap_err();

    let res = app
        .execute_contract(
            Addr::unchecked(ALICE),
            cw20_addr,
            &Cw20ExecuteMsg::Send {
                contract: factory_addr.to_string(),
                amount: instantiate_payroll_msg.total,
                msg: to_json_binary(&ReceiveMsg::InstantiatePayrollContract {
                    instantiate_msg: instantiate_payroll_msg,
                    label: "Payroll".to_string(),
                })
                .unwrap(),
            },
            &coins(amount.into(), NATIVE_DENOM),
        )
        .unwrap();

    // Get the payroll address from the instantiate event
    let instantiate_event = &res.events[4];
    assert_eq!(instantiate_event.ty, "instantiate");
    let cw_vesting_addr = instantiate_event.attributes[0].value.clone();

    // Check that admin of contract is owner specified in Instantiation Message
    let contract_info = app
        .wrap()
        .query_wasm_contract_info(cw_vesting_addr.clone())
        .unwrap();
    assert_eq!(contract_info.admin, Some(ALICE.to_string()));

    // Test query by instantiator
    let contracts: Vec<VestingContract> = app
        .wrap()
        .query_wasm_smart(
            factory_addr,
            &QueryMsg::ListVestingContractsByInstantiator {
                instantiator: ALICE.to_string(),
                start_after: None,
                limit: None,
            },
        )
        .unwrap();
    assert_eq!(contracts.len(), 1);

    // Check that the vesting payment contract is active
    let vp: Vest = app
        .wrap()
        .query_wasm_smart(cw_vesting_addr, &PayrollQueryMsg::Info {})
        .unwrap();
    assert_eq!(vp.status, Status::Funded);
}

#[test]
fn test_instantiate_wrong_ownership_native() {
    let mut app = App::default();
    let code_id = app.store_code(cw_payroll_factory_contract());
    let cw_vesting_code_id = app.store_code(cw_vesting_contract());

    let amount = Uint128::new(1000000);
    let unchecked_denom = UncheckedDenom::Native(NATIVE_DENOM.to_string());

    app.sudo(SudoMsg::Bank({
        BankSudo::Mint {
            to_address: "ekez".to_string(),
            amount: coins(amount.u128() * 2, NATIVE_DENOM),
        }
    }))
    .unwrap();
    app.sudo(SudoMsg::Bank({
        BankSudo::Mint {
            to_address: ALICE.to_string(),
            amount: coins(amount.u128() * 2, NATIVE_DENOM),
        }
    }))
    .unwrap();

    // Alice is the owner. Contracts are only allowed if their owner
    // is alice or none and the sender is alice.
    let instantiate = InstantiateMsg {
        owner: Some(ALICE.to_string()),
        vesting_code_id: cw_vesting_code_id,
    };
    let factory_addr = app
        .instantiate_contract(
            code_id,
            Addr::unchecked("CREATOR"),
            &instantiate,
            &[],
            "cw-admin-factory",
            None,
        )
        .unwrap();

    let err: ContractError = app
        .execute_contract(
            Addr::unchecked("ekez"),
            factory_addr,
            &ExecuteMsg::InstantiateNativePayrollContract {
                instantiate_msg: PayrollInstantiateMsg {
                    owner: Some(ALICE.to_string()),
                    recipient: BOB.to_string(),
                    title: "title".to_string(),
                    description: Some("desc".to_string()),
                    total: amount,
                    denom: unchecked_denom,
                    schedule: Schedule::SaturatingLinear,
                    vesting_duration_seconds: 200,
                    unbonding_duration_seconds: 2592000, // 30 days
                    start_time: None,
                },
                label: "vesting".to_string(),
            },
            &coins(amount.u128(), NATIVE_DENOM),
        )
        .unwrap_err()
        .downcast()
        .unwrap();

    // Can't instantiate if you are not the owner.
    assert_eq!(err, ContractError::Unauthorized {});
}

#[test]
fn test_update_vesting_code_id() {
    let mut app = App::default();
    let code_id = app.store_code(cw_payroll_factory_contract());
    let cw_vesting_code_id = app.store_code(cw_vesting_contract());
    let cw_vesting_code_two = app.store_code(cw_vesting_contract());

    // Instantiate factory with only Alice allowed to instantiate payroll contracts
    let instantiate = InstantiateMsg {
        owner: Some(ALICE.to_string()),
        vesting_code_id: cw_vesting_code_id,
    };
    let factory_addr = app
        .instantiate_contract(
            code_id,
            Addr::unchecked("CREATOR"),
            &instantiate,
            &[],
            "cw-admin-factory",
            None,
        )
        .unwrap();

    // Update the code ID to a new one.
    app.execute_contract(
        Addr::unchecked(ALICE),
        factory_addr.clone(),
        &ExecuteMsg::UpdateCodeId {
            vesting_code_id: cw_vesting_code_two,
        },
        &[],
    )
    .unwrap();

    let err: ContractError = app
        .execute_contract(
            Addr::unchecked(BOB),
            factory_addr.clone(),
            &ExecuteMsg::UpdateCodeId {
                vesting_code_id: cw_vesting_code_two,
            },
            &[],
        )
        .unwrap_err()
        .downcast()
        .unwrap();
    assert_eq!(err, ContractError::Ownable(OwnershipError::NotOwner));

    app.sudo(SudoMsg::Bank({
        BankSudo::Mint {
            to_address: ALICE.to_string(),
            amount: coins(INITIAL_BALANCE, NATIVE_DENOM),
        }
    }))
    .unwrap();

    let amount = Uint128::new(1000000);
    let unchecked_denom = UncheckedDenom::Native(NATIVE_DENOM.to_string());

    let instantiate_payroll_msg = ExecuteMsg::InstantiateNativePayrollContract {
        instantiate_msg: PayrollInstantiateMsg {
            owner: Some(ALICE.to_string()),
            recipient: BOB.to_string(),
            title: "title".to_string(),
            description: Some("desc".to_string()),
            total: amount,
            denom: unchecked_denom,
            schedule: Schedule::SaturatingLinear,
            vesting_duration_seconds: 200,
            unbonding_duration_seconds: 2592000, // 30 days
            start_time: None,
        },
        label: "Payroll".to_string(),
    };

    let res = app
        .execute_contract(
            Addr::unchecked(ALICE),
            factory_addr,
            &instantiate_payroll_msg,
            &coins(amount.into(), NATIVE_DENOM),
        )
        .unwrap();

    // Check that the contract was instantiated using the new code ID.
    let instantiate_event = &res.events[2];
    assert_eq!(instantiate_event.ty, "instantiate");
    let cw_vesting_addr = instantiate_event.attributes[0].value.clone();
    let info = app
        .wrap()
        .query_wasm_contract_info(cw_vesting_addr)
        .unwrap();
    assert_eq!(info.code_id, cw_vesting_code_two);
}

/// This test was contributed by Oak Security as part of their audit
/// of cw-vesting. It addresses issue two, "Misconfiguring the total
/// vested amount to be lower than the sent CW20 amount would cause a
/// loss of funds".
#[test]
pub fn test_inconsistent_cw20_amount() {
    let mut app = App::default();
    let code_id = app.store_code(cw_payroll_factory_contract());
    let cw20_code_id = app.store_code(cw20_base_contract());
    let cw_vesting_code_id = app.store_code(cw_vesting_contract());
    // Instantiate cw20 contract with balances for Alice
    let cw20_addr = app
        .instantiate_contract(
            cw20_code_id,
            Addr::unchecked(ALICE),
            &cw20_base::msg::InstantiateMsg {
                name: "cw20 token".to_string(),
                symbol: "cwtwenty".to_string(),
                decimals: 6,
                initial_balances: vec![Cw20Coin {
                    address: ALICE.to_string(),
                    amount: Uint128::new(INITIAL_BALANCE),
                }],
                mint: None,
                marketing: None,
            },
            &[],
            "cw20-base",
            None,
        )
        .unwrap();
    let instantiate = InstantiateMsg {
        owner: Some(ALICE.to_string()),
        vesting_code_id: cw_vesting_code_id,
    };
    let factory_addr = app
        .instantiate_contract(
            code_id,
            Addr::unchecked("CREATOR"),
            &instantiate,
            &[],
            "cw-admin-factory",
            None,
        )
        .unwrap();
    // Mint alice native tokens
    app.sudo(SudoMsg::Bank({
        BankSudo::Mint {
            to_address: ALICE.to_string(),
            amount: coins(INITIAL_BALANCE, NATIVE_DENOM),
        }
    }))
    .unwrap();
    let amount = Uint128::new(1000000);
    let unchecked_denom = UncheckedDenom::Cw20(cw20_addr.to_string());
    let instantiate_payroll_msg = PayrollInstantiateMsg {
        owner: Some(ALICE.to_string()),
        recipient: BOB.to_string(),
        title: "title".to_string(),
        description: Some("desc".to_string()),
        total: amount - Uint128::new(1), // lesser amount than sent
        denom: unchecked_denom,
        schedule: Schedule::SaturatingLinear,
        vesting_duration_seconds: 200,
        unbonding_duration_seconds: 2592000, // 30 days
        start_time: None,
    };
    let err: ContractError = app
        .execute_contract(
            Addr::unchecked(ALICE),
            cw20_addr,
            &Cw20ExecuteMsg::Send {
                contract: factory_addr.to_string(),
                amount,
                msg: to_json_binary(&ReceiveMsg::InstantiatePayrollContract {
                    instantiate_msg: instantiate_payroll_msg,
                    label: "Payroll".to_string(),
                })
                .unwrap(),
            },
            &coins(amount.into(), NATIVE_DENOM), // https://github.com/CosmWasm/cw-plus/issues/862
        )
        .unwrap_err()
        .downcast()
        .unwrap();
    assert_eq!(
        err,
        ContractError::WrongFundAmount {
            sent: amount,
            expected: amount - Uint128::one()
        }
    );
}

/// Instantiates a cw20 token with `INITIAL_BALANCE` for each of
/// `holders`.
fn instantiate_cw20(app: &mut App, cw20_code_id: u64, holders: &[&str]) -> Addr {
    app.instantiate_contract(
        cw20_code_id,
        Addr::unchecked(ALICE),
        &cw20_base::msg::InstantiateMsg {
            name: "cw20 token".to_string(),
            symbol: "cwtwenty".to_string(),
            decimals: 6,
            initial_balances: holders
                .iter()
                .map(|address| Cw20Coin {
                    address: address.to_string(),
                    amount: Uint128::new(INITIAL_BALANCE),
                })
                .collect(),
            mint: None,
            marketing: None,
        },
        &[],
        "cw20-base",
        None,
    )
    .unwrap()
}

/// Instantiates a payroll factory owned by Alice.
fn instantiate_factory(app: &mut App) -> Addr {
    let code_id = app.store_code(cw_payroll_factory_contract());
    let cw_vesting_code_id = app.store_code(cw_vesting_contract());
    app.instantiate_contract(
        code_id,
        Addr::unchecked("CREATOR"),
        &InstantiateMsg {
            owner: Some(ALICE.to_string()),
            vesting_code_id: cw_vesting_code_id,
        },
        &[],
        "cw-payroll-factory",
        None,
    )
    .unwrap()
}

fn payroll_msg(denom: UncheckedDenom, total: Uint128) -> PayrollInstantiateMsg {
    PayrollInstantiateMsg {
        owner: None,
        recipient: BOB.to_string(),
        title: "title".to_string(),
        description: None,
        total,
        denom,
        schedule: Schedule::SaturatingLinear,
        vesting_duration_seconds: 1,
        unbonding_duration_seconds: 0,
        start_time: None,
    }
}

fn cw20_balance(app: &App, cw20: &Addr, address: &Addr) -> Uint128 {
    let res: cw20::BalanceResponse = app
        .wrap()
        .query_wasm_smart(
            cw20,
            &cw20::Cw20QueryMsg::Balance {
                address: address.to_string(),
            },
        )
        .unwrap();
    res.balance
}

fn list_vesting_contracts(app: &App, factory: &Addr) -> Vec<VestingContract> {
    app.wrap()
        .query_wasm_smart(
            factory,
            &QueryMsg::ListVestingContracts {
                start_after: None,
                limit: None,
            },
        )
        .unwrap()
}

/// Calling `Receive` directly, without going through the cw20's
/// `Send`, must not let a non-owner impersonate the factory owner and
/// spend cw20 tokens held by the factory.
#[test]
fn test_direct_receive_with_spoofed_sender_rejected() {
    let mut app = App::default();
    let cw20_code_id = app.store_code(cw20_base_contract());
    let factory_addr = instantiate_factory(&mut app);
    let cw20_addr = instantiate_cw20(&mut app, cw20_code_id, &[ALICE]);

    // The factory holds some tokens, e.g. sent to it by mistake.
    let amount = Uint128::new(1000000);
    app.execute_contract(
        Addr::unchecked(ALICE),
        cw20_addr.clone(),
        &Cw20ExecuteMsg::Transfer {
            recipient: factory_addr.to_string(),
            amount,
        },
        &[],
    )
    .unwrap();

    let err: ContractError = app
        .execute_contract(
            Addr::unchecked("mallory"),
            factory_addr.clone(),
            &ExecuteMsg::Receive(cw20::Cw20ReceiveMsg {
                sender: ALICE.to_string(),
                amount,
                msg: to_json_binary(&ReceiveMsg::InstantiatePayrollContract {
                    instantiate_msg: payroll_msg(
                        UncheckedDenom::Cw20(cw20_addr.to_string()),
                        amount,
                    ),
                    label: "Payroll".to_string(),
                })
                .unwrap(),
            }),
            &[],
        )
        .unwrap_err()
        .downcast()
        .unwrap();
    assert_eq!(err, ContractError::InvalidCw20Sender {});

    // Nothing moved and nothing was recorded.
    assert_eq!(cw20_balance(&app, &cw20_addr, &factory_addr), amount);
    assert!(list_vesting_contracts(&app, &factory_addr).is_empty());
}

/// A `Receive` for a vest denominated in a native token is rejected,
/// even when it comes from the owner.
#[test]
fn test_receive_with_native_denom_rejected() {
    let mut app = App::default();
    let factory_addr = instantiate_factory(&mut app);
    let amount = Uint128::new(1000000);

    let err: ContractError = app
        .execute_contract(
            Addr::unchecked(ALICE),
            factory_addr.clone(),
            &ExecuteMsg::Receive(cw20::Cw20ReceiveMsg {
                sender: ALICE.to_string(),
                amount,
                msg: to_json_binary(&ReceiveMsg::InstantiatePayrollContract {
                    instantiate_msg: payroll_msg(
                        UncheckedDenom::Native(NATIVE_DENOM.to_string()),
                        amount,
                    ),
                    label: "Payroll".to_string(),
                })
                .unwrap(),
            }),
            &[],
        )
        .unwrap_err()
        .downcast()
        .unwrap();
    assert_eq!(err, ContractError::InvalidCw20Sender {});
    assert!(list_vesting_contracts(&app, &factory_addr).is_empty());
}

/// Sending one cw20 to the factory must not fund a vest denominated
/// in a different cw20 from the factory's own balance.
#[test]
fn test_receive_from_different_cw20_rejected() {
    let mut app = App::default();
    let cw20_code_id = app.store_code(cw20_base_contract());
    let factory_addr = instantiate_factory(&mut app);
    let cheap_cw20 = instantiate_cw20(&mut app, cw20_code_id, &[ALICE]);
    let valuable_cw20 = instantiate_cw20(&mut app, cw20_code_id, &[ALICE]);

    // The factory holds some of the valuable token.
    let amount = Uint128::new(1000000);
    app.execute_contract(
        Addr::unchecked(ALICE),
        valuable_cw20.clone(),
        &Cw20ExecuteMsg::Transfer {
            recipient: factory_addr.to_string(),
            amount,
        },
        &[],
    )
    .unwrap();

    let err: ContractError = app
        .execute_contract(
            Addr::unchecked(ALICE),
            cheap_cw20.clone(),
            &Cw20ExecuteMsg::Send {
                contract: factory_addr.to_string(),
                amount,
                msg: to_json_binary(&ReceiveMsg::InstantiatePayrollContract {
                    instantiate_msg: payroll_msg(
                        UncheckedDenom::Cw20(valuable_cw20.to_string()),
                        amount,
                    ),
                    label: "Payroll".to_string(),
                })
                .unwrap(),
            },
            &[],
        )
        .unwrap_err()
        .downcast()
        .unwrap();
    assert_eq!(err, ContractError::InvalidCw20Sender {});

    assert_eq!(cw20_balance(&app, &valuable_cw20, &factory_addr), amount);
    assert_eq!(
        cw20_balance(&app, &cheap_cw20, &factory_addr),
        Uint128::zero()
    );
    assert!(list_vesting_contracts(&app, &factory_addr).is_empty());
}

/// The cw20 `Send` flow still instantiates and funds the vest, and
/// records the cw20 sender as the instantiator.
#[test]
fn test_receive_from_matching_cw20_funds_vest() {
    let mut app = App::default();
    let cw20_code_id = app.store_code(cw20_base_contract());
    let factory_addr = instantiate_factory(&mut app);
    let cw20_addr = instantiate_cw20(&mut app, cw20_code_id, &[ALICE]);
    let amount = Uint128::new(1000000);

    app.execute_contract(
        Addr::unchecked(ALICE),
        cw20_addr.clone(),
        &Cw20ExecuteMsg::Send {
            contract: factory_addr.to_string(),
            amount,
            msg: to_json_binary(&ReceiveMsg::InstantiatePayrollContract {
                instantiate_msg: payroll_msg(UncheckedDenom::Cw20(cw20_addr.to_string()), amount),
                label: "Payroll".to_string(),
            })
            .unwrap(),
        },
        &[],
    )
    .unwrap();

    let contracts = list_vesting_contracts(&app, &factory_addr);
    assert_eq!(contracts.len(), 1);
    assert_eq!(contracts[0].instantiator, ALICE);
    let vesting_addr = Addr::unchecked(contracts[0].contract.clone());

    let vest: Vest = app
        .wrap()
        .query_wasm_smart(&vesting_addr, &PayrollQueryMsg::Info {})
        .unwrap();
    assert_eq!(vest.status, Status::Funded);
    assert_eq!(cw20_balance(&app, &cw20_addr, &vesting_addr), amount);
    assert_eq!(
        cw20_balance(&app, &cw20_addr, &factory_addr),
        Uint128::zero()
    );
}

/// Migrating sets the contract version to the current one, so
/// deployed factories can be upgraded in place.
#[test]
fn test_migrate_update_version() {
    use crate::contract::{migrate, CONTRACT_NAME, CONTRACT_VERSION};
    use crate::msg::MigrateMsg;
    use cosmwasm_std::testing::{mock_dependencies, mock_env};

    let mut deps = mock_dependencies();
    cw2::set_contract_version(&mut deps.storage, "crates.io:cw-payroll-factory", "0.0.1").unwrap();
    migrate(deps.as_mut(), mock_env(), MigrateMsg {}).unwrap();
    let version = cw2::get_contract_version(&deps.storage).unwrap();
    assert_eq!(version.version, CONTRACT_VERSION);
    assert_eq!(version.contract, CONTRACT_NAME);
}

/// A deployed factory with an admin can be migrated in place.
#[test]
fn test_migrate_deployed_factory() {
    let mut app = App::default();
    let code_id = app.store_code(cw_payroll_factory_contract());
    let cw_vesting_code_id = app.store_code(cw_vesting_contract());
    let factory_addr = app
        .instantiate_contract(
            code_id,
            Addr::unchecked("CREATOR"),
            &InstantiateMsg {
                owner: Some(ALICE.to_string()),
                vesting_code_id: cw_vesting_code_id,
            },
            &[],
            "cw-payroll-factory",
            Some("CREATOR".to_string()),
        )
        .unwrap();

    let new_code_id = app.store_code(cw_payroll_factory_contract());
    app.migrate_contract(
        Addr::unchecked("CREATOR"),
        factory_addr.clone(),
        &crate::msg::MigrateMsg {},
        new_code_id,
    )
    .unwrap();

    let info = app
        .wrap()
        .query_wasm_contract_info(factory_addr.clone())
        .unwrap();
    assert_eq!(info.code_id, new_code_id);
    let code_id: u64 = app
        .wrap()
        .query_wasm_smart(factory_addr, &QueryMsg::CodeId {})
        .unwrap();
    assert_eq!(code_id, cw_vesting_code_id);
}
