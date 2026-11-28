//! Checks the prioritized action order and finalization reports.

use super::*;

#[test]
fn finalization_runtime_orders_accepted_side_effects() {
    let mut fact = accepted_fact();
    fact.process_pillar_block_after_advance = true;
    let plan = plan_pbft_finalization_intent(fact);

    let runtime = plan_pbft_finalization_runtime(&plan);

    assert!(runtime.finalize_block);
    assert_eq!(runtime.status, PbftFinalizationStatus::Accepted);
    assert_eq!(
        runtime.actions,
        vec![
            PbftFinalizationRuntimeAction::ApplyPrimaryStorage,
            PbftFinalizationRuntimeAction::CommitSortitionRuntime,
            PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime,
            PbftFinalizationRuntimeAction::SetDagBlockOrder,
            PbftFinalizationRuntimeAction::UpdateFinalizedTransactions,
            PbftFinalizationRuntimeAction::UpdatePbftChain,
            PbftFinalizationRuntimeAction::ClearAnchorDagCache,
            PbftFinalizationRuntimeAction::ApplyDynamicLambda,
            PbftFinalizationRuntimeAction::FinalizeFinalChain,
            PbftFinalizationRuntimeAction::PersistExecutedStatus,
            PbftFinalizationRuntimeAction::SetExecutedFlag,
            PbftFinalizationRuntimeAction::AdvancePeriod,
            PbftFinalizationRuntimeAction::ProcessPillarBlock,
        ]
    );
}

#[test]
fn finalization_runtime_omits_optional_actions_without_reordering_required_actions() {
    let mut plan = plan_pbft_finalization_intent(accepted_fact());
    plan.cleanup.update_sortition_params = false;
    plan.cleanup.reset_reward_votes = false;
    plan.storage_write_intent.apply_dynamic_lambda_update = false;
    plan.storage_write_intent.persist_executed_pbft_status = false;
    plan.executed_pbft_block = false;
    plan.cleanup.process_pillar_block = false;

    let runtime = plan_pbft_finalization_runtime(&plan);

    assert_eq!(
        runtime.actions,
        vec![
            PbftFinalizationRuntimeAction::ApplyPrimaryStorage,
            PbftFinalizationRuntimeAction::SetDagBlockOrder,
            PbftFinalizationRuntimeAction::UpdateFinalizedTransactions,
            PbftFinalizationRuntimeAction::UpdatePbftChain,
            PbftFinalizationRuntimeAction::ClearAnchorDagCache,
            PbftFinalizationRuntimeAction::FinalizeFinalChain,
            PbftFinalizationRuntimeAction::AdvancePeriod,
        ]
    );
}

#[test]
fn finalization_transcripts_never_schedule_locked_prefix_after_final_chain() {
    let locked_prefix = [
        PbftFinalizationRuntimeAction::ApplyPrimaryStorage,
        PbftFinalizationRuntimeAction::CommitSortitionRuntime,
        PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime,
        PbftFinalizationRuntimeAction::SetDagBlockOrder,
        PbftFinalizationRuntimeAction::UpdateFinalizedTransactions,
        PbftFinalizationRuntimeAction::UpdatePbftChain,
        PbftFinalizationRuntimeAction::ClearAnchorDagCache,
    ];

    for process_pillar in [false, true] {
        let mut fact = accepted_fact();
        fact.process_pillar_block_after_advance = process_pillar;
        let runtime = plan_pbft_finalization_runtime(&plan_pbft_finalization_intent(fact));
        let final_chain = runtime
            .actions
            .iter()
            .position(|action| *action == PbftFinalizationRuntimeAction::FinalizeFinalChain)
            .expect("fresh transcript should finalize FinalChain");
        assert!(
            runtime.actions[final_chain + 1..]
                .iter()
                .all(|action| !locked_prefix.contains(action))
        );
    }

    let complete = PbftFinalizationResumeFact {
        block_in_chain: true,
        block_period: 10,
        final_chain_last_block: 10,
        pbft_period_mapping_matches: true,
        period_data_matches: true,
        dag_positions_match: true,
        transaction_positions_match: true,
        missing_primary_facts: false,
        conflicting_primary_facts: false,
        dynamic_lambda_required: true,
        dynamic_lambda_persisted: true,
        executed_status_persisted: true,
        pillar_post_processing_required: false,
    };
    let mut resume_facts = vec![complete];
    let mut needs_dynamic = complete;
    needs_dynamic.dynamic_lambda_persisted = false;
    needs_dynamic.final_chain_last_block = 9;
    needs_dynamic.executed_status_persisted = false;
    resume_facts.push(needs_dynamic);
    let mut needs_final_chain = complete;
    needs_final_chain.final_chain_last_block = 9;
    needs_final_chain.executed_status_persisted = false;
    resume_facts.push(needs_final_chain);
    let mut needs_executed = complete;
    needs_executed.executed_status_persisted = false;
    resume_facts.push(needs_executed);

    for fact in resume_facts {
        let resume = plan_pbft_finalization_resume(fact);
        assert!(
            resume
                .replay_actions
                .iter()
                .all(|action| !locked_prefix.contains(action))
        );
    }
}

#[test]
fn finalization_runtime_session_advances_only_after_matching_reports() {
    let plan = plan_pbft_finalization_intent(accepted_fact());
    let runtime = plan_pbft_finalization_runtime(&plan);
    let mut state = start_pbft_finalization_runtime(&runtime);

    let step = next_pbft_finalization_runtime_action(&state);
    assert_eq!(step.runtime_status, PbftFinalizationRuntimeStatus::Active);
    assert!(step.has_action);
    assert_eq!(
        step.action,
        Some(PbftFinalizationRuntimeAction::ApplyPrimaryStorage)
    );
    assert_eq!(step.action_index, 0);

    state = report_pbft_finalization_runtime_action(
        state,
        PbftFinalizationRuntimeActionResult {
            action: PbftFinalizationRuntimeAction::ApplyPrimaryStorage,
            success: true,
            status: PbftFinalizedPeriodApplyStatus::Applied.as_u8(),
            error_code: String::new(),
        },
    );

    let step = next_pbft_finalization_runtime_action(&state);
    assert_eq!(step.runtime_status, PbftFinalizationRuntimeStatus::Active);
    assert_eq!(
        step.action,
        Some(PbftFinalizationRuntimeAction::CommitSortitionRuntime)
    );
    assert_eq!(step.action_index, 1);
}

#[test]
fn finalization_runtime_session_rejects_mismatched_and_failed_reports() {
    let plan = plan_pbft_finalization_intent(accepted_fact());
    let runtime = plan_pbft_finalization_runtime(&plan);
    let state = start_pbft_finalization_runtime(&runtime);

    let mismatch = report_pbft_finalization_runtime_action(
        state.clone(),
        PbftFinalizationRuntimeActionResult {
            action: PbftFinalizationRuntimeAction::FinalizeFinalChain,
            success: true,
            status: 0,
            error_code: String::new(),
        },
    );
    assert_eq!(
        mismatch.runtime_status,
        PbftFinalizationRuntimeStatus::ActionMismatch
    );
    assert_eq!(mismatch.error_code, "PBFT_FINALIZE_RUNTIME_ACTION_MISMATCH");

    let failed = report_pbft_finalization_runtime_action(
        state,
        PbftFinalizationRuntimeActionResult {
            action: PbftFinalizationRuntimeAction::ApplyPrimaryStorage,
            success: false,
            status: 77,
            error_code: "PRIMARY_FAILED".to_string(),
        },
    );
    assert_eq!(
        failed.runtime_status,
        PbftFinalizationRuntimeStatus::ActionFailed
    );
    assert_eq!(failed.next_action_index, 0);
    assert_eq!(failed.error_code, "PRIMARY_FAILED");
}

#[test]
fn finalization_runtime_rejects_invalid_success_statuses() {
    let plan = plan_pbft_finalization_intent(accepted_fact());
    let runtime = plan_pbft_finalization_runtime(&plan);
    let state = start_pbft_finalization_runtime(&runtime);

    let storage_rejected = report_pbft_finalization_runtime_action(
        state.clone(),
        PbftFinalizationRuntimeActionResult {
            action: PbftFinalizationRuntimeAction::ApplyPrimaryStorage,
            success: true,
            status: PbftFinalizedPeriodApplyStatus::RejectedWriteSet.as_u8(),
            error_code: String::new(),
        },
    );
    assert_eq!(
        storage_rejected.runtime_status,
        PbftFinalizationRuntimeStatus::ActionFailed
    );
    assert_eq!(
        storage_rejected.error_code,
        "PBFT_FINALIZE_RUNTIME_ACTION_STATUS_2"
    );
    assert_eq!(storage_rejected.next_action_index, 0);

    let non_storage_rejected = report_pbft_finalization_runtime_action(
        state,
        PbftFinalizationRuntimeActionResult {
            action: PbftFinalizationRuntimeAction::ApplyPrimaryStorage,
            success: true,
            status: PbftFinalizedPeriodApplyStatus::Applied.as_u8(),
            error_code: String::new(),
        },
    );
    let non_storage_rejected = report_pbft_finalization_runtime_action(
        non_storage_rejected,
        PbftFinalizationRuntimeActionResult {
            action: PbftFinalizationRuntimeAction::CommitSortitionRuntime,
            success: true,
            status: 13,
            error_code: String::new(),
        },
    );
    assert_eq!(
        non_storage_rejected.runtime_status,
        PbftFinalizationRuntimeStatus::ActionFailed
    );
    assert_eq!(
        non_storage_rejected.error_code,
        "PBFT_FINALIZE_RUNTIME_ACTION_STATUS_13"
    );
    assert_eq!(non_storage_rejected.next_action_index, 1);
}

#[test]
fn finalization_runtime_session_completes_after_last_action() {
    let plan = plan_pbft_finalization_intent(accepted_fact());
    let runtime = plan_pbft_finalization_runtime(&plan);
    let mut state = start_pbft_finalization_runtime(&runtime);

    for action in runtime.actions {
        state = report_pbft_finalization_runtime_action(
            state,
            PbftFinalizationRuntimeActionResult {
                action,
                success: true,
                status: if matches!(
                    action,
                    PbftFinalizationRuntimeAction::ApplyPrimaryStorage
                        | PbftFinalizationRuntimeAction::ApplyDynamicLambda
                        | PbftFinalizationRuntimeAction::PersistExecutedStatus
                ) {
                    PbftFinalizedPeriodApplyStatus::Applied.as_u8()
                } else {
                    0
                },
                error_code: String::new(),
            },
        );
    }

    assert_eq!(
        state.runtime_status,
        PbftFinalizationRuntimeStatus::Complete
    );
    let step = next_pbft_finalization_runtime_action(&state);
    assert_eq!(step.runtime_status, PbftFinalizationRuntimeStatus::Complete);
    assert!(step.complete);
    assert!(!step.has_action);
}

#[test]
fn finalization_runtime_omits_sortition_and_lambda_for_null_anchor_without_cacti() {
    let mut fact = accepted_fact();
    fact.pivot_dag_anchor_hash = H256::zero();
    fact.request_dynamic_lambda_update = false;
    let plan = plan_pbft_finalization_intent(fact);

    let runtime = plan_pbft_finalization_runtime(&plan);

    assert!(runtime.finalize_block);
    assert!(
        !runtime
            .actions
            .contains(&PbftFinalizationRuntimeAction::ApplyDynamicLambda)
    );
    assert!(
        runtime
            .actions
            .contains(&PbftFinalizationRuntimeAction::FinalizeFinalChain)
    );
}

#[test]
fn finalization_runtime_rejected_plan_has_no_actions() {
    let mut fact = accepted_fact();
    fact.block_in_chain = true;
    let plan = plan_pbft_finalization_intent(fact);

    let runtime = plan_pbft_finalization_runtime(&plan);

    assert!(!runtime.finalize_block);
    assert_eq!(runtime.status, PbftFinalizationStatus::BlockAlreadyInChain);
    assert!(runtime.actions.is_empty());
}
