//! Checks acceptance and rejection of finalization candidates.

use super::*;

#[test]
fn accepts_anchored_block_and_raises_expected_cleanup_intent() {
    let fact = accepted_fact();
    let plan = plan_pbft_finalization_intent(fact);

    assert!(plan.finalize_block);
    assert_eq!(plan.anchor, PbftFinalizationAnchor::Anchored);
    assert!(plan.executed_pbft_block);
    assert_eq!(plan.status, PbftFinalizationStatus::Accepted);
    assert!(plan.cleanup.persist_pbft_block_metadata);
    assert!(plan.storage_write_intent.persist_pbft_head);
    assert!(plan.storage_write_intent.persist_period_data);
    assert!(plan.storage_write_intent.reset_reward_votes);
    assert!(plan.cleanup.update_sortition_params);
    assert!(plan.storage_write_intent.update_sortition_params);
    assert!(plan.storage_write_intent.persist_period_lambda);
    assert!(plan.storage_write_intent.persist_executed_pbft_status);
    assert_eq!(plan.storage_write_intent.pbft_block_hash, hash(99));
    assert_eq!(plan.storage_write_intent.pbft_head_hash, hash(88));
    assert_eq!(plan.storage_write_intent.block_period, 10);
    assert!(!plan.storage_write_intent.null_anchor);
    assert_eq!(plan.storage_write_intent.reward_vote_period, 10);
    assert_eq!(plan.storage_write_intent.reward_vote_round, 2);
    assert_eq!(plan.storage_write_intent.reward_vote_step, 5);
    assert_eq!(plan.storage_write_intent.reward_vote_block_hash, hash(99));
    assert_eq!(plan.storage_write_intent.period_lambda, 1_500);
    assert_eq!(plan.storage_write_intent.blocks_per_year, 1_000);
    assert!(plan.storage_write_intent.executed_pbft_status);
    assert_eq!(
        plan.storage_write_intent.pbft_head_payload,
        br#"{"head":true}"#.to_vec()
    );
    assert_eq!(plan.storage_write_intent.period_data_rlp, vec![0xc0]);
    assert_eq!(
        plan.storage_write_intent.dag_block_period_writes,
        vec![
            PbftFinalizationPositionedHash {
                hash: hash(1),
                position: 0
            },
            PbftFinalizationPositionedHash {
                hash: hash(2),
                position: 1
            }
        ]
    );
    assert_eq!(
        plan.storage_write_intent.transaction_location_writes,
        vec![
            PbftFinalizationPositionedHash {
                hash: hash(3),
                position: 0
            },
            PbftFinalizationPositionedHash {
                hash: hash(4),
                position: 1
            }
        ]
    );
    assert!(plan.cleanup.finalize_final_chain);
    assert!(plan.cleanup.advance_period);
    assert!(plan.cleanup.set_dag_block_order);
    assert!(plan.cleanup.update_finalized_transactions_status);
    assert!(plan.storage_write_intent.apply_dynamic_lambda_update);
}

#[test]
fn null_anchor_is_skipped_from_sortition_update_cleanup() {
    let mut fact = accepted_fact();
    fact.pivot_dag_anchor_hash = H256::zero();
    fact.request_dynamic_lambda_update = false;
    let plan = plan_pbft_finalization_intent(fact);

    assert!(plan.finalize_block);
    assert_eq!(plan.anchor, PbftFinalizationAnchor::Null);
    assert!(!plan.cleanup.update_sortition_params);
    assert!(!plan.storage_write_intent.update_sortition_params);
    assert!(!plan.storage_write_intent.apply_dynamic_lambda_update);
    assert!(!plan.storage_write_intent.persist_period_lambda);
    assert!(plan.storage_write_intent.null_anchor);
    assert_eq!(plan.storage_write_intent.blocks_per_year, 500);
}

#[test]
fn rejects_duplicate_blocks() {
    let mut fact = accepted_fact();
    fact.block_in_chain = true;

    let plan = plan_pbft_finalization_intent(fact);

    assert!(!plan.finalize_block);
    assert_eq!(plan.status, PbftFinalizationStatus::BlockAlreadyInChain);
    assert!(!plan.executed_pbft_block);
    assert!(!plan.cleanup.advance_period);
    assert!(!plan.storage_write_intent.persist_pbft_head);
    assert!(!plan.storage_write_intent.persist_period_data);
    assert!(!plan.storage_write_intent.reset_reward_votes);
    assert!(!plan.storage_write_intent.persist_executed_pbft_status);
}

#[test]
fn rejects_missing_and_mismatched_cert_vote_facts() {
    let mut fact = accepted_fact();
    fact.cert_vote_count = 0;

    let plan = plan_pbft_finalization_intent(fact);

    assert!(!plan.finalize_block);
    assert_eq!(plan.status, PbftFinalizationStatus::EmptyCertVotes);
    assert!(!plan.storage_write_intent.persist_pbft_head);

    fact = accepted_fact();
    fact.sample_cert_vote_block_hash = hash(100);

    let plan = plan_pbft_finalization_intent(fact);

    assert!(!plan.finalize_block);
    assert_eq!(plan.status, PbftFinalizationStatus::CertVoteBlockMismatch);
    assert!(!plan.storage_write_intent.persist_period_data);
}

#[test]
fn skips_period_lambda_storage_when_existing_value_matches() {
    let mut fact = accepted_fact();
    fact.last_saved_period_lambda_found = true;
    fact.last_saved_period_lambda = fact.block_lambda;

    let plan = plan_pbft_finalization_intent(fact);

    assert!(plan.finalize_block);
    assert!(plan.storage_write_intent.apply_dynamic_lambda_update);
    assert!(!plan.storage_write_intent.persist_period_lambda);
}

#[test]
fn rejects_missing_storage_payload_facts_for_accepted_blocks() {
    let mut fact = accepted_fact();
    fact.period_data_rlp.clear();

    let plan = plan_pbft_finalization_intent(fact);

    assert!(!plan.finalize_block);
    assert_eq!(plan.status, PbftFinalizationStatus::StorageFactsIncomplete);
    assert!(plan.storage_write_intent.period_data_rlp.is_empty());
    assert!(plan.storage_write_intent.dag_block_period_writes.is_empty());

    let mut fact = accepted_fact();
    fact.pbft_head_payload.clear();

    let plan = plan_pbft_finalization_intent(fact);

    assert!(!plan.finalize_block);
    assert_eq!(plan.status, PbftFinalizationStatus::StorageFactsIncomplete);
    assert!(plan.storage_write_intent.pbft_head_payload.is_empty());
}

#[test]
fn rejects_pillar_blocks_without_finalized_pillar() {
    let mut fact = accepted_fact();
    fact.has_pillar_block = true;
    fact.pillar_block_finalized = false;

    let plan = plan_pbft_finalization_intent(fact);

    assert!(!plan.finalize_block);
    assert_eq!(plan.status, PbftFinalizationStatus::PillarDependencyMissing);
}

#[test]
fn rejects_stale_prev_hash_conflicts() {
    let mut fact = accepted_fact();
    fact.block_prev_hash = hash(41);
    fact.chain_last_period = 12;

    let plan = plan_pbft_finalization_intent(fact);

    assert!(!plan.finalize_block);
    assert_eq!(plan.status, PbftFinalizationStatus::StalePeriod);
}

#[test]
fn rejects_non_stale_prev_hash_mismatch_with_previous_hash_status() {
    let mut fact = accepted_fact();
    fact.block_prev_hash = hash(41);
    fact.chain_last_period = 9;

    let plan = plan_pbft_finalization_intent(fact);

    assert!(!plan.finalize_block);
    assert_eq!(plan.status, PbftFinalizationStatus::PreviousHashMismatch);
}
