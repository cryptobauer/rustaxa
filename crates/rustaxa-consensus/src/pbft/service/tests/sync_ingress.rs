//! Checks packet, peer, and slashing admission to the sync queue.

use super::*;

#[test]
fn sync_ingress_successfully_enqueues_exact_period_child_and_peer() {
    let (path, storage) = temp_storage("pbft_sync_ingress_exact_enqueue");
    let service = PbftService::restore(storage.clone(), config(10)).unwrap();
    let final_chain = final_chain_with_pillar_voters(storage, &[]);
    let (packet_rlp, period_data_rlp) = signed_period_one_sync_packet(H256::from_low_u64_be(3));
    let peer = [0x5a; 64];

    let step = service
        .begin_pbft_sync_ingress(
            &final_chain,
            &packet_rlp,
            PbftSyncIngressSource {
                payload_id: 41,
                peer_id: peer,
                generation: 7,
            },
            Vec::new(),
        )
        .unwrap();
    assert_eq!(step.action, PbftSyncIngressAction::EnqueuedContinue);
    assert_eq!(step.source_payload_id, 41);
    let popped = service.pop_period_data_queue().unwrap();
    assert_eq!(popped.period_data_rlp, period_data_rlp);
    assert_eq!(popped.source_peer_id, peer);
    assert_eq!(popped.sync_generation, 7);
    assert!(popped.cert_vote_rlps.is_empty());

    drop(final_chain);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn malformed_begin_replaces_and_clears_a_stale_ingress_session() {
    let (path, storage) = temp_storage("pbft_sync_ingress_stale_replacement");
    let service = PbftService::restore(storage.clone(), config(10)).unwrap();
    let final_chain = final_chain_with_pillar_voters(storage, &[]);
    let (packet_rlp, _) = signed_period_one_sync_packet(H256::from_low_u64_be(3));
    let packet = decode_pbft_sync_packet_precheck(&packet_rlp).unwrap();
    *service.sync_ingress.lock().unwrap() = Some(PbftSyncIngressSession {
        packet,
        source: PbftSyncIngressSource {
            payload_id: 1,
            peer_id: [1; 64],
            generation: 0,
        },
        next_vote: 0,
        slashing_submitters: Vec::new(),
        pending_slashing: None,
    });

    let step = service
        .begin_pbft_sync_ingress(
            &final_chain,
            &[0xc1, 0x80],
            PbftSyncIngressSource {
                payload_id: 42,
                peer_id: [2; 64],
                generation: 0,
            },
            Vec::new(),
        )
        .unwrap();
    assert_eq!(step.action, PbftSyncIngressAction::Malicious);
    assert_eq!(step.source_payload_id, 42);
    assert!(service.sync_ingress.lock().unwrap().is_none());

    drop(final_chain);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn weighted_sync_ingress_pauses_for_slashing_and_accepts_both_executor_reports() {
    for transaction_inserted in [false, true] {
        let (path, storage) = temp_storage(if transaction_inserted {
            "pbft_sync_ingress_slashing_inserted"
        } else {
            "pbft_sync_ingress_slashing_rejected"
        });
        let voter = voter_from_secret(&NODE_SECRET);
        let submitter = [0x77; 20];
        let service_config = config(10);
        let service = PbftService::restore(storage.clone(), service_config).unwrap();
        let final_chain = final_chain_with_vote_validator_and_account(
            storage.clone(),
            voter,
            vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
            5_000,
            submitter,
        );
        let previous_hash = H256::repeat_byte(0x31);
        service
            .pbft_chain_update(previous_hash, H256::zero())
            .unwrap();

        let conflicting = generated_vote_at_period(H256::repeat_byte(0x32), 1);
        let initial = service
            .admit_and_persist_verified_vote_with_final_chain(
                &final_chain,
                &conflicting.vote_rlp,
                PbftVoteAdmissionValidationRequest {
                    strict_vrf: true,
                    committee_size: 1,
                    number_of_proposers: 1,
                    has_preverified_weight: false,
                    preverified_weight: 0,
                },
                PbftVoteEventFactFlags {
                    vote_already_known: false,
                    carries_proposed_block: false,
                    valid_stale_reward_vote: true,
                },
                PbftVoteProgressContext {
                    current_period: 1,
                    current_round: 1,
                    max_future_period_delta: 0,
                    two_t_plus_one_threshold: None,
                    require_proposed_block_sidecar: false,
                    slashing_enabled: true,
                },
                &[],
            )
            .unwrap();
        assert!(initial.validation.accepted);

        let incoming = generated_vote_at_period(previous_hash, 1);
        let (packet_rlp, _) = signed_period_two_sync_packet(
            std::slice::from_ref(&incoming.vote_rlp),
            conflicting.vote_hash,
        );
        let peer = [0x6b; 64];
        let source = PbftSyncIngressSource {
            payload_id: 81,
            peer_id: peer,
            generation: 2,
        };
        let awaiting = service
            .begin_pbft_sync_ingress(
                &final_chain,
                &packet_rlp,
                source,
                vec![SlashingSubmitterIdentity {
                    wallet_index: 0,
                    address: [0; 20],
                    nonce: U256::zero(),
                    balance: U256::from(1_000_000u64),
                }],
            )
            .unwrap();
        assert_eq!(awaiting.action, PbftSyncIngressAction::AwaitingSlashing);
        let effect = awaiting
            .slashing_transaction_effect
            .expect("conflict emits a slashing transaction");
        let stale = service
            .report_pbft_sync_ingress_slashing(
                &final_chain,
                effect.proof_hash,
                transaction_inserted,
                PbftSyncIngressSource {
                    payload_id: 82,
                    ..source
                },
            )
            .unwrap();
        assert_eq!(stale.action, PbftSyncIngressAction::Drop);

        let resumed = service
            .report_pbft_sync_ingress_slashing(
                &final_chain,
                effect.proof_hash,
                transaction_inserted,
                source,
            )
            .unwrap();
        assert_eq!(resumed.action, PbftSyncIngressAction::Malicious);
        assert_eq!(
            resumed.error_code,
            "PBFT_REWARD_VOTES_MISSING_PREFERRED_ROUND"
        );
        assert!(service.sync_ingress.lock().unwrap().is_none());

        drop(final_chain);
        drop(service);
        let _ = std::fs::remove_dir_all(path);
    }
}
