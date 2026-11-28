//! Checks finalization recovery and replay decisions.

use super::*;

#[test]
fn resume_classifier_distinguishes_complete_replay_and_corrupt_storage() {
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
    let plan = plan_pbft_finalization_resume(complete);
    assert_eq!(plan.status, PbftFinalizationResumeStatus::Complete);
    assert!(plan.complete);
    assert!(plan.replay_actions.is_empty());

    let mut needs_executed_status = complete;
    needs_executed_status.executed_status_persisted = false;
    let plan = plan_pbft_finalization_resume(needs_executed_status);
    assert_eq!(
        plan.status,
        PbftFinalizationResumeStatus::NeedsExecutedStatusPersistence
    );
    assert_eq!(
        plan.replay_actions,
        vec![
            PbftFinalizationRuntimeAction::PersistExecutedStatus,
            PbftFinalizationRuntimeAction::SetExecutedFlag,
        ]
    );

    let mut needs_final_chain = complete;
    needs_final_chain.final_chain_last_block = 9;
    needs_final_chain.executed_status_persisted = false;
    let plan = plan_pbft_finalization_resume(needs_final_chain);
    assert_eq!(
        plan.status,
        PbftFinalizationResumeStatus::NeedsFinalChainReplay
    );
    assert_eq!(
        plan.replay_actions,
        vec![
            PbftFinalizationRuntimeAction::FinalizeFinalChain,
            PbftFinalizationRuntimeAction::PersistExecutedStatus,
            PbftFinalizationRuntimeAction::SetExecutedFlag,
            PbftFinalizationRuntimeAction::AdvancePeriod,
        ]
    );

    let mut needs_final_chain_and_pillar = needs_final_chain;
    needs_final_chain_and_pillar.pillar_post_processing_required = true;
    let plan = plan_pbft_finalization_resume(needs_final_chain_and_pillar);
    assert_eq!(
        plan.replay_actions,
        vec![
            PbftFinalizationRuntimeAction::FinalizeFinalChain,
            PbftFinalizationRuntimeAction::PersistExecutedStatus,
            PbftFinalizationRuntimeAction::SetExecutedFlag,
            PbftFinalizationRuntimeAction::AdvancePeriod,
            PbftFinalizationRuntimeAction::ProcessPillarBlock,
        ]
    );

    let mut pillar_no_proof = complete;
    pillar_no_proof.pillar_post_processing_required = true;
    let plan = plan_pbft_finalization_resume(pillar_no_proof);
    assert_eq!(
        plan.status,
        PbftFinalizationResumeStatus::NeedsPillarPostProcessingReplay
    );
    assert!(plan.replay_actions.is_empty());

    let mut missing = complete;
    missing.period_data_matches = false;
    missing.missing_primary_facts = true;
    let plan = plan_pbft_finalization_resume(missing);
    assert_eq!(
        plan.status,
        PbftFinalizationResumeStatus::MissingPrimaryFacts
    );
    assert!(plan.replay_actions.is_empty());

    let mut conflicting = complete;
    conflicting.conflicting_primary_facts = true;
    let plan = plan_pbft_finalization_resume(conflicting);
    assert_eq!(
        plan.status,
        PbftFinalizationResumeStatus::ConflictingPrimaryFacts
    );
    assert!(plan.replay_actions.is_empty());
}

#[test]
fn resume_classifier_requires_dynamic_lambda_before_final_chain_replay() {
    let plan = plan_pbft_finalization_resume(PbftFinalizationResumeFact {
        block_in_chain: true,
        block_period: 10,
        final_chain_last_block: 9,
        pbft_period_mapping_matches: true,
        period_data_matches: true,
        dag_positions_match: true,
        transaction_positions_match: true,
        missing_primary_facts: false,
        conflicting_primary_facts: false,
        dynamic_lambda_required: true,
        dynamic_lambda_persisted: false,
        executed_status_persisted: false,
        pillar_post_processing_required: false,
    });

    assert_eq!(
        plan.status,
        PbftFinalizationResumeStatus::NeedsDynamicLambdaPersistence
    );
    assert_eq!(
        plan.replay_actions,
        vec![
            PbftFinalizationRuntimeAction::ApplyDynamicLambda,
            PbftFinalizationRuntimeAction::FinalizeFinalChain,
            PbftFinalizationRuntimeAction::PersistExecutedStatus,
            PbftFinalizationRuntimeAction::SetExecutedFlag,
            PbftFinalizationRuntimeAction::AdvancePeriod,
        ]
    );

    let plan = plan_pbft_finalization_resume(PbftFinalizationResumeFact {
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
        dynamic_lambda_persisted: false,
        executed_status_persisted: false,
        pillar_post_processing_required: false,
    });

    assert_eq!(
        plan.status,
        PbftFinalizationResumeStatus::NeedsDynamicLambdaPersistence
    );
    assert_eq!(
        plan.replay_actions,
        vec![
            PbftFinalizationRuntimeAction::ApplyDynamicLambda,
            PbftFinalizationRuntimeAction::PersistExecutedStatus,
            PbftFinalizationRuntimeAction::SetExecutedFlag,
        ]
    );
}

#[test]
fn resume_inspector_classifies_storage_backed_duplicate_restart_windows() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_finalize_resume");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let mut write_set = storage_write_intent();
        write_set.apply_dynamic_lambda_update = true;
        write_set.persist_period_lambda = true;
        write_set.persist_executed_pbft_status = true;
        write_set.executed_pbft_status = true;

        let missing = inspect_pbft_finalization_resume(&storage, &write_set, 9)
            .expect("resume inspection should read storage state");
        assert_eq!(missing.status, PbftFinalizationResumeStatus::NotPersisted);
        assert!(!missing.duplicate_classified);
        assert!(missing.replay_actions.is_empty());

        let mut primary_batch = storage.create_write_batch();
        let primary =
            append_pbft_finalized_period_storage_writes(&storage, &mut primary_batch, &write_set)
                .expect("primary stage should apply");
        assert_eq!(primary.status, PbftFinalizedPeriodApplyStatus::Applied);
        storage
            .commit_write_batch_with_sync(primary_batch, false)
            .expect("primary writes should commit");

        let needs_dynamic =
            inspect_pbft_finalization_resume(&storage, &write_set, 9).expect("resume inspection");
        assert_eq!(
            needs_dynamic.status,
            PbftFinalizationResumeStatus::NeedsDynamicLambdaPersistence
        );
        assert_eq!(
            needs_dynamic.replay_actions,
            vec![
                PbftFinalizationRuntimeAction::ApplyDynamicLambda,
                PbftFinalizationRuntimeAction::FinalizeFinalChain,
                PbftFinalizationRuntimeAction::PersistExecutedStatus,
                PbftFinalizationRuntimeAction::SetExecutedFlag,
                PbftFinalizationRuntimeAction::AdvancePeriod,
            ]
        );

        let mut dynamic_batch = storage.create_write_batch();
        let dynamic = append_pbft_finalization_dynamic_lambda_storage_writes(
            &storage,
            &mut dynamic_batch,
            &write_set,
            7,
            1450,
        )
        .expect("dynamic-lambda stage should apply");
        assert_eq!(dynamic.status, PbftFinalizedPeriodApplyStatus::Applied);
        storage
            .commit_write_batch_with_sync(dynamic_batch, false)
            .expect("dynamic-lambda writes should commit");

        let needs_final_chain =
            inspect_pbft_finalization_resume(&storage, &write_set, 9).expect("resume inspection");
        assert_eq!(
            needs_final_chain.status,
            PbftFinalizationResumeStatus::NeedsFinalChainReplay
        );
        assert_eq!(
            needs_final_chain.replay_actions,
            vec![
                PbftFinalizationRuntimeAction::FinalizeFinalChain,
                PbftFinalizationRuntimeAction::PersistExecutedStatus,
                PbftFinalizationRuntimeAction::SetExecutedFlag,
                PbftFinalizationRuntimeAction::AdvancePeriod,
            ]
        );

        let mut executed_batch = storage.create_write_batch();
        let executed = append_pbft_finalization_executed_status_storage_write(
            &storage,
            &mut executed_batch,
            &write_set,
        )
        .expect("executed status stage should apply");
        assert_eq!(executed.status, PbftFinalizedPeriodApplyStatus::Applied);
        storage
            .commit_write_batch_with_sync(executed_batch, false)
            .expect("executed status writes should commit");

        let complete =
            inspect_pbft_finalization_resume(&storage, &write_set, 10).expect("resume inspection");
        assert_eq!(complete.status, PbftFinalizationResumeStatus::Complete);
        assert!(complete.duplicate_classified);
        assert!(complete.complete);
        assert!(complete.replay_actions.is_empty());
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn empty_transaction_location_conflicts_while_dag_locations_are_missing() {
    let path = tempfile::tempdir().unwrap();
    let storage = Storage::new(Config::new(path.path().to_path_buf())).unwrap();
    let write_set = storage_write_intent();
    let mut seed = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut seed,
            Column::TrxPeriod,
            write_set.transaction_location_writes[0].hash.as_bytes(),
            &[],
        )
        .unwrap();
    storage.commit_write_batch_with_sync(seed, false).unwrap();

    let facts = inspect_pbft_finalization_resume_fact(&storage, &write_set, 0).unwrap();
    assert!(facts.missing_primary_facts);
    assert!(facts.conflicting_primary_facts);
    assert!(!facts.dag_positions_match);
    assert!(!facts.transaction_positions_match);

    let mut batch = storage.create_write_batch();
    let result =
        append_pbft_finalized_period_storage_writes(&storage, &mut batch, &write_set).unwrap();
    assert_eq!(
        result.status,
        PbftFinalizedPeriodApplyStatus::ConflictingExistingWrite
    );
    assert_eq!(
        result.error_code,
        "PBFT_FINALIZE_CONFLICTING_TRANSACTION_LOCATION"
    );
    assert!(batch.is_empty());
}

#[test]
fn resume_runtime_session_uses_only_replay_actions() {
    let resume = PbftFinalizationResumePlan {
        status: PbftFinalizationResumeStatus::NeedsFinalChainReplay,
        duplicate_classified: true,
        complete: false,
        replay_actions: vec![
            PbftFinalizationRuntimeAction::FinalizeFinalChain,
            PbftFinalizationRuntimeAction::PersistExecutedStatus,
            PbftFinalizationRuntimeAction::SetExecutedFlag,
            PbftFinalizationRuntimeAction::AdvancePeriod,
        ],
        error_code: "PBFT_FINALIZE_RESUME_NEEDS_FINAL_CHAIN_REPLAY".to_string(),
    };
    let mut state = start_pbft_finalization_resume_runtime(&resume);

    let mut seen = Vec::new();
    loop {
        let step = next_pbft_finalization_runtime_action(&state);
        if step.complete {
            assert_eq!(step.runtime_status, PbftFinalizationRuntimeStatus::Complete);
            break;
        }
        let action = step.action.expect("active step should carry action");
        seen.push(action);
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

    assert_eq!(seen, resume.replay_actions);
}

#[test]
fn resume_runtime_rejects_unsafe_or_complete_plans_without_actions() {
    let complete = PbftFinalizationResumePlan {
        status: PbftFinalizationResumeStatus::Complete,
        duplicate_classified: true,
        complete: true,
        replay_actions: Vec::new(),
        error_code: String::new(),
    };
    let state = start_pbft_finalization_resume_runtime(&complete);
    assert_eq!(
        state.runtime_status,
        PbftFinalizationRuntimeStatus::Complete
    );

    let unsafe_plan = PbftFinalizationResumePlan {
        status: PbftFinalizationResumeStatus::MissingPrimaryFacts,
        duplicate_classified: true,
        complete: false,
        replay_actions: Vec::new(),
        error_code: "PBFT_FINALIZE_RESUME_MISSING_PRIMARY_FACTS".to_string(),
    };
    let state = start_pbft_finalization_resume_runtime(&unsafe_plan);
    assert_eq!(
        state.runtime_status,
        PbftFinalizationRuntimeStatus::RejectedPlan
    );
    assert_eq!(
        state.error_code,
        "PBFT_FINALIZE_RESUME_MISSING_PRIMARY_FACTS"
    );

    let dynamic_gap = PbftFinalizationResumePlan {
        status: PbftFinalizationResumeStatus::NeedsDynamicLambdaPersistence,
        duplicate_classified: true,
        complete: false,
        replay_actions: vec![PbftFinalizationRuntimeAction::ApplyDynamicLambda],
        error_code: "PBFT_FINALIZE_RESUME_NEEDS_DYNAMIC_LAMBDA".to_string(),
    };
    let mut state = start_pbft_finalization_resume_runtime(&dynamic_gap);
    assert_eq!(state.runtime_status, PbftFinalizationRuntimeStatus::Active);
    assert_eq!(
        next_pbft_finalization_runtime_action(&state).action,
        Some(PbftFinalizationRuntimeAction::ApplyDynamicLambda)
    );
    state = report_pbft_finalization_runtime_action(
        state,
        PbftFinalizationRuntimeActionResult {
            action: PbftFinalizationRuntimeAction::ApplyDynamicLambda,
            success: true,
            status: PbftFinalizedPeriodApplyStatus::Applied.as_u8(),
            error_code: String::new(),
        },
    );
    assert_eq!(
        next_pbft_finalization_runtime_action(&state).runtime_status,
        PbftFinalizationRuntimeStatus::Complete
    );
}
