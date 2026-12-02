//! Checks proposer readiness, backoff, stale proofs and packing.

use super::*;

#[test]
fn proposer_worker_command_owns_attempt_and_backoff_order() {
    let cases = [
        (
            DagProposerWorkerCommandInput {
                pbft_syncing: true,
                packet_queue_over_limit: true,
                has_attempt_result: false,
                attempt_returned_proposed: false,
            },
            (false, true, DAG_PROPOSER_REASON_WORKER_PBFT_SYNCING),
        ),
        (
            DagProposerWorkerCommandInput {
                pbft_syncing: false,
                packet_queue_over_limit: true,
                has_attempt_result: false,
                attempt_returned_proposed: false,
            },
            (
                false,
                true,
                DAG_PROPOSER_REASON_WORKER_PACKET_QUEUE_OVER_LIMIT,
            ),
        ),
        (
            DagProposerWorkerCommandInput {
                pbft_syncing: false,
                packet_queue_over_limit: false,
                has_attempt_result: true,
                attempt_returned_proposed: false,
            },
            (false, true, DAG_PROPOSER_REASON_WORKER_NO_BLOCK_PROPOSED),
        ),
        (
            DagProposerWorkerCommandInput {
                pbft_syncing: false,
                packet_queue_over_limit: false,
                has_attempt_result: true,
                attempt_returned_proposed: true,
            },
            (false, false, DAG_PROPOSER_REASON_OK),
        ),
        (
            DagProposerWorkerCommandInput {
                pbft_syncing: false,
                packet_queue_over_limit: false,
                has_attempt_result: false,
                attempt_returned_proposed: false,
            },
            (true, false, DAG_PROPOSER_REASON_OK),
        ),
    ];

    for (input, expected) in cases {
        let command = plan_dag_proposer_worker_command(input);
        assert_eq!(command.attempt_proposal, expected.0);
        assert_eq!(command.sleep_after_tick, expected.1);
        assert_eq!(command.reason_code, expected.2);
        assert_eq!(
            command.sleep_ms,
            if expected.1 {
                DAG_PROPOSER_WORKER_RETRY_DELAY_MS
            } else {
                0
            }
        );
    }
}

#[test]
fn dag_proposer_attempt_skips_before_fact_lookup_when_pool_empty() {
    let mut input = proposer_attempt_input();
    input.transaction_pool_size = 0;
    input.proposal_period_found = false;
    input.authorization_facts.vrf_key_found = false;

    let plan = plan_dag_proposer_attempt(input).expect("plan");

    assert_eq!(plan.action, DAG_PROPOSER_ACTION_SKIP);
    assert_eq!(plan.reason_code, DAG_PROPOSER_REASON_TRANSACTION_POOL_EMPTY);
    assert!(plan.vrf_input.is_empty());
}

#[test]
fn dag_proposer_attempt_retries_when_vdf_period_hash_is_missing() {
    let mut input = proposer_attempt_input();
    input.period_block_hash_found = false;

    let plan = plan_dag_proposer_attempt(input).expect("plan");

    assert_eq!(plan.action, DAG_PROPOSER_ACTION_RETRY_LATER);
    assert_eq!(plan.reason_code, DAG_PROPOSER_REASON_MISSING_VDF_INPUT);
    assert!(plan.vrf_input.is_empty());
}

#[test]
fn dag_proposer_post_pack_resets_retry_state_for_empty_pack() {
    let plan = plan_dag_proposer_post_pack(DagProposerPostPackInput {
        proposal_level: 42,
        network_throttled: false,
        packed_transaction_count: 0,
    });

    assert_eq!(plan.action, DAG_PROPOSER_ACTION_SKIP);
    assert_eq!(
        plan.reason_code,
        DAG_PROPOSER_REASON_PACKED_TRANSACTIONS_EMPTY
    );
    assert!(plan.update_retry_state);
    assert_eq!(plan.next_last_propose_level, 42);
    assert_eq!(plan.next_retry_count, 0);
}

#[test]
fn dag_proposer_post_pack_continues_for_non_empty_pack() {
    let plan = plan_dag_proposer_post_pack(DagProposerPostPackInput {
        proposal_level: 42,
        network_throttled: false,
        packed_transaction_count: 2,
    });

    assert_eq!(plan.action, DAG_PROPOSER_ACTION_CONTINUE);
    assert_eq!(plan.reason_code, DAG_PROPOSER_REASON_OK);
    assert!(!plan.update_retry_state);
}

#[test]
fn dag_proposer_post_pack_retries_later_when_network_throttled() {
    let plan = plan_dag_proposer_post_pack(DagProposerPostPackInput {
        proposal_level: 42,
        network_throttled: true,
        packed_transaction_count: 0,
    });

    assert_eq!(plan.action, DAG_PROPOSER_ACTION_RETRY_LATER);
    assert_eq!(
        plan.reason_code,
        DAG_PROPOSER_REASON_TRANSACTION_PACK_THROTTLED
    );
    assert!(!plan.update_retry_state);
    assert_eq!(plan.next_last_propose_level, 42);
    assert_eq!(plan.next_retry_count, 0);
}

#[test]
fn dag_proposer_retry_reset_sets_authoritative_cursor() {
    let plan = plan_dag_proposer_retry_reset(DagProposerRetryResetInput { proposal_level: 64 });

    assert!(plan.update_retry_state);
    assert_eq!(plan.next_last_propose_level, 64);
    assert_eq!(plan.next_retry_count, 0);
}

#[test]
fn dag_proposer_vdf_wait_cancels_only_for_advanced_non_minimum_work() {
    let plan = plan_dag_proposer_vdf_wait(DagProposerVdfWaitInput {
        proposal_level: 10,
        latest_proposal_level: 12,
        vdf_difficulty: 5,
        minimum_vdf_difficulty: 3,
    });
    assert!(plan.cancel_in_flight_proof);

    let minimum = plan_dag_proposer_vdf_wait(DagProposerVdfWaitInput {
        proposal_level: 10,
        latest_proposal_level: 12,
        vdf_difficulty: 3,
        minimum_vdf_difficulty: 3,
    });
    assert!(!minimum.cancel_in_flight_proof);

    let not_advanced = plan_dag_proposer_vdf_wait(DagProposerVdfWaitInput {
        proposal_level: 10,
        latest_proposal_level: 11,
        vdf_difficulty: 5,
        minimum_vdf_difficulty: 3,
    });
    assert!(!not_advanced.cancel_in_flight_proof);
}

#[test]
fn dag_proposer_stale_proof_skips_and_resets_when_level_advances() {
    let plan = plan_dag_proposer_stale_proof(DagProposerStaleProofInput {
        proposal_level: 10,
        latest_proposal_level: 11,
    });

    assert_eq!(plan.action, DAG_PROPOSER_ACTION_SKIP);
    assert_eq!(plan.reason_code, DAG_PROPOSER_REASON_STALE_VDF_RETRY);
    assert!(plan.update_retry_state);
    assert_eq!(plan.next_last_propose_level, 10);
    assert_eq!(plan.next_retry_count, 0);

    let continue_plan = plan_dag_proposer_stale_proof(DagProposerStaleProofInput {
        proposal_level: 10,
        latest_proposal_level: 10,
    });
    assert_eq!(continue_plan.action, DAG_PROPOSER_ACTION_CONTINUE);
    assert!(!continue_plan.update_retry_state);
}

#[test]
fn dag_proposer_attempt_requests_transaction_pack_on_success() {
    let input = proposer_attempt_input();

    let plan = plan_dag_proposer_attempt(input).expect("plan");

    assert_eq!(plan.action, DAG_PROPOSER_ACTION_CONTINUE);
    assert_eq!(plan.reason_code, DAG_PROPOSER_REASON_OK);
    assert_eq!(plan.proposal_level, 2);
    assert_eq!(plan.proposal_period, 3);
    assert_eq!(plan.period_block_hash, h(9));
    assert!(!plan.vrf_input.is_empty());
    assert_eq!(plan.vote_count, 10);
    assert_eq!(plan.max_vote_count, 20);
    assert_eq!(plan.proposal_period, 3);
    assert_eq!(plan.proposal_weight_limit, 1_000);
    assert_eq!(plan.total_transaction_shards, 4);
    assert_eq!(plan.node_transaction_shard, 2);
    assert_eq!(plan.shard_period_interval, 10);
    assert!(!plan.update_retry_state);
}

#[test]
fn dag_proposer_attempt_plans_stale_same_level_retry_update() {
    let mut input = proposer_attempt_input();
    input.sortition_params = sortition_params_for_vdf_tests(9);
    input.last_propose_level = 2;
    input.retry_count = 4;
    input.max_retry_count = 20;

    let plan = plan_dag_proposer_attempt(input).expect("plan");

    assert_eq!(plan.action, DAG_PROPOSER_ACTION_SKIP);
    assert_eq!(plan.reason_code, DAG_PROPOSER_REASON_STALE_VDF_RETRY);
    assert!(plan.vdf_stale);
    assert!(plan.update_retry_state);
    assert_eq!(plan.next_last_propose_level, 2);
    assert_eq!(plan.next_retry_count, 5);
}
