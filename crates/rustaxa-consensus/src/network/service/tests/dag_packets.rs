//! Checks DAG sync request decoding, packet layout, and rejection decisions.

use super::*;

#[test]
fn get_dag_sync_decoder_deduplicates_hashes_in_request_order() {
    let mut packet = RlpStream::new_list(2);
    packet.append(&9u64);
    packet.begin_list(3);
    packet.append(&H256::from([1; 32]));
    packet.append(&H256::from([2; 32]));
    packet.append(&H256::from([1; 32]));
    let (period, hashes) = decode_get_dag_sync_request(&packet.out()).unwrap();
    assert_eq!(period, 9);
    assert_eq!(hashes, vec![H256::from([1; 32]), H256::from([2; 32])]);
}

#[test]
fn dag_egress_builds_peer_specific_packets_and_transaction_marks() {
    let mut api = ConsensusNetworkApi::new();
    let transaction = crate::TransactionGossipEntry {
        hash: H256::from([8; 32]),
        transaction_rlp: vec![0x01],
    };
    let preparation = api
        .prepare_egress(
            NetworkEgressPrepareRequest {
                family: NETWORK_EGRESS_FAMILY_DAG_BLOCK,
                transport_lane: 6,
                source_payload_id: 94,
                source_peer_id: [0; 64],
                rebroadcast: false,
                object_hash: [7; 32],
                payload_bytes: vec![0xc0],
                related_payload_bytes: Vec::new(),
            },
            Vec::new(),
            vec![transaction.clone()],
            77,
        )
        .unwrap();
    assert_eq!(preparation.probes.len(), 2);
    api.plan_egress(NetworkEgressPlanRequest {
        token: preparation.token,
        peers: vec![
            NetworkEgressPeerSnapshot {
                peer_id: peer(5),
                syncing: false,
                known_probe_ids: vec![1],
                ..Default::default()
            },
            NetworkEgressPeerSnapshot {
                peer_id: peer(6),
                syncing: false,
                known_probe_ids: Vec::new(),
                ..Default::default()
            },
        ],
    })
    .unwrap();
    let sends = api.drain_work(6, 10).effects;
    assert_eq!(sends.len(), 2);
    let known_packet = sends.iter().find(|send| send.peer_id == peer(5)).unwrap();
    let unknown_packet = sends.iter().find(|send| send.peer_id == peer(6)).unwrap();
    assert_eq!(
        decode_dag_block_packet(&known_packet.payload_bytes)
            .unwrap()
            .0
            .len(),
        0
    );
    assert_eq!(
        decode_dag_block_packet(&unknown_packet.payload_bytes)
            .unwrap()
            .0,
        vec![transaction.transaction_rlp]
    );
    api.report_effect_results(
        sends
            .iter()
            .map(|send| effect_result(send, NETWORK_EFFECT_RESULT_STATUS_OK))
            .collect(),
    );
    let marks = api.drain_work(6, 10).effects;
    assert_eq!(marks.len(), 3);
    assert_eq!(
        marks
            .iter()
            .filter(|mark| mark.object_kind == NETWORK_OBJECT_KIND_TRANSACTION)
            .count(),
        1
    );
}

fn dag_rejection_context() -> NetworkDagBlockIngressContext {
    NetworkDagBlockIngressContext {
        transport_lane: 6,
        peer_id: peer(9),
        source_payload_id: 77,
        rebroadcast: false,
        peer_dag_synced: true,
        dag_sync_allowed: false,
        transactions_dropped: false,
        pending_dag_request: false,
        local_pbft_syncing: false,
    }
}

#[test]
fn dag_rejection_planner_preserves_missing_transaction_policy() {
    let mut context = dag_rejection_context();
    context.dag_sync_allowed = true;
    assert_eq!(
        plan_dag_block_rejection(&context, DAG_VERIFY_REJECT_MISSING_TRANSACTION).unwrap(),
        NETWORK_DAG_REJECTION_ACTION_REQUEST_DAG_SYNC
    );
    context.dag_sync_allowed = false;
    context.transactions_dropped = true;
    assert_eq!(
        plan_dag_block_rejection(&context, DAG_VERIFY_REJECT_MISSING_TRANSACTION).unwrap(),
        NETWORK_DAG_REJECTION_ACTION_DISCONNECT
    );
    context.transactions_dropped = false;
    assert_eq!(
        plan_dag_block_rejection(&context, DAG_VERIFY_REJECT_MISSING_TRANSACTION).unwrap(),
        NETWORK_DAG_REJECTION_ACTION_MALICIOUS
    );
}

#[test]
fn missing_tip_during_dag_sync_cooldown_keeps_the_peer_connected() {
    let mut context = dag_rejection_context();
    assert!(context.peer_dag_synced);
    assert!(!context.dag_sync_allowed);
    assert_eq!(
        plan_dag_block_rejection(&context, DAG_VERIFY_REJECT_MISSING_TIP).unwrap(),
        NETWORK_DAG_REJECTION_ACTION_IGNORE
    );
    context.dag_sync_allowed = true;
    context.pending_dag_request = true;
    assert_eq!(
        plan_dag_block_rejection(&context, DAG_VERIFY_REJECT_MISSING_TIP).unwrap(),
        NETWORK_DAG_REJECTION_ACTION_IGNORE
    );
}

#[test]
fn dag_rejection_planner_preserves_missing_tip_policy() {
    let mut context = dag_rejection_context();
    context.dag_sync_allowed = true;
    assert_eq!(
        plan_dag_block_rejection(&context, DAG_VERIFY_REJECT_MISSING_TIP).unwrap(),
        NETWORK_DAG_REJECTION_ACTION_REQUEST_DAG_SYNC
    );
    context.dag_sync_allowed = false;
    assert_eq!(
        plan_dag_block_rejection(&context, DAG_VERIFY_REJECT_MISSING_TIP).unwrap(),
        NETWORK_DAG_REJECTION_ACTION_IGNORE
    );
    context.peer_dag_synced = false;
    assert_eq!(
        plan_dag_block_rejection(&context, DAG_VERIFY_REJECT_MISSING_TIP).unwrap(),
        NETWORK_DAG_REJECTION_ACTION_REQUEST_PENDING_DAG
    );
    context.pending_dag_request = true;
    assert_eq!(
        plan_dag_block_rejection(&context, DAG_VERIFY_REJECT_MISSING_TIP).unwrap(),
        NETWORK_DAG_REJECTION_ACTION_IGNORE
    );
}

#[test]
fn dag_rejection_planner_disconnects_ahead_only_when_peer_was_synced() {
    let mut context = dag_rejection_context();
    for reject_code in [
        DAG_VERIFY_REJECT_AHEAD_BLOCK,
        DAG_VERIFY_REJECT_FUTURE_BLOCK,
    ] {
        assert_eq!(
            plan_dag_block_rejection(&context, reject_code).unwrap(),
            NETWORK_DAG_REJECTION_ACTION_DISCONNECT
        );
        context.peer_dag_synced = false;
        assert_eq!(
            plan_dag_block_rejection(&context, reject_code).unwrap(),
            NETWORK_DAG_REJECTION_ACTION_IGNORE
        );
        context.peer_dag_synced = true;
    }
    assert_eq!(
        plan_dag_block_rejection(&context, DAG_VERIFY_REJECT_EXPIRED_BLOCK).unwrap(),
        NETWORK_DAG_REJECTION_ACTION_IGNORE
    );
}

#[test]
fn dag_rejection_planner_marks_only_invalid_proofs_and_shapes_malicious() {
    let context = dag_rejection_context();
    for reject_code in [
        DAG_VERIFY_REJECT_INCORRECT_TRANSACTIONS_ESTIMATION,
        DAG_VERIFY_REJECT_BLOCK_TOO_BIG,
        DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION,
        DAG_VERIFY_REJECT_NOT_ELIGIBLE,
        DAG_VERIFY_REJECT_FAILED_TIPS_VERIFICATION,
    ] {
        assert_eq!(
            plan_dag_block_rejection(&context, reject_code).unwrap(),
            NETWORK_DAG_REJECTION_ACTION_MALICIOUS
        );
    }
    assert!(plan_dag_block_rejection(&context, u32::MAX).is_err());
}

#[test]
fn add_stage_metadata_rejection_preserves_sync_state_policy() {
    let mut context = dag_rejection_context();
    assert_eq!(
        plan_dag_block_rejection(&context, DAG_VERIFY_REJECT_ADD_BLOCK_METADATA).unwrap(),
        NETWORK_DAG_REJECTION_ACTION_MALICIOUS
    );

    context.pending_dag_request = true;
    assert_eq!(
        plan_dag_block_rejection(&context, DAG_VERIFY_REJECT_ADD_BLOCK_METADATA).unwrap(),
        NETWORK_DAG_REJECTION_ACTION_IGNORE
    );

    context.pending_dag_request = false;
    context.local_pbft_syncing = true;
    assert_eq!(
        plan_dag_block_rejection(&context, DAG_VERIFY_REJECT_ADD_BLOCK_METADATA).unwrap(),
        NETWORK_DAG_REJECTION_ACTION_IGNORE
    );

    context.local_pbft_syncing = false;
    context.peer_dag_synced = false;
    assert_eq!(
        plan_dag_block_rejection(&context, DAG_VERIFY_REJECT_ADD_BLOCK_METADATA).unwrap(),
        NETWORK_DAG_REJECTION_ACTION_REQUEST_PENDING_DAG
    );
}

#[test]
fn terminal_dag_sync_actions_never_enter_shared_effect_queue() {
    let mut api = ConsensusNetworkApi::new();
    let mut context = dag_rejection_context();
    context.dag_sync_allowed = true;
    let (decision, action) = api
        .plan_dag_block_rejection_decision(&context, DAG_VERIFY_REJECT_MISSING_TRANSACTION)
        .unwrap();
    assert_eq!(action, NETWORK_DAG_REJECTION_ACTION_REQUEST_DAG_SYNC);
    assert_eq!(decision.queued_effect_count, 0);
    assert!(
        api.drain_work(context.transport_lane, 10)
            .effects
            .is_empty()
    );
}
