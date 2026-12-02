//! Checks period queue lifecycle, drain, and network egress.

use super::*;

#[test]
fn service_owns_period_data_queue_lifecycle() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_period_queue");
    let service = PbftService::restore(storage, config(10)).expect("service restores");
    let entry = PeriodDataQueueEntryRef {
        period_data_rlp: vec![0x11],
        source_peer_id: [0x01; 64],
        sync_generation: 1,
        period: 1,
        block_hash: H256::repeat_byte(0x11),
        prev_block_hash: H256::repeat_byte(0x22),
        pivot_hash: H256::repeat_byte(0x33),
        final_chain_hash: H256::repeat_byte(0x44),
        reward_vote_hashes: vec![H256::repeat_byte(0x55)],
        pillar_vote_rlps: vec![vec![0xa1]],
        transaction_rlps: vec![vec![0xb1]],
        previous_cert_vote_rlps: vec![vec![0xc1]],
        dag_transaction_hashes: vec![H256::repeat_byte(0x66)],
        period_data_transaction_hashes: vec![H256::repeat_byte(0x77)],
        period_data_transaction_identities: vec![],
        previous_cert_votes_present: true,
        previous_cert_first_vote_has_weight: false,
        pillar_votes_present: true,
        extra_data_present: true,
        extra_data_pillar_block_hash_present: false,
    };

    let pushed = service
        .push_period_data_queue(PeriodDataQueuePushRequest {
            entry: entry.clone(),
            max_pbft_size: 0,
            current_block_cert_vote_rlps: vec![vec![0xd1]],
        })
        .expect("queue push succeeds");
    assert!(pushed.accepted);
    assert_eq!(
        service
            .period_data_queue_snapshot()
            .expect("native chain-backed queue snapshot succeeds"),
        PeriodDataQueueSnapshot {
            period: 1,
            syncing_period: 1,
            last_block_hash_or_chain: entry.block_hash,
            size: 1,
            empty: false,
        }
    );
    let manager = service.manager_snapshot();
    assert_eq!(
        service.application_status_snapshot().unwrap(),
        PbftApplicationStatusSnapshot {
            period: manager.period,
            round: manager.round,
            step: manager.step,
            finalized_chain_size: 0,
            syncing_period: 1,
            sync_queue_size: 1,
        }
    );
    let advanced_hash = H256::repeat_byte(0xaa);
    service
        .pbft_chain_update(advanced_hash, H256::repeat_byte(0xbb))
        .expect("native PBFT chain advances");
    let advanced_snapshot = service
        .period_data_queue_snapshot()
        .expect("queue snapshot samples advanced native chain");
    assert_eq!(advanced_snapshot.syncing_period, 1);
    assert_eq!(advanced_snapshot.last_block_hash_or_chain, advanced_hash);

    let popped = service.pop_period_data_queue().expect("queue pop succeeds");
    assert_eq!(popped.sync_generation, 1);
    assert_eq!(popped.cert_vote_rlps, vec![vec![0xd1]]);
    assert!(popped.use_last_block_cert_votes);
    assert_eq!(service.clean_old_period_data_queue(2), 0);
    service.clear_period_data_queue();
    assert!(
        service
            .period_data_queue_snapshot()
            .expect("cleared native chain-backed queue snapshot succeeds")
            .empty
    );

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn queue_drain_applies_native_stale_cleanup_before_returning_external_step() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_queue_drain_cleanup");
    let service = PbftService::restore(storage, config(10)).expect("service restores");
    let stale_hash = H256::repeat_byte(0x11);
    service
        .push_period_data_queue(PeriodDataQueuePushRequest {
            entry: PeriodDataQueueEntryRef {
                period_data_rlp: vec![0x11],
                source_peer_id: [0x01; 64],
                sync_generation: 0,
                period: 1,
                block_hash: stale_hash,
                prev_block_hash: H256::repeat_byte(0x22),
                pivot_hash: H256::repeat_byte(0x33),
                final_chain_hash: H256::repeat_byte(0x44),
                reward_vote_hashes: vec![],
                pillar_vote_rlps: vec![],
                transaction_rlps: vec![],
                previous_cert_vote_rlps: vec![],
                dag_transaction_hashes: vec![],
                period_data_transaction_hashes: vec![],
                period_data_transaction_identities: vec![],
                previous_cert_votes_present: false,
                previous_cert_first_vote_has_weight: false,
                pillar_votes_present: false,
                extra_data_present: false,
                extra_data_pillar_block_hash_present: false,
            },
            max_pbft_size: 0,
            current_block_cert_vote_rlps: vec![],
        })
        .expect("stale queue entry is admitted");
    service
        .pbft_chain_update(H256::repeat_byte(0xaa), H256::repeat_byte(0xbb))
        .expect("native PBFT chain advances past queued period");

    service.complete_bootstrap();
    service.begin_pbft_sync_queue_drain();
    let step = service
        .pbft_sync_queue_drain_next()
        .expect("ready service returns a drain step");

    assert_eq!(
        step.action,
        crate::pbft::sync::PbftSyncQueueDrainAction::Stop
    );
    assert!(
        service
            .period_data_queue_snapshot()
            .expect("queue snapshot succeeds")
            .empty
    );

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[derive(Default)]
struct ProcessSyncedLeavesStub {
    malicious_source: std::cell::Cell<Option<([u8; 64], u64)>>,
}

impl PbftProcessSyncedLeaves for ProcessSyncedLeavesStub {
    fn wait_for_finalization(&self) -> Result<()> {
        Ok(())
    }

    fn report_malicious_peer(&self, peer_id: [u8; 64], sync_generation: u64) -> Result<()> {
        assert_eq!(
            self.malicious_source
                .replace(Some((peer_id, sync_generation))),
            None
        );
        Ok(())
    }

    fn sign_digest(&self, _wallet_index: usize, _digest: [u8; 32]) -> Result<Vec<u8>> {
        Ok(vec![0; 65])
    }
}

#[test]
fn process_synced_blocks_completes_empty_native_queue_without_finalizer() {
    let (path, storage) = temp_storage("rustaxa_consensus_process_synced_empty");
    let service = PbftService::restore(storage.clone(), config(10)).unwrap();
    let final_chain = final_chain_with_pillar_voters(storage.clone(), &[]);
    let dag = dag_service(storage);
    service.complete_bootstrap();

    let outcome = service
        .process_synced_pbft_blocks(
            &dag,
            &final_chain,
            || anyhow::bail!("empty queue must not resolve account facts"),
            &ProcessSyncedLeavesStub::default(),
            |_| -> Result<bool> { panic!("empty queue must not finalize") },
        )
        .unwrap();
    assert_eq!(outcome.processed_entries, 0);
    assert_eq!(outcome.finalized_entries, 0);
    assert_eq!(outcome.rejected_entries, 0);

    drop(final_chain);
    drop(service);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn sync_ingress_certificate_rejection_reports_the_queued_generation() {
    use super::sync_support::optimized_cert_bundle;

    let (path, storage) = temp_storage("pbft_sync_cert_rejection_generation");
    let service = PbftService::restore(storage.clone(), config(10)).unwrap();
    let final_chain = final_chain_with_pillar_voters_and_delay(storage.clone(), &[], 1);
    let dag = dag_service(storage);
    service.complete_bootstrap();

    let (_, period_data_rlp) = signed_period_one_sync_packet(H256::zero());
    let block = Rlp::new(&period_data_rlp).at(0).unwrap();
    let block = PbftBlockLink::try_from(SignedPbftBlockRlp::new(block.as_raw())).unwrap();
    let vote = generated_vote_at_period(block.block_hash, 2);
    let mut packet = RlpStream::new_list(3);
    packet.append(&true);
    packet.append_raw(&period_data_rlp, 1);
    packet.append_raw(&optimized_cert_bundle(&[vote.vote_rlp]), 1);
    let packet = packet.out();
    let source = PbftSyncIngressSource {
        payload_id: 41,
        peer_id: [0x5a; 64],
        generation: 7,
    };
    let enqueue = |source| {
        let step = service
            .begin_pbft_sync_ingress(&final_chain, &packet, source, Vec::new())
            .unwrap();
        assert_eq!(
            step.action,
            PbftSyncIngressAction::EnqueuedContinue,
            "{}",
            step.error_code
        );
    };
    enqueue(source);
    let old = service.certified_sync_front().unwrap();
    service.clear_period_data_queue();
    let replacement = PbftSyncIngressSource {
        generation: 8,
        ..source
    };
    enqueue(replacement);
    assert!(!service.sync_front_matches(&old));
    assert_eq!(
        service
            .acknowledge_synced_period(&old)
            .unwrap_err()
            .to_string(),
        "PBFT_SYNC_CERTIFIED_FRONT_CHANGED"
    );

    let leaves = ProcessSyncedLeavesStub::default();
    let outcome = service
        .process_synced_pbft_blocks(
            &dag,
            &final_chain,
            || anyhow::bail!("invalid certificate shape must not resolve account facts"),
            &leaves,
            |_| -> Result<bool> { panic!("invalid certificate must not finalize") },
        )
        .unwrap();
    assert_eq!(outcome.rejected_entries, 1);
    assert_eq!(
        leaves.malicious_source.get(),
        Some((replacement.peer_id, replacement.generation))
    );

    drop(final_chain);
    drop(service);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn get_pbft_sync_egress_is_owned_by_native_network_service() {
    use crate::network_api::{
        NETWORK_EFFECT_KIND_CLEAR_PEER_SYNCING, NETWORK_EFFECT_KIND_SEND_PACKET,
        NETWORK_PACKET_KIND_PBFT_BLOCKS_BUNDLE, NETWORK_PACKET_KIND_PBFT_SYNC,
        NetworkGetPbftSyncRequest,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_pbft_sync_native_egress");
    storage.period().write(1, &[0xc1, 0x01]).unwrap();
    storage.period().write(2, &[0xc1, 0x02]).unwrap();
    let service = PbftService::restore(storage, config(1)).unwrap();
    service
        .chain()
        .update(H256::from_low_u64_be(1), H256::zero())
        .unwrap();
    service
        .chain()
        .update(H256::from_low_u64_be(2), H256::zero())
        .unwrap();
    let (proposal_rlp, proposal) = pbft_block_rlp(3, 30);
    service
        .publish_proposed_block(
            proposal.period,
            proposal.block_hash,
            proposal.pivot_dag_block_hash,
            proposal_rlp,
        )
        .unwrap();

    let mut request_rlp = rlp::RlpStream::new_list(1);
    request_rlp.append(&1u64);
    let request_rlp = request_rlp.out();
    let network = service.network_service();
    let decision = network
        .ingest_get_pbft_sync_request(NetworkGetPbftSyncRequest {
            tarcap_version: 6,
            peer_id: [7; 64],
            request_rlp: request_rlp.as_ref(),
            source_payload_id: 55,
        })
        .unwrap();
    assert_eq!(decision.status, 0);
    assert_eq!(decision.queued_effect_count, 4);
    let effects = network.drain_work(6, 10).unwrap().effects;
    assert_eq!(effects.len(), 4);
    assert!(effects[..2].iter().all(|effect| {
        effect.kind == NETWORK_EFFECT_KIND_SEND_PACKET
            && effect.packet_kind == NETWORK_PACKET_KIND_PBFT_SYNC
    }));
    assert_eq!(effects[2].kind, NETWORK_EFFECT_KIND_CLEAR_PEER_SYNCING);
    assert_eq!(effects[2].dependency_id, 0);
    assert_eq!(
        effects[3].packet_kind,
        NETWORK_PACKET_KIND_PBFT_BLOCKS_BUNDLE
    );
    let final_sync = rlp::Rlp::new(&effects[1].payload_bytes);
    assert!(final_sync.val_at::<bool>(0).unwrap());
    assert_eq!(final_sync.at(1).unwrap().as_raw(), &[0xc1, 0x02]);

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}
