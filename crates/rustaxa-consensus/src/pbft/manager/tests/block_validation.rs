//! Check validation order and the session behavior when FinalChain must catch up.

use super::*;

#[test]
fn block_validation_planner_drives_remaining_live_checks_in_protocol_order() {
    let mut fact = block_validation_fact();

    let plan = plan_pbft_manager_block_validation(fact.clone());
    assert_eq!(plan.action, PbftManagerBlockValidationAction::RunCheck);
    assert_eq!(
        plan.next_check,
        PbftManagerBlockValidationNextCheck::CheckPbftChain
    );

    fact.pbft_chain_status = PbftManagerBlockValidationFactStatus::Valid;
    let plan = plan_pbft_manager_block_validation(fact.clone());
    assert_eq!(
        plan.next_check,
        PbftManagerBlockValidationNextCheck::ValidateFinalChainHash
    );

    fact.final_chain_hash_status = PbftManagerBlockValidationFactStatus::Valid;
    let plan = plan_pbft_manager_block_validation(fact.clone());
    assert_eq!(
        plan.next_check,
        PbftManagerBlockValidationNextCheck::CheckRewardVotes
    );

    fact.reward_votes_status = PbftManagerBlockValidationFactStatus::Valid;
    let plan = plan_pbft_manager_block_validation(fact.clone());
    assert_eq!(
        plan.next_check,
        PbftManagerBlockValidationNextCheck::CheckDagOrder
    );

    fact.dag_order_status = PbftManagerBlockValidationFactStatus::Valid;
    let plan = plan_pbft_manager_block_validation(fact);
    assert_eq!(plan.action, PbftManagerBlockValidationAction::Accept);
    assert_eq!(plan.status, PbftManagerBlockValidationStatus::Accepted);
}

#[test]
fn block_validation_session_drives_remaining_live_checks_in_protocol_order() {
    let mut session = create_pbft_manager_block_validation_session(block_validation_fact());

    let plan = next_pbft_manager_block_validation_session(&mut session);
    assert_eq!(
        plan.next_check,
        PbftManagerBlockValidationNextCheck::CheckPbftChain
    );

    let plan = report_pbft_manager_block_validation_session_check(
        &mut session,
        PbftManagerBlockValidationFactStatus::Valid,
    );
    assert_eq!(
        plan.next_check,
        PbftManagerBlockValidationNextCheck::ValidateFinalChainHash
    );

    let plan = report_pbft_manager_block_validation_session_check(
        &mut session,
        PbftManagerBlockValidationFactStatus::Valid,
    );
    assert_eq!(
        plan.next_check,
        PbftManagerBlockValidationNextCheck::CheckRewardVotes
    );

    let plan = report_pbft_manager_block_validation_session_check(
        &mut session,
        PbftManagerBlockValidationFactStatus::Valid,
    );
    assert_eq!(
        plan.next_check,
        PbftManagerBlockValidationNextCheck::CheckDagOrder
    );

    let plan = report_pbft_manager_block_validation_session_check(
        &mut session,
        PbftManagerBlockValidationFactStatus::Valid,
    );
    assert_eq!(plan.action, PbftManagerBlockValidationAction::Accept);
    assert_eq!(plan.status, PbftManagerBlockValidationStatus::Accepted);
}

#[test]
fn block_validation_session_supports_final_chain_wait_retry() {
    let mut session = create_pbft_manager_block_validation_session(block_validation_fact());
    let _ = next_pbft_manager_block_validation_session(&mut session);
    let plan = report_pbft_manager_block_validation_session_check(
        &mut session,
        PbftManagerBlockValidationFactStatus::Valid,
    );
    assert_eq!(
        plan.next_check,
        PbftManagerBlockValidationNextCheck::ValidateFinalChainHash
    );

    let plan = report_pbft_manager_block_validation_session_check(
        &mut session,
        PbftManagerBlockValidationFactStatus::Missing,
    );
    assert_eq!(
        plan.action,
        PbftManagerBlockValidationAction::WaitForFinalization
    );

    let plan = report_pbft_manager_block_validation_session_check(
        &mut session,
        PbftManagerBlockValidationFactStatus::NotChecked,
    );
    assert_eq!(plan.action, PbftManagerBlockValidationAction::RunCheck);
    assert_eq!(
        plan.next_check,
        PbftManagerBlockValidationNextCheck::ValidateFinalChainHash
    );
}

#[test]
fn block_validation_planner_handles_final_chain_wait_and_rejections() {
    let mut fact = block_validation_fact();
    fact.pbft_chain_status = PbftManagerBlockValidationFactStatus::Valid;
    fact.final_chain_hash_status = PbftManagerBlockValidationFactStatus::Missing;
    let plan = plan_pbft_manager_block_validation(fact.clone());
    assert_eq!(
        plan.action,
        PbftManagerBlockValidationAction::WaitForFinalization
    );
    assert_eq!(
        plan.status,
        PbftManagerBlockValidationStatus::FinalChainHashMissing
    );

    fact.final_chain_hash_status = PbftManagerBlockValidationFactStatus::Invalid;
    let plan = plan_pbft_manager_block_validation(fact);
    assert_eq!(plan.action, PbftManagerBlockValidationAction::Reject);
    assert_eq!(
        plan.status,
        PbftManagerBlockValidationStatus::FinalChainHashInvalid
    );
}

#[test]
fn block_validation_planner_accepts_null_or_nonrequired_anchor_without_dag_checks() {
    let mut fact = block_validation_fact();
    fact.pbft_chain_status = PbftManagerBlockValidationFactStatus::Valid;
    fact.final_chain_hash_status = PbftManagerBlockValidationFactStatus::Valid;
    fact.reward_votes_status = PbftManagerBlockValidationFactStatus::Valid;
    fact.pivot_is_null = true;
    let plan = plan_pbft_manager_block_validation(fact.clone());
    assert_eq!(plan.action, PbftManagerBlockValidationAction::Accept);

    fact.pivot_is_null = false;
    fact.dag_order_required = false;
    let plan = plan_pbft_manager_block_validation(fact);
    assert_eq!(plan.action, PbftManagerBlockValidationAction::Accept);
}

#[test]
fn block_validation_planner_can_skip_dag_order_for_sync_context() {
    let mut fact = block_validation_fact();
    fact.pbft_chain_status = PbftManagerBlockValidationFactStatus::Valid;
    fact.final_chain_hash_status = PbftManagerBlockValidationFactStatus::Valid;
    fact.reward_votes_status = PbftManagerBlockValidationFactStatus::Valid;
    fact.dag_order_required = false;

    let plan = plan_pbft_manager_block_validation(fact);

    assert_eq!(plan.action, PbftManagerBlockValidationAction::Accept);
    assert_eq!(plan.status, PbftManagerBlockValidationStatus::Accepted);
}

#[test]
fn block_validation_planner_requires_pillar_block_only_when_configured() {
    let mut fact = block_validation_fact();
    fact.pbft_chain_status = PbftManagerBlockValidationFactStatus::Valid;
    fact.final_chain_hash_status = PbftManagerBlockValidationFactStatus::Valid;
    fact.reward_votes_status = PbftManagerBlockValidationFactStatus::Valid;
    fact.pillar_block_required = true;
    fact.extra_data_pillar_hash_present = true;
    fact.pillar_block_status = PbftManagerBlockValidationFactStatus::NotChecked;

    let plan = plan_pbft_manager_block_validation(fact.clone());
    assert_eq!(
        plan.next_check,
        PbftManagerBlockValidationNextCheck::ValidatePillarBlock
    );

    fact.pillar_block_status = PbftManagerBlockValidationFactStatus::Invalid;
    let plan = plan_pbft_manager_block_validation(fact);
    assert_eq!(plan.action, PbftManagerBlockValidationAction::Reject);
    assert_eq!(
        plan.status,
        PbftManagerBlockValidationStatus::PillarBlockInvalid
    );
}

#[test]
fn block_validation_planner_rejects_extra_data_presence_mismatches() {
    for (required, present) in [(true, false), (false, true)] {
        let mut fact = block_validation_fact();
        fact.pbft_chain_status = PbftManagerBlockValidationFactStatus::Valid;
        fact.final_chain_hash_status = PbftManagerBlockValidationFactStatus::Valid;
        fact.reward_votes_status = PbftManagerBlockValidationFactStatus::Valid;
        fact.extra_data_required = required;
        fact.extra_data_present = present;

        let plan = plan_pbft_manager_block_validation(fact);

        assert_eq!(plan.action, PbftManagerBlockValidationAction::Reject);
        assert_eq!(
            plan.status,
            PbftManagerBlockValidationStatus::ExtraDataInvalid
        );
        assert_eq!(
            plan.error_code,
            "PBFT_MANAGER_BLOCK_VALIDATION_EXTRA_DATA_PRESENCE_INVALID"
        );
    }
}

#[test]
fn block_validation_planner_rejects_pillar_hash_presence_mismatches() {
    for (pillar_required, pillar_hash_present) in [(true, false), (false, true)] {
        let mut fact = block_validation_fact();
        fact.pbft_chain_status = PbftManagerBlockValidationFactStatus::Valid;
        fact.final_chain_hash_status = PbftManagerBlockValidationFactStatus::Valid;
        fact.reward_votes_status = PbftManagerBlockValidationFactStatus::Valid;
        fact.pillar_block_required = pillar_required;
        fact.extra_data_pillar_hash_present = pillar_hash_present;

        let plan = plan_pbft_manager_block_validation(fact);

        assert_eq!(plan.action, PbftManagerBlockValidationAction::Reject);
        assert_eq!(
            plan.status,
            PbftManagerBlockValidationStatus::ExtraDataInvalid
        );
        assert_eq!(
            plan.error_code,
            "PBFT_MANAGER_BLOCK_VALIDATION_EXTRA_DATA_PILLAR_HASH_INVALID"
        );
    }
}

#[test]
fn block_validation_retains_retired_extra_data_check_code() {
    assert_eq!(
        PbftManagerBlockValidationNextCheck::ValidateExtraData.as_u8(),
        3
    );
    assert_eq!(
        PbftManagerBlockValidationNextCheck::ValidatePillarBlock.as_u8(),
        4
    );
}

#[test]
fn block_validation_session_rejects_retired_extra_data_check_reports() {
    let mut session = create_pbft_manager_block_validation_session(block_validation_fact());
    session.pending_check = Some(PbftManagerBlockValidationNextCheck::ValidateExtraData);

    let plan = report_pbft_manager_block_validation_session_check(
        &mut session,
        PbftManagerBlockValidationFactStatus::Valid,
    );

    assert_eq!(plan.action, PbftManagerBlockValidationAction::ContractError);
    assert_eq!(
        plan.status,
        PbftManagerBlockValidationStatus::InvalidBridgeFacts
    );
    assert_eq!(
        plan.error_code,
        "PBFT_MANAGER_BLOCK_VALIDATION_SESSION_RETIRED_EXTRA_DATA_CHECK"
    );
}

#[test]
fn block_validation_session_rejects_retired_dag_weight_check_reports() {
    let mut session = create_pbft_manager_block_validation_session(block_validation_fact());
    session.pending_check = Some(PbftManagerBlockValidationNextCheck::CheckDagWeight);

    let plan = report_pbft_manager_block_validation_session_check(
        &mut session,
        PbftManagerBlockValidationFactStatus::Valid,
    );

    assert_eq!(plan.action, PbftManagerBlockValidationAction::ContractError);
    assert_eq!(
        plan.status,
        PbftManagerBlockValidationStatus::InvalidBridgeFacts
    );
    assert_eq!(
        plan.error_code,
        "PBFT_MANAGER_BLOCK_VALIDATION_SESSION_RETIRED_DAG_WEIGHT_CHECK"
    );
}

#[test]
fn block_validation_planner_rejects_dag_weight_invalid_after_order_check() {
    let mut fact = block_validation_fact();
    fact.pbft_chain_status = PbftManagerBlockValidationFactStatus::Valid;
    fact.final_chain_hash_status = PbftManagerBlockValidationFactStatus::Valid;
    fact.reward_votes_status = PbftManagerBlockValidationFactStatus::Valid;
    fact.dag_order_status = PbftManagerBlockValidationFactStatus::Valid;
    fact.dag_weight_status = PbftManagerBlockValidationFactStatus::Invalid;

    let plan = plan_pbft_manager_block_validation(fact);

    assert_eq!(plan.action, PbftManagerBlockValidationAction::Reject);
    assert_eq!(
        plan.status,
        PbftManagerBlockValidationStatus::DagWeightInvalid
    );
    assert_eq!(
        plan.error_code,
        "PBFT_MANAGER_BLOCK_VALIDATION_DAG_WEIGHT_INVALID"
    );
}

fn block_validation_fact() -> PbftManagerBlockValidationFact {
    PbftManagerBlockValidationFact {
        block_hash: H256::from([1; 32]),
        period: 7,
        pivot_hash: H256::from([2; 32]),
        pivot_is_null: false,
        dag_order_required: true,
        extra_data_required: true,
        extra_data_present: true,
        extra_data_pillar_hash_present: false,
        pillar_block_required: false,
        pbft_chain_status: PbftManagerBlockValidationFactStatus::NotChecked,
        final_chain_hash_status: PbftManagerBlockValidationFactStatus::NotChecked,
        reward_votes_status: PbftManagerBlockValidationFactStatus::NotChecked,
        pillar_block_status: PbftManagerBlockValidationFactStatus::NotRequired,
        dag_order_status: PbftManagerBlockValidationFactStatus::NotChecked,
        dag_weight_status: PbftManagerBlockValidationFactStatus::Valid,
    }
}
