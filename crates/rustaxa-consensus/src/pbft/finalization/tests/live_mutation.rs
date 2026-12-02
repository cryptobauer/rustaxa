//! Checks live mutation evidence and rejects invalid proofs.

use super::*;

#[test]
fn live_mutation_report_accepts_rust_backed_dag_transaction_and_chain_proofs() {
    let plan = plan_pbft_finalization_intent(accepted_fact());

    let dag = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            dag_finalized_count: 2,
            ..live_report(PbftFinalizationRuntimeAction::SetDagBlockOrder)
        },
    );
    assert!(dag.accepted);
    assert_eq!(dag.status, PbftFinalizationLiveMutationStatus::Accepted);

    let reward_votes = validate_pbft_finalization_live_mutation_report(
        &plan,
        live_report(PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime),
    );
    assert!(reward_votes.accepted);

    let sortition = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            sortition_changed: true,
            sortition_change_period: 10,
            sortition_change_interval_efficiency: 2_500,
            sortition_change_threshold_upper: 1_300,
            sortition_current_threshold_upper: 1_300,
            sortition_params_changes_count: 2,
            ..live_report(PbftFinalizationRuntimeAction::CommitSortitionRuntime)
        },
    );
    assert!(sortition.accepted);

    let transactions = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            finalized_transaction_count: 2,
            ..live_report(PbftFinalizationRuntimeAction::UpdateFinalizedTransactions)
        },
    );
    assert!(transactions.accepted);

    let anchor_cache = validate_pbft_finalization_live_mutation_report(
        &plan,
        live_report(PbftFinalizationRuntimeAction::ClearAnchorDagCache),
    );
    assert!(anchor_cache.accepted);

    let dynamic_lambda = validate_pbft_finalization_live_mutation_report(
        &plan,
        live_report(PbftFinalizationRuntimeAction::ApplyDynamicLambda),
    );
    assert!(dynamic_lambda.accepted);

    let final_chain = validate_pbft_finalization_live_mutation_report(
        &plan,
        live_report(PbftFinalizationRuntimeAction::FinalizeFinalChain),
    );
    assert!(final_chain.accepted);

    let chain = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            pbft_chain_size: 10,
            pbft_chain_head_hash: hash(99),
            pbft_chain_last_anchor_hash: hash(123),
            ..live_report(PbftFinalizationRuntimeAction::UpdatePbftChain)
        },
    );
    assert!(chain.accepted);

    let executed = validate_pbft_finalization_live_mutation_report(
        &plan,
        live_report(PbftFinalizationRuntimeAction::SetExecutedFlag),
    );
    assert!(executed.accepted);

    let advance = validate_pbft_finalization_live_mutation_report(
        &plan,
        live_report(PbftFinalizationRuntimeAction::AdvancePeriod),
    );
    assert!(advance.accepted);

    let mut pillar_fact = accepted_fact();
    pillar_fact.process_pillar_block_after_advance = true;
    let pillar_plan = plan_pbft_finalization_intent(pillar_fact);
    let pillar = validate_pbft_finalization_live_mutation_report(
        &pillar_plan,
        live_report(PbftFinalizationRuntimeAction::ProcessPillarBlock),
    );
    assert!(pillar.accepted);
}

#[test]
fn live_mutation_report_rejects_unplanned_and_mismatched_proofs() {
    let mut fact = accepted_fact();
    fact.ordered_dag_block_hashes = vec![hash(1), hash(1), hash(2)];
    let plan = plan_pbft_finalization_intent(fact);

    let dag = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            dag_finalized_count: 3,
            ..live_report(PbftFinalizationRuntimeAction::SetDagBlockOrder)
        },
    );
    assert!(!dag.accepted);
    assert_eq!(
        dag.status,
        PbftFinalizationLiveMutationStatus::DagFinalizedCountMismatch
    );

    let chain = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            pbft_chain_size: 9,
            pbft_chain_head_hash: hash(99),
            pbft_chain_last_anchor_hash: hash(123),
            ..live_report(PbftFinalizationRuntimeAction::UpdatePbftChain)
        },
    );
    assert_eq!(
        chain.status,
        PbftFinalizationLiveMutationStatus::PbftChainHeadMismatch
    );

    let reward_votes = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            reward_votes_reset_provenance_valid: false,
            ..live_report(PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime)
        },
    );
    assert_eq!(
        reward_votes.status,
        PbftFinalizationLiveMutationStatus::RewardVotesResetProvenanceMismatch
    );

    let sortition = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            sortition_changed: true,
            sortition_change_period: 11,
            sortition_change_threshold_upper: 1_300,
            sortition_current_threshold_upper: 1_300,
            ..live_report(PbftFinalizationRuntimeAction::CommitSortitionRuntime)
        },
    );
    assert_eq!(
        sortition.status,
        PbftFinalizationLiveMutationStatus::SortitionChangeMismatch
    );

    let anchor_cache = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            anchor_dag_cache_count: 1,
            ..live_report(PbftFinalizationRuntimeAction::ClearAnchorDagCache)
        },
    );
    assert_eq!(
        anchor_cache.status,
        PbftFinalizationLiveMutationStatus::AnchorDagCacheNotCleared
    );

    let dynamic_lambda_rounds = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            rounds_count_dynamic_lambda: 1,
            ..live_report(PbftFinalizationRuntimeAction::ApplyDynamicLambda)
        },
    );
    assert_eq!(
        dynamic_lambda_rounds.status,
        PbftFinalizationLiveMutationStatus::DynamicLambdaRoundsCountMismatch
    );

    let dynamic_lambda_value = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            dynamic_lambda: 1_491,
            ..live_report(PbftFinalizationRuntimeAction::ApplyDynamicLambda)
        },
    );
    assert_eq!(
        dynamic_lambda_value.status,
        PbftFinalizationLiveMutationStatus::DynamicLambdaValueMismatch
    );

    let final_chain_missing = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            final_chain_dispatched: false,
            ..live_report(PbftFinalizationRuntimeAction::FinalizeFinalChain)
        },
    );
    assert_eq!(
        final_chain_missing.status,
        PbftFinalizationLiveMutationStatus::FinalChainDispatchMissing
    );

    let final_chain_blocks_per_year = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            final_chain_blocks_per_year: 999,
            ..live_report(PbftFinalizationRuntimeAction::FinalizeFinalChain)
        },
    );
    assert_eq!(
        final_chain_blocks_per_year.status,
        PbftFinalizationLiveMutationStatus::FinalChainBlocksPerYearMismatch
    );

    let final_chain_last_block = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            final_chain_last_block: 9,
            ..live_report(PbftFinalizationRuntimeAction::FinalizeFinalChain)
        },
    );
    assert_eq!(
        final_chain_last_block.status,
        PbftFinalizationLiveMutationStatus::FinalChainLastBlockMismatch
    );

    let executed = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            executed_pbft_block: false,
            ..live_report(PbftFinalizationRuntimeAction::SetExecutedFlag)
        },
    );
    assert_eq!(
        executed.status,
        PbftFinalizationLiveMutationStatus::ExecutedFlagMismatch
    );

    let advance = validate_pbft_finalization_live_mutation_report(
        &plan,
        PbftFinalizationLiveMutationReport {
            manager_period: 10,
            ..live_report(PbftFinalizationRuntimeAction::AdvancePeriod)
        },
    );
    assert_eq!(
        advance.status,
        PbftFinalizationLiveMutationStatus::ManagerPeriodMismatch
    );

    let mut pillar_fact = accepted_fact();
    pillar_fact.process_pillar_block_after_advance = true;
    let pillar_plan = plan_pbft_finalization_intent(pillar_fact);
    let pillar = validate_pbft_finalization_live_mutation_report(
        &pillar_plan,
        PbftFinalizationLiveMutationReport {
            pillar_processed_period: 9,
            ..live_report(PbftFinalizationRuntimeAction::ProcessPillarBlock)
        },
    );
    assert_eq!(
        pillar.status,
        PbftFinalizationLiveMutationStatus::PillarProcessedPeriodMismatch
    );

    let pillar_request = validate_pbft_finalization_live_mutation_report(
        &pillar_plan,
        PbftFinalizationLiveMutationReport {
            pillar_request_period: 10,
            ..live_report(PbftFinalizationRuntimeAction::ProcessPillarBlock)
        },
    );
    assert_eq!(
        pillar_request.status,
        PbftFinalizationLiveMutationStatus::PillarRequestPeriodInvalid
    );
}
