//! Checks restored shared services, configuration, and bootstrap readiness.

use super::*;

#[test]
fn restore_derives_period_and_cacti_activation_from_chain() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_derivation");

    let active = PbftService::restore(storage.clone(), config(0)).unwrap();
    let active_snapshot = active.manager_state().state.snapshot();
    assert_eq!(active_snapshot.period, 1);
    assert_eq!(active_snapshot.current_round_lambda_ms, 1_500);

    let inactive = PbftService::restore(storage, config(1)).unwrap();
    let inactive_snapshot = inactive.manager_state().state.snapshot();
    assert_eq!(inactive_snapshot.period, 1);
    assert_eq!(inactive_snapshot.current_round_lambda_ms, 100);

    drop(active);
    drop(inactive);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn restore_constructs_one_shared_network_service_with_direct_empty_egress() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_network_service");
    let service = PbftService::restore(storage, config(10)).expect("service restores");
    let first = service.network_service();
    let second = service.network_service();

    let next = first
        .ingest_pbft_next_votes_bundle_request(NetworkPbftNextVotesBundleRequest {
            transport_lane: 6,
            peer_id: [7; 64],
            peer_period: 1,
            peer_round: 1,
            source_payload_id: 90,
        })
        .unwrap();
    assert_eq!(
        next.status,
        crate::network_api::NETWORK_INGRESS_STATUS_NEXT_VOTES_NO_PREVIOUS_ROUND
    );
    assert_eq!(next.queued_effect_count, 0);
    assert!(second.drain_work(6, 10).unwrap().effects.is_empty());

    let status_bytes = first
        .build_status_packet(crate::network_api::NetworkStatusPacketBuildRequest {
            initial: true,
            local_pbft_chain_size: 0,
            local_pbft_round: 1,
            local_dag_level: 0,
        })
        .unwrap()
        .packet_rlp;
    let status = second
        .ingest_status_packet(crate::network_api::NetworkStatusPacketRequest {
            peer_id: [7; 64],
            peer_session_id: 0,
            packet_rlp: &status_bytes,
            source_peer_ready: false,
            local_pbft_synced_period: 0,
            local_pbft_period: 1,
            local_pbft_round: 1,
            peer_dag_synced: false,
        })
        .unwrap();
    assert!(status.initial);
    assert!(status.accept_peer);
    assert_eq!(status.peer_pbft_period, 1);

    let periodic_status_bytes = first
        .build_status_packet(crate::network_api::NetworkStatusPacketBuildRequest {
            initial: false,
            local_pbft_chain_size: 0,
            local_pbft_round: 1,
            local_dag_level: 0,
        })
        .unwrap()
        .packet_rlp;
    let pending_periodic = second
        .ingest_status_packet(crate::network_api::NetworkStatusPacketRequest {
            peer_id: [8; 64],
            peer_session_id: 0,
            packet_rlp: &periodic_status_bytes,
            source_peer_ready: false,
            local_pbft_synced_period: 0,
            local_pbft_period: 1,
            local_pbft_round: 1,
            peer_dag_synced: false,
        })
        .unwrap();
    assert!(!pending_periodic.malicious);
    assert!(!pending_periodic.accept_peer);
    assert!(pending_periodic.disconnect_peer);
    assert_eq!(
        pending_periodic.error_code,
        "NETWORK_STATUS_PERIODIC_FROM_PENDING_PEER"
    );
    let ready_periodic = second
        .ingest_status_packet(crate::network_api::NetworkStatusPacketRequest {
            peer_id: [7; 64],
            peer_session_id: 0,
            packet_rlp: &periodic_status_bytes,
            source_peer_ready: true,
            local_pbft_synced_period: 0,
            local_pbft_period: 1,
            local_pbft_round: 1,
            peer_dag_synced: false,
        })
        .unwrap();
    assert!(ready_periodic.accept_peer);

    let malformed = first
        .ingest_pbft_next_votes_bundle_packet_request(
            crate::network_api::NetworkPbftNextVotesBundlePacketRequest {
                transport_lane: 6,
                peer_id: [7; 64],
                source_payload_id: 91,
                packet_rlp: &[0xc1, 0x01],
            },
        )
        .unwrap();
    assert_eq!(
        malformed.status,
        crate::network_api::NETWORK_INGRESS_STATUS_MALFORMED_PACKET
    );
    assert_eq!(malformed.queued_effect_count, 0);

    service.complete_pillar_bootstrap().unwrap();
    let mut packet = RlpStream::new_list(2);
    packet.append(&11_u64);
    packet.append(&H256::from_low_u64_be(91));
    let pillar_packet_rlp = packet.out();
    let pillar = second
        .ingest_get_pillar_votes_bundle_request(NetworkGetPillarVotesBundlePacketRequest {
            transport_lane: 6,
            peer_id: [8; 64],
            source_payload_id: 91,
            packet_rlp: pillar_packet_rlp.as_ref(),
        })
        .unwrap();
    assert_eq!(pillar.status, NETWORK_INGRESS_STATUS_PILLAR_VOTES_NO_DATA);
    assert_eq!(pillar.queued_effect_count, 0);
    assert!(first.drain_work(6, 10).unwrap().effects.is_empty());

    drop(first);
    drop(second);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn restore_rejects_invalid_pillar_schedule_before_publication() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_network_schedule");
    let mut invalid = config(10);
    invalid.pillar_blocks_interval = 1;
    let error = match PbftService::restore(storage, invalid) {
        Ok(_) => panic!("invalid pillar interval should fail"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("PILLAR_BLOCKS_INTERVAL_MUST_EXCEED_ONE")
    );
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn restore_accepts_disabled_ficus_with_zero_interval_and_rejects_requests_safely() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_disabled_ficus_schedule");
    let mut disabled = config(10);
    disabled.ficus_activation_period = u64::MAX;
    disabled.pillar_blocks_interval = 0;
    let service = PbftService::restore(storage, disabled).expect("disabled Ficus restores");

    let decision = service
        .network_service()
        .ingest_get_pillar_votes_bundle_request(NetworkGetPillarVotesBundlePacketRequest {
            transport_lane: 6,
            peer_id: [8; 64],
            source_payload_id: 91,
            packet_rlp: {
                let mut packet = RlpStream::new_list(2);
                packet.append(&11_u64);
                packet.append(&H256::from_low_u64_be(91));
                packet.out().to_vec()
            },
        })
        .expect("disabled Ficus request is rejected without interval arithmetic");

    assert_eq!(
        decision.status,
        NETWORK_INGRESS_STATUS_PILLAR_VOTES_INACTIVE
    );
    assert_eq!(decision.queued_effect_count, 2);

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn bootstrap_readiness_is_pending_then_monotonic() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_readiness");
    let service = PbftService::restore(storage, config(1)).unwrap();

    assert!(!service.is_ready());
    service.complete_bootstrap();
    assert!(service.is_ready());
    service.complete_bootstrap();
    assert!(service.is_ready());

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_ready_tracks_final_chain_delay() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_finalization_ready");
    let final_chain = final_chain_with_pillar_voters_and_delay(storage.clone(), &[], 2);
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();

    assert!(service.finalization_ready(&final_chain).unwrap());
    assert_eq!(service.pbft_chain_head().size, 0);

    for index in 1..=3 {
        service
            .pbft_chain_update(H256::from_low_u64_be(index), H256::zero())
            .unwrap();
    }
    assert!(!service.finalization_ready(&final_chain).unwrap());

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_ready_rejects_height_overflow() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_finalization_overflow");
    let final_chain = final_chain_with_pillar_voters_and_delay(storage.clone(), &[], 1);
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut batch,
            Column::FinalChainMeta,
            &FinalChain::DB_META_LAST_NUMBER.to_le_bytes(),
            &u64::MAX.to_le_bytes(),
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();

    assert_eq!(
        service
            .finalization_ready(&final_chain)
            .unwrap_err()
            .to_string(),
        "PBFT_MANAGER_FINALIZATION_WAIT_READY_HEIGHT_OVERFLOW"
    );

    drop(service);
    drop(final_chain);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn invalid_configuration_fails_before_root_publication() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_failure");
    let mut invalid = config(1);
    invalid.genesis_lambda_ms = 0;

    let error = PbftService::restore(storage, invalid)
        .err()
        .expect("invalid immutable configuration must reject construction");
    assert!(
        error
            .to_string()
            .contains("PBFT_MANAGER_STARTUP_INVALID_LAMBDA_CONFIG")
    );

    let _ = std::fs::remove_dir_all(path);
}
