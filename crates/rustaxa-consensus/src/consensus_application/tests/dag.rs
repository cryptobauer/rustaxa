use super::super::dag_ingress::{
    plan_dag_verification_gas, resolve_dag_block_transaction_payloads,
};
use super::super::dag_sync_ingress::select_dag_sync_transaction_payloads;
use super::*;

#[test]
fn dag_gas_policy_activates_cornus_at_proposal_period_and_preserves_cap() {
    let policy = DagProposerConfig {
        total_transaction_shards: 1,
        proposal_dag_gas_limit: 700,
        default_dag_gas_limit: 1_000,
        default_pbft_gas_limit: 10_000,
        cornus_activation_period: 42,
        cornus_dag_gas_limit: 600,
        cornus_pbft_gas_limit: 6_000,
    };

    assert_eq!(policy.gas_limits(41), (1_000, 10_000));
    assert_eq!(policy.proposal_weight_limit(41), 700);
    assert_eq!(policy.gas_limits(42), (600, 6_000));
    assert_eq!(policy.proposal_weight_limit(42), 600);
    assert_eq!(policy.gas_limits(43), (600, 6_000));
}

#[test]
fn dag_verification_gas_uses_declared_weight_below_estimation_limit() {
    let (direct_rlp, _) = signed_public_transaction_with_gas(71_676);
    let direct = LegacyTransactionEnvelope::decode(&direct_rlp).unwrap();
    let (estimated_rlp, _) = signed_public_transaction_with_gas(200_001);
    let estimated = LegacyTransactionEnvelope::decode(&estimated_rlp).unwrap();
    let payloads = vec![
        DagAddBlockTransactionPayload {
            hash: direct.hash,
            transaction_rlp: direct_rlp,
        },
        DagAddBlockTransactionPayload {
            hash: estimated.hash,
            transaction_rlp: estimated_rlp.clone(),
        },
    ];

    let (direct_gas, requests) = plan_dag_verification_gas(&payloads).unwrap();
    assert_eq!(direct_gas, 71_676);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].hash, estimated.hash.0);
    assert_eq!(requests[0].transaction_rlp, estimated_rlp);
}

#[test]
fn resolved_dag_transactions_merge_packet_and_native_views_in_block_order() {
    let first = H256::repeat_byte(1);
    let second = H256::repeat_byte(2);
    let supplied = std::collections::HashMap::from([(second, vec![0x22])]);
    let native = std::collections::HashMap::from([(first, vec![0x11])]);
    let resolved = resolve_dag_block_transaction_payloads(&[second, first], &supplied, &native);
    assert_eq!(
        resolved
            .iter()
            .map(|value| (value.hash, value.transaction_rlp.clone()))
            .collect::<Vec<_>>(),
        vec![(second, vec![0x22]), (first, vec![0x11])]
    );
}

#[test]
fn dag_sync_staging_selects_only_each_blocks_referenced_transactions() {
    let first = H256::repeat_byte(1);
    let second = H256::repeat_byte(2);
    let unreferenced = H256::repeat_byte(3);
    let payloads = std::collections::HashMap::from([
        (first, [0x11].as_slice()),
        (second, [0x22].as_slice()),
        (unreferenced, [0x33].as_slice()),
    ]);
    assert_eq!(
        select_dag_sync_transaction_payloads(&[first], &payloads),
        vec![vec![0x11]]
    );
    assert_eq!(
        select_dag_sync_transaction_payloads(&[second], &payloads),
        vec![vec![0x22]]
    );
}

#[test]
fn dag_sync_rejects_invalid_unreferenced_transaction_without_queue_mutation() {
    let path = temp_path("consensus_application_dag_sync_invalid_unreferenced");
    let root = bootstrap(path.clone())
        .bootstrap()
        .expect("root bootstraps");
    let (rlp, _) = signed_public_transaction();
    let mut submission = public_submission_request(rlp);
    submission.expected_chain_id += 1;
    let report = root
        .ingest_dag_sync_packet(
            DagSyncIngressRequest {
                transactions: vec![TransactionPacketIngressRequest {
                    submission,
                    peer_id: [7; 64],
                }],
                blocks: Vec::new(),
            },
            &UnusedExecution,
        )
        .expect("typed rejection");
    assert!(!report.accepted);
    assert!(!report.transactions[0].submission.accepted);
    assert_eq!(root.dag_transaction.transaction_queue_size().unwrap(), 0);
    drop(root);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn dag_sync_does_not_publish_valid_unreferenced_transaction() {
    let path = temp_path("consensus_application_dag_sync_valid_unreferenced");
    let root = bootstrap(path.clone())
        .bootstrap()
        .expect("root bootstraps");
    let (rlp, _) = signed_public_transaction();
    let report = root
        .ingest_dag_sync_packet(
            DagSyncIngressRequest {
                transactions: vec![TransactionPacketIngressRequest {
                    submission: public_submission_request(rlp),
                    peer_id: [8; 64],
                }],
                blocks: Vec::new(),
            },
            &UnusedExecution,
        )
        .expect("validation succeeds");
    assert!(report.accepted);
    assert!(report.transactions[0].submission.accepted);
    assert_eq!(root.dag_transaction.transaction_queue_size().unwrap(), 0);
    drop(root);
    let _ = std::fs::remove_dir_all(path);
}
