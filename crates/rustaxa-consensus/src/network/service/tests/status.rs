//! Checks status packet encodings and status planning.

use super::*;

#[test]
fn status_codec_matches_legacy_optional_none_and_rejects_non_canonical_bytes() {
    let request = NetworkStatusPacketBuildRequest {
        initial: false,
        local_pbft_chain_size: 10,
        local_pbft_round: 2,
        local_dag_level: 44,
    };
    let encoded = encode_status_packet(request, false, None);
    assert_eq!(encoded, vec![0xc5, 0x0a, 0x02, 0x2c, 0x80, 0x80]);
    assert_eq!(
        decode_status_packet(&encoded).unwrap(),
        DecodedStatusPacket {
            peer_pbft_chain_size: 10,
            peer_pbft_round: 2,
            peer_dag_level: 44,
            peer_syncing: false,
            initial_data: None,
        }
    );
    assert!(decode_status_packet(&[0xc6, 0x81, 0x0a, 0x02, 0x2c, 0x80, 0x80]).is_err());
}

#[test]
fn status_codec_preserves_exact_bootstrap_identity() {
    let identity = NetworkNodeIdentity {
        chain_id: u64::MAX,
        genesis_hash: [0x5a; 32],
        node_major_version: 2,
        node_minor_version: 4,
        node_patch_version: 6,
        is_light_node: true,
        light_node_history: 99,
    };
    let encoded = encode_status_packet(
        NetworkStatusPacketBuildRequest {
            initial: true,
            local_pbft_chain_size: 17,
            local_pbft_round: 8,
            local_dag_level: 21,
        },
        true,
        Some(&identity),
    );
    let decoded = decode_status_packet(&encoded).unwrap();
    assert_eq!(
        decoded.initial_data.unwrap().genesis_hash,
        identity.genesis_hash
    );
    assert_eq!(decoded.peer_pbft_chain_size, 17);
    assert!(decoded.peer_syncing);
}

#[test]
fn plan_status_sync_requests_pbft_sync_when_peer_is_far_ahead() {
    let mut facts = status_sync_facts();
    facts.peer_pbft_chain_size = 13;

    let plan = plan_status_sync(facts);

    assert!(plan.request_pbft_sync);
    assert!(!plan.request_pending_dag_blocks);
    assert!(!plan.request_next_votes);
}

#[test]
fn plan_status_sync_debounces_one_block_pbft_sync() {
    let mut facts = status_sync_facts();
    facts.peer_pbft_chain_size = 11;
    facts.peer_last_status_pbft_chain_size = 10;

    assert!(!plan_status_sync(facts.clone()).request_pbft_sync);

    facts.peer_last_status_pbft_chain_size = 11;
    assert!(plan_status_sync(facts).request_pbft_sync);
}

#[test]
fn plan_status_sync_requests_pending_dag_blocks_when_periods_match() {
    let mut facts = status_sync_facts();
    facts.peer_dag_synced = false;

    let plan = plan_status_sync(facts);

    assert!(!plan.request_pbft_sync);
    assert!(plan.request_pending_dag_blocks);
    assert!(!plan.request_next_votes);
}

#[test]
fn plan_status_sync_requests_next_votes_when_peer_round_is_ahead() {
    let mut facts = status_sync_facts();
    facts.peer_pbft_round = 4;

    let plan = plan_status_sync(facts);

    assert!(!plan.request_pbft_sync);
    assert!(!plan.request_pending_dag_blocks);
    assert!(plan.request_next_votes);
    assert_eq!(plan.next_votes_period, 11);
    assert_eq!(plan.next_votes_round, 2);
}

#[test]
fn plan_status_sync_returns_no_actions_while_local_pbft_syncing() {
    let mut facts = status_sync_facts();
    facts.local_pbft_syncing = true;
    facts.peer_pbft_chain_size = 13;
    facts.peer_pbft_round = 4;
    facts.peer_dag_synced = false;

    let plan = plan_status_sync(facts);

    assert!(!plan.request_pbft_sync);
    assert!(!plan.request_pending_dag_blocks);
    assert!(!plan.request_next_votes);
}

#[test]
fn plan_initial_status_accepts_matching_status() {
    let plan = plan_initial_status(initial_status_facts());

    assert_eq!(plan.status, NETWORK_STATUS_PLAN_STATUS_OK);
    assert!(plan.accept_peer);
    assert!(!plan.disconnect_peer);
}

#[test]
fn plan_initial_status_rejects_chain_id_mismatch() {
    let mut facts = initial_status_facts();
    facts.peer_chain_id = 8;

    let plan = plan_initial_status(facts);

    assert_eq!(plan.status, NETWORK_STATUS_PLAN_STATUS_CHAIN_ID_MISMATCH);
    assert!(!plan.accept_peer);
    assert!(plan.disconnect_peer);
}

#[test]
fn plan_initial_status_rejects_genesis_mismatch() {
    let mut facts = initial_status_facts();
    facts.peer_genesis_hash = hash(2);

    let plan = plan_initial_status(facts);

    assert_eq!(plan.status, NETWORK_STATUS_PLAN_STATUS_GENESIS_MISMATCH);
    assert!(!plan.accept_peer);
    assert!(plan.disconnect_peer);
}

#[test]
fn plan_initial_status_rejects_light_node_without_history() {
    let mut facts = initial_status_facts();
    facts.peer_is_light_node = true;
    facts.peer_light_node_history = 1;
    facts.peer_pbft_chain_size = 20;

    let plan = plan_initial_status(facts);

    assert_eq!(
        plan.status,
        NETWORK_STATUS_PLAN_STATUS_LIGHT_NODE_HISTORY_UNAVAILABLE
    );
    assert!(!plan.accept_peer);
    assert!(plan.disconnect_peer);
}
