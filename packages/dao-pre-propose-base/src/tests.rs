use cosmwasm_std::{
    from_json,
    testing::{mock_dependencies, mock_env, mock_info},
    to_json_binary, Addr, Binary, ContractResult, Empty, Response, SubMsg, WasmMsg,
};
use cw_hooks::HooksResponse;
use dao_voting::{pre_propose::PreProposeSubmissionPolicy, status::Status};

use crate::{
    error::PreProposeError,
    msg::{ExecuteMsg, QueryMsg},
    state::{Config, PreProposeContract},
};

type Contract = PreProposeContract<Empty, Empty, Empty, Empty, Empty>;

#[test]
fn test_completed_hook_status_invariant() {
    let mut deps = mock_dependencies();
    let info = mock_info("pm", &[]);

    let module = Contract::default();

    module
        .proposal_module
        .save(&mut deps.storage, &Addr::unchecked("pm"))
        .unwrap();

    let res = module.execute(
        deps.as_mut(),
        mock_env(),
        info,
        ExecuteMsg::ProposalCompletedHook {
            proposal_id: 1,
            new_status: Status::Passed,
        },
    );

    assert_eq!(
        res.unwrap_err(),
        PreProposeError::NotCompleted {
            status: Status::Passed
        }
    );
}

#[test]
fn test_completed_hook_auth() {
    let mut deps = mock_dependencies();
    let info = mock_info("evil", &[]);
    let module = Contract::default();

    module
        .proposal_module
        .save(&mut deps.storage, &Addr::unchecked("pm"))
        .unwrap();

    let res = module.execute(
        deps.as_mut(),
        mock_env(),
        info,
        ExecuteMsg::ProposalCompletedHook {
            proposal_id: 1,
            new_status: Status::Passed,
        },
    );

    assert_eq!(res.unwrap_err(), PreProposeError::NotModule {});
}

#[test]
fn test_proposal_submitted_hooks() {
    let mut deps = mock_dependencies();
    let module = Contract::default();

    module
        .dao
        .save(&mut deps.storage, &Addr::unchecked("d"))
        .unwrap();
    module
        .proposal_module
        .save(&mut deps.storage, &Addr::unchecked("pm"))
        .unwrap();
    module
        .config
        .save(
            &mut deps.storage,
            &Config {
                deposit_info: None,
                submission_policy: PreProposeSubmissionPolicy::Anyone { denylist: vec![] },
            },
        )
        .unwrap();

    // The DAO can add a hook.
    let info = mock_info("d", &[]);
    module
        .execute_add_proposal_submitted_hook(deps.as_mut(), info, "one".to_string())
        .unwrap();
    let hooks: HooksResponse = from_json(
        module
            .query(
                deps.as_ref(),
                mock_env(),
                QueryMsg::ProposalSubmittedHooks {},
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(hooks.hooks, vec!["one".to_string()]);

    // Non-DAO addresses can not add hooks.
    let info = mock_info("n", &[]);
    let err = module
        .execute_add_proposal_submitted_hook(deps.as_mut(), info, "two".to_string())
        .unwrap_err();
    assert_eq!(err, PreProposeError::NotDao {});

    deps.querier.update_wasm(|_| {
        // for responding to the next proposal ID query that gets fired by propose.
        cosmwasm_std::SystemResult::Ok(ContractResult::Ok(to_json_binary(&1u64).unwrap()))
    });

    // The hooks fire when a proposal is created.
    let res = module
        .execute(
            deps.as_mut(),
            mock_env(),
            mock_info("a", &[]),
            ExecuteMsg::Propose {
                msg: Empty::default(),
            },
        )
        .unwrap();
    assert_eq!(
        res.messages[1],
        SubMsg::new(WasmMsg::Execute {
            contract_addr: "one".to_string(),
            msg: to_json_binary(&Empty::default()).unwrap(),
            funds: vec![],
        })
    );

    // Non-DAO addresses can not remove hooks.
    let info = mock_info("n", &[]);
    let err = module
        .execute_remove_proposal_submitted_hook(deps.as_mut(), info, "one".to_string())
        .unwrap_err();
    assert_eq!(err, PreProposeError::NotDao {});

    // The DAO can remove a hook.
    let info = mock_info("d", &[]);
    module
        .execute_remove_proposal_submitted_hook(deps.as_mut(), info, "one".to_string())
        .unwrap();
    let hooks: HooksResponse = from_json(
        module
            .query(
                deps.as_ref(),
                mock_env(),
                QueryMsg::ProposalSubmittedHooks {},
            )
            .unwrap(),
    )
    .unwrap();
    assert!(hooks.hooks.is_empty());
}

#[test]
fn test_query_ext_does_nothing() {
    let deps = mock_dependencies();
    let module = Contract::default();

    let res = module
        .query(
            deps.as_ref(),
            mock_env(),
            QueryMsg::QueryExtension {
                msg: Empty::default(),
            },
        )
        .unwrap();
    assert_eq!(res, Binary::default())
}

#[test]
fn test_execute_ext_does_nothing() {
    let mut deps = mock_dependencies();
    let module = Contract::default();

    let res = module
        .execute(
            deps.as_mut(),
            mock_env(),
            mock_info("addr", &[]),
            ExecuteMsg::Extension {
                msg: Empty::default(),
            },
        )
        .unwrap();
    assert_eq!(res, Response::default())
}

#[test]
fn test_check_compatible_version() {
    use crate::execute::check_compatible_version;

    // Same major version, from v2.5.0 up to and including the new version.
    check_compatible_version("2.5.0", "2.8.0").unwrap();
    check_compatible_version("2.7.3", "2.8.0").unwrap();
    check_compatible_version("2.8.0-alpha.4", "2.8.0").unwrap();
    check_compatible_version("2.8.0", "2.8.0").unwrap();

    for actual in [
        // Downgrades.
        "2.8.1",
        "2.9.0",
        "2.8.0",
        // Other major versions.
        "1.0.0",
        "3.0.0",
        // Older layouts that need `FromUnderV250`.
        "2.4.1",
        "2.5.0-alpha.1",
        // Not a version.
        "garbage",
    ] {
        let current = if actual == "2.8.0" {
            "2.8.0-alpha.4"
        } else {
            "2.8.0"
        };
        let err = check_compatible_version(actual, current).unwrap_err();
        assert!(
            matches!(err, PreProposeError::CannotMigrateVersion { .. }),
            "{actual}: {err}"
        );
    }
}

#[test]
fn test_migrate_from_compatible() {
    use crate::msg::MigrateMsg;

    let mut deps = mock_dependencies();
    let module = Contract::default();
    let config = Config {
        deposit_info: None,
        submission_policy: PreProposeSubmissionPolicy::Anyone { denylist: vec![] },
    };
    module.config.save(&mut deps.storage, &config).unwrap();
    module
        .dao
        .save(&mut deps.storage, &Addr::unchecked("dao"))
        .unwrap();

    // A same major version migration keeps state and updates the version.
    cw2::set_contract_version(&mut deps.storage, "crates.io:some-pre-propose", "2.5.0").unwrap();
    module
        .migrate(deps.as_mut(), MigrateMsg::FromCompatible {})
        .unwrap();
    assert_eq!(module.config.load(&deps.storage).unwrap(), config);
    assert_eq!(
        module.dao.load(&deps.storage).unwrap(),
        Addr::unchecked("dao")
    );
    assert_eq!(
        cw2::get_contract_version(&deps.storage).unwrap().version,
        env!("CARGO_PKG_VERSION")
    );

    // A downgrade is refused.
    cw2::set_contract_version(&mut deps.storage, "crates.io:some-pre-propose", "2.99.0").unwrap();
    let err = module
        .migrate(deps.as_mut(), MigrateMsg::FromCompatible {})
        .unwrap_err();
    assert!(matches!(err, PreProposeError::CannotMigrateVersion { .. }));

    // Another major version is refused.
    cw2::set_contract_version(&mut deps.storage, "crates.io:some-pre-propose", "1.0.0").unwrap();
    let err = module
        .migrate(deps.as_mut(), MigrateMsg::FromCompatible {})
        .unwrap_err();
    assert!(matches!(err, PreProposeError::CannotMigrateVersion { .. }));

    // `FromUnderV250` still only accepts v2.4.x.
    cw2::set_contract_version(&mut deps.storage, "crates.io:some-pre-propose", "2.5.0").unwrap();
    let err = module
        .migrate(deps.as_mut(), MigrateMsg::FromUnderV250 { policy: None })
        .unwrap_err();
    assert_eq!(
        err,
        PreProposeError::CannotMigrateVersion {
            required: ">=2.4.1, <2.5.0".to_string(),
            actual: "2.5.0".to_string(),
        }
    );
}
