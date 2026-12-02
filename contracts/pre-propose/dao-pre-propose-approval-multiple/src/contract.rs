#[cfg(not(feature = "library"))]
use cosmwasm_std::entry_point;
use cosmwasm_std::{
    to_json_binary, Addr, Binary, CosmosMsg, Deps, DepsMut, Empty, Env, MessageInfo, Order, Reply,
    Response, StdError, StdResult, SubMsg, SubMsgResult, WasmMsg,
};
use cw2::set_contract_version;
use cw_paginate_storage::paginate_map_values;
use dao_pre_propose_base::{
    error::PreProposeError, msg::ExecuteMsg as ExecuteBase, state::PreProposeContract,
};
use dao_voting::approval::{ApprovalProposalStatus, ApproverProposeMessage};
use dao_voting::deposit::{CheckedDepositInfo, DepositRefundPolicy};
use dao_voting::proposal::{MultipleChoiceProposeMsg as ProposeMsg, MAX_PROPOSAL_SIZE};

use crate::msg::{
    ExecuteExt, ExecuteMsg, InstantiateExt, InstantiateMsg, MigrateMsg, ProposeMessage,
    ProposeMessageInternal, QueryExt, QueryMsg,
};
use crate::state::{
    advance_approval_id, Proposal, APPROVER, COMPLETED_PROPOSALS,
    CREATED_PROPOSAL_TO_COMPLETED_PROPOSAL, PENDING_PROPOSALS,
};

pub(crate) const CONTRACT_NAME: &str = "crates.io:dao-pre-propose-approval-multiple";
pub(crate) const CONTRACT_VERSION: &str = env!("CARGO_PKG_VERSION");

type PrePropose = PreProposeContract<InstantiateExt, ExecuteExt, QueryExt, Empty, ProposeMessage>;

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn instantiate(
    mut deps: DepsMut,
    env: Env,
    info: MessageInfo,
    msg: InstantiateMsg,
) -> Result<Response, PreProposeError> {
    let approver = deps.api.addr_validate(&msg.extension.approver)?;
    APPROVER.save(deps.storage, &approver)?;

    let resp = PrePropose::default().instantiate(deps.branch(), env, info, msg)?;
    set_contract_version(deps.storage, CONTRACT_NAME, CONTRACT_VERSION)?;
    Ok(resp.add_attribute("approver", approver.to_string()))
}

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn execute(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    msg: ExecuteMsg,
) -> Result<Response, PreProposeError> {
    match msg {
        ExecuteMsg::Propose { msg } => execute_propose(deps, env, info, msg),

        ExecuteMsg::AddProposalSubmittedHook { address } => {
            execute_add_approver_hook(deps, info, address)
        }
        ExecuteMsg::RemoveProposalSubmittedHook { address } => {
            execute_remove_approver_hook(deps, info, address)
        }

        ExecuteMsg::Extension { msg } => match msg {
            ExecuteExt::Approve { id } => execute_approve(deps, info, id),
            ExecuteExt::Reject { id } => execute_reject(deps, info, id),
            ExecuteExt::UpdateApprover { address } => execute_update_approver(deps, info, address),
        },
        // Default pre-propose-base behavior for all other messages
        _ => PrePropose::default().execute(deps, env, info, msg),
    }
}

pub fn execute_propose(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    msg: ProposeMessage,
) -> Result<Response, PreProposeError> {
    let pre_propose_base = PrePropose::default();
    let config = pre_propose_base.config.load(deps.storage)?;

    pre_propose_base.check_can_submit(deps.as_ref(), info.sender.clone())?;

    // Take deposit, if configured.
    let deposit_messages = if let Some(ref deposit_info) = config.deposit_info {
        deposit_info.check_native_deposit_paid(&info)?;
        deposit_info.get_take_deposit_messages(&info.sender, &env.contract.address)?
    } else {
        vec![]
    };

    let approval_id = advance_approval_id(deps.storage)?;

    let propose_msg_internal = match msg {
        ProposeMessage::Propose {
            title,
            description,
            choices,
            vote,
        } => ProposeMsg {
            title,
            description,
            choices,
            proposer: Some(info.sender.to_string()),
            vote,
        },
    };

    // The proposal is only created in the proposal module once it is
    // approved, so reject anything up front that we already know the
    // proposal module would refuse. This is defence in depth: voting power
    // and DAO activity can still change before approval, which `reply`
    // handles.
    let checked_choices = propose_msg_internal.choices.clone().into_checked()?;
    check_proposal_size(&propose_msg_internal)?;
    if let Some(vote) = &propose_msg_internal.vote {
        if vote.vote.option_id as usize >= checked_choices.options.len() {
            return Err(PreProposeError::Std(StdError::generic_err(format!(
                "invalid vote: option {} does not exist",
                vote.vote.option_id
            ))));
        }
        check_has_voting_power(deps.as_ref(), &pre_propose_base, &info.sender)?;
    }

    // Prepare proposal submitted hooks msg to notify approver.  Make
    // a proposal on the approver DAO to approve this pre-proposal
    let hooks_msgs =
        pre_propose_base
            .proposal_submitted_hooks
            .prepare_hooks(deps.storage, |a| {
                let execute_msg = WasmMsg::Execute {
                    contract_addr: a.into_string(),
                    msg: to_json_binary(&ExecuteBase::<ApproverProposeMessage, Empty>::Propose {
                        msg: ApproverProposeMessage::Propose {
                            title: propose_msg_internal.title.clone(),
                            description: propose_msg_internal.description.clone(),
                            approval_id,
                        },
                    })?,
                    funds: vec![],
                };
                Ok(SubMsg::new(execute_msg))
            })?;

    let approver = APPROVER.load(deps.storage)?;

    // Save the proposal and its information as pending.
    PENDING_PROPOSALS.save(
        deps.storage,
        approval_id,
        &Proposal {
            status: ApprovalProposalStatus::Pending {},
            approval_id,
            approver: approver.clone(),
            proposer: info.sender,
            msg: propose_msg_internal,
            deposit: config.deposit_info,
        },
    )?;

    Ok(Response::default()
        .add_messages(deposit_messages)
        .add_submessages(hooks_msgs)
        .add_attribute("method", "pre-propose")
        .add_attribute("id", approval_id.to_string())
        .add_attribute("approver", approver.to_string()))
}

pub fn execute_approve(
    deps: DepsMut,
    info: MessageInfo,
    id: u64,
) -> Result<Response, PreProposeError> {
    // Load proposal and send propose message to the proposal module
    let proposal = PENDING_PROPOSALS.may_load(deps.storage, id)?;
    match proposal {
        Some(proposal) => {
            // Check sender is the approver
            if proposal.approver != info.sender {
                return Err(PreProposeError::Unauthorized {});
            }

            let proposal_module = PrePropose::default().proposal_module.load(deps.storage)?;

            // Snapshot the deposit for the proposal that we're about
            // to create.
            let proposal_id = deps.querier.query_wasm_smart(
                &proposal_module,
                &dao_interface::proposal::Query::NextProposalId {},
            )?;
            PrePropose::default().deposits.save(
                deps.storage,
                proposal_id,
                &(proposal.deposit.clone(), proposal.proposer.clone()),
            )?;

            // Creating the proposal can fail, for example if the proposer
            // lost their voting power and asked for an automatic vote, or
            // the DAO became inactive. That failure must not make this
            // message fail, because the approver may be a pre-propose
            // module whose proposal completed hook errors would open the
            // approver DAO's proposal creation to anyone. Catch the error
            // in `reply` and resolve the proposal there instead.
            let propose_messsage = SubMsg::reply_on_error(
                WasmMsg::Execute {
                    contract_addr: proposal_module.into_string(),
                    msg: to_json_binary(&ProposeMessageInternal::Propose(proposal.msg.clone()))?,
                    funds: vec![],
                },
                id,
            );

            COMPLETED_PROPOSALS.save(
                deps.storage,
                id,
                &Proposal {
                    status: ApprovalProposalStatus::Approved {
                        created_proposal_id: proposal_id,
                    },
                    approval_id: proposal.approval_id,
                    approver: proposal.approver,
                    proposer: proposal.proposer,
                    msg: proposal.msg,
                    deposit: proposal.deposit,
                },
            )?;
            CREATED_PROPOSAL_TO_COMPLETED_PROPOSAL.save(deps.storage, proposal_id, &id)?;
            PENDING_PROPOSALS.remove(deps.storage, id);

            Ok(Response::default()
                .add_submessage(propose_messsage)
                .add_attribute("method", "proposal_approved")
                .add_attribute("approval_id", id.to_string())
                .add_attribute("proposal_id", proposal_id.to_string()))
        }
        None => Err(PreProposeError::ProposalNotFound {}),
    }
}

pub fn execute_reject(
    deps: DepsMut,
    info: MessageInfo,
    id: u64,
) -> Result<Response, PreProposeError> {
    let Proposal {
        approval_id,
        approver,
        proposer,
        msg,
        deposit,
        ..
    } = PENDING_PROPOSALS
        .may_load(deps.storage, id)?
        .ok_or(PreProposeError::ProposalNotFound {})?;

    // Check sender is the approver
    if approver != info.sender {
        return Err(PreProposeError::Unauthorized {});
    }

    COMPLETED_PROPOSALS.save(
        deps.storage,
        id,
        &Proposal {
            status: ApprovalProposalStatus::Rejected {},
            approval_id,
            approver,
            proposer: proposer.clone(),
            msg: msg.clone(),
            deposit: deposit.clone(),
        },
    )?;
    PENDING_PROPOSALS.remove(deps.storage, id);

    let messages = get_rejected_deposit_messages(deps.as_ref(), &deposit, &proposer)?;

    Ok(Response::default()
        .add_attribute("method", "proposal_rejected")
        .add_attribute("proposal", id.to_string())
        .add_attribute("deposit_info", to_json_binary(&deposit)?.to_string())
        .add_messages(messages))
}

/// Returns the messages that send the deposit of a proposal that did not get
/// created in the proposal module to its receiver. Refund can be issued if
/// deposits are always refunded. `OnlyPassed` and `Never` refund deposit
/// policies do not apply here, so the DAO gets the deposit.
fn get_rejected_deposit_messages(
    deps: Deps,
    deposit: &Option<CheckedDepositInfo>,
    proposer: &Addr,
) -> Result<Vec<CosmosMsg>, PreProposeError> {
    Ok(match deposit {
        Some(deposit_info) => {
            if deposit_info.refund_policy == DepositRefundPolicy::Always {
                deposit_info.get_return_deposit_message(proposer)?
            } else {
                // If the proposer doesn't get the deposit, the DAO does.
                let dao = PrePropose::default().dao.load(deps.storage)?;
                deposit_info.get_return_deposit_message(&dao)?
            }
        }
        None => vec![],
    })
}

/// Errors if the proposal would be too large for the proposal module to store
/// once approved. The proposal module stores more fields than the propose
/// message, so this only catches proposals that would certainly fail. The
/// automatic vote (and its rationale) is left out because the proposal module
/// stores it separately from the proposal, so it does not count towards the
/// size limit.
fn check_proposal_size(msg: &ProposeMsg) -> Result<(), PreProposeError> {
    let stored = ProposeMsg {
        vote: None,
        ..msg.clone()
    };
    let size = cosmwasm_std::to_json_vec(&stored)?.len() as u64;
    if size > MAX_PROPOSAL_SIZE {
        return Err(PreProposeError::Std(StdError::generic_err(format!(
            "proposal is too large: {size} bytes exceeds the maximum of {MAX_PROPOSAL_SIZE} bytes"
        ))));
    }
    Ok(())
}

/// Errors if the proposer has no voting power in the DAO, since the proposal
/// module rejects an automatic vote from an address without voting power.
fn check_has_voting_power(
    deps: Deps,
    pre_propose_base: &PrePropose,
    proposer: &Addr,
) -> Result<(), PreProposeError> {
    let dao = pre_propose_base.dao.load(deps.storage)?;
    let voting_power: dao_interface::voting::VotingPowerAtHeightResponse =
        deps.querier.query_wasm_smart(
            dao,
            &dao_interface::msg::QueryMsg::VotingPowerAtHeight {
                address: proposer.to_string(),
                height: None,
            },
        )?;
    if voting_power.power.is_zero() {
        return Err(PreProposeError::Std(StdError::generic_err(
            "proposer has no voting power, so the proposal cannot include a vote",
        )));
    }
    Ok(())
}

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn reply(deps: DepsMut, _env: Env, msg: Reply) -> Result<Response, PreProposeError> {
    // The only submessage this contract sends with a reply is the propose
    // message in `execute_approve`, sent with `reply_on_error` and the
    // approval ID as the reply ID.
    let id = msg.id;
    let error = match msg.result {
        SubMsgResult::Err(error) => error,
        SubMsgResult::Ok(_) => return Err(PreProposeError::UnknownReplyID {}),
    };

    let proposal = COMPLETED_PROPOSALS
        .may_load(deps.storage, id)?
        .ok_or(PreProposeError::UnknownReplyID {})?;
    let created_proposal_id = match proposal.status {
        ApprovalProposalStatus::Approved {
            created_proposal_id,
        } => created_proposal_id,
        _ => return Err(PreProposeError::UnknownReplyID {}),
    };

    // The proposal was never created, so undo the state saved for it in
    // `execute_approve`. The created proposal ID is reused by the next
    // proposal that does get created.
    PrePropose::default()
        .deposits
        .remove(deps.storage, created_proposal_id);
    CREATED_PROPOSAL_TO_COMPLETED_PROPOSAL.remove(deps.storage, created_proposal_id);

    // Resolve the proposal as rejected. There is no dedicated status for a
    // proposal that failed to be created so that existing clients can still
    // parse the status. The `proposal_creation_failed` attribute records the
    // reason.
    COMPLETED_PROPOSALS.save(
        deps.storage,
        id,
        &Proposal {
            status: ApprovalProposalStatus::Rejected {},
            ..proposal.clone()
        },
    )?;

    let messages =
        get_rejected_deposit_messages(deps.as_ref(), &proposal.deposit, &proposal.proposer)?;

    Ok(Response::default()
        .add_attribute("method", "proposal_creation_failed")
        .add_attribute("approval_id", id.to_string())
        .add_attribute("proposal_creation_failed", error)
        .add_attribute(
            "deposit_info",
            to_json_binary(&proposal.deposit)?.to_string(),
        )
        .add_messages(messages))
}

pub fn execute_update_approver(
    deps: DepsMut,
    info: MessageInfo,
    address: String,
) -> Result<Response, PreProposeError> {
    // Check sender is the approver
    let approver = APPROVER.load(deps.storage)?;
    if approver != info.sender {
        return Err(PreProposeError::Unauthorized {});
    }

    // Validate address and save new approver
    let addr = deps.api.addr_validate(&address)?;
    APPROVER.save(deps.storage, &addr)?;

    Ok(Response::default())
}

pub fn execute_add_approver_hook(
    deps: DepsMut,
    info: MessageInfo,
    address: String,
) -> Result<Response, PreProposeError> {
    let pre_propose_base = PrePropose::default();

    let dao = pre_propose_base.dao.load(deps.storage)?;
    let approver = APPROVER.load(deps.storage)?;

    // Check sender is the approver or the parent DAO
    if approver != info.sender && dao != info.sender {
        return Err(PreProposeError::Unauthorized {});
    }

    let addr = deps.api.addr_validate(&address)?;
    pre_propose_base
        .proposal_submitted_hooks
        .add_hook(deps.storage, addr)?;

    Ok(Response::default())
}

pub fn execute_remove_approver_hook(
    deps: DepsMut,
    info: MessageInfo,
    address: String,
) -> Result<Response, PreProposeError> {
    let pre_propose_base = PrePropose::default();

    let dao = pre_propose_base.dao.load(deps.storage)?;
    let approver = APPROVER.load(deps.storage)?;

    // Check sender is the approver or the parent DAO
    if approver != info.sender && dao != info.sender {
        return Err(PreProposeError::Unauthorized {});
    }

    // Validate address
    let addr = deps.api.addr_validate(&address)?;

    // remove hook
    pre_propose_base
        .proposal_submitted_hooks
        .remove_hook(deps.storage, addr)?;

    Ok(Response::default())
}

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn query(deps: Deps, env: Env, msg: QueryMsg) -> StdResult<Binary> {
    match msg {
        QueryMsg::QueryExtension { msg } => match msg {
            QueryExt::Approver {} => to_json_binary(&APPROVER.load(deps.storage)?),
            QueryExt::IsPending { id } => {
                let pending = PENDING_PROPOSALS.may_load(deps.storage, id)?.is_some();
                // Force load completed proposal if not pending, throwing error
                // if not found.
                if !pending {
                    COMPLETED_PROPOSALS.load(deps.storage, id)?;
                }

                to_json_binary(&pending)
            }
            QueryExt::Proposal { id } => {
                if let Some(pending) = PENDING_PROPOSALS.may_load(deps.storage, id)? {
                    to_json_binary(&pending)
                } else {
                    // Force load completed proposal if not pending, throwing
                    // error if not found.
                    to_json_binary(&COMPLETED_PROPOSALS.load(deps.storage, id)?)
                }
            }
            QueryExt::PendingProposal { id } => {
                to_json_binary(&PENDING_PROPOSALS.load(deps.storage, id)?)
            }
            QueryExt::PendingProposals { start_after, limit } => {
                to_json_binary(&paginate_map_values(
                    deps,
                    &PENDING_PROPOSALS,
                    start_after,
                    limit,
                    Order::Ascending,
                )?)
            }
            QueryExt::ReversePendingProposals {
                start_before,
                limit,
            } => to_json_binary(&paginate_map_values(
                deps,
                &PENDING_PROPOSALS,
                start_before,
                limit,
                Order::Descending,
            )?),
            QueryExt::CompletedProposal { id } => {
                to_json_binary(&COMPLETED_PROPOSALS.load(deps.storage, id)?)
            }
            QueryExt::CompletedProposals { start_after, limit } => {
                to_json_binary(&paginate_map_values(
                    deps,
                    &COMPLETED_PROPOSALS,
                    start_after,
                    limit,
                    Order::Ascending,
                )?)
            }
            QueryExt::ReverseCompletedProposals {
                start_before,
                limit,
            } => to_json_binary(&paginate_map_values(
                deps,
                &COMPLETED_PROPOSALS,
                start_before,
                limit,
                Order::Descending,
            )?),
            QueryExt::CompletedProposalIdForCreatedProposalId { id } => {
                to_json_binary(&CREATED_PROPOSAL_TO_COMPLETED_PROPOSAL.may_load(deps.storage, id)?)
            }
        },
        _ => PrePropose::default().query(deps, env, msg),
    }
}

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn migrate(mut deps: DepsMut, _env: Env, msg: MigrateMsg) -> Result<Response, PreProposeError> {
    let res = PrePropose::default().migrate(deps.branch(), msg);
    set_contract_version(deps.storage, CONTRACT_NAME, CONTRACT_VERSION)?;
    res
}
