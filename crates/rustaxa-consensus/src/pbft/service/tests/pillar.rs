//! Checks pillar restore and FinalChain composition.

use super::*;

#[test]
fn pillar_state_restarts_through_the_same_native_root() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_pillar_restart");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    service.complete_pillar_bootstrap().unwrap();
    let data = CurrentPillarBlockDataDb {
        pillar_block: PillarBlock {
            period: 1,
            state_root: H256::from_low_u64_be(1),
            previous_pillar_block_hash: H256::zero(),
            bridge_root: H256::from_low_u64_be(2),
            epoch: 3.into(),
            validator_vote_count_changes: Vec::new(),
        },
        vote_counts: vec![ValidatorVoteCount {
            address: H160::from_low_u64_be(4),
            vote_count: 5,
        }],
    }
    .encode_rlp();
    service
        .apply_pillar_current_block_data_for_generation(data.clone(), 0)
        .unwrap();
    drop(service);

    let restarted = PbftService::restore(storage, config(1)).unwrap();
    assert!(!restarted.pillar_is_ready());
    assert_eq!(
        restarted
            .load_pillar_startup_bootstrap()
            .unwrap()
            .current_block_data_rlp,
        data
    );

    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn pillar_final_chain_composition_is_owned_by_the_native_root() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_pillar_final_chain");
    let validator = [9; 20];
    let final_chain = final_chain_with_pillar_voters(storage.clone(), &[validator]);
    let service = PbftService::restore(storage, config(1)).unwrap();
    service.complete_pillar_bootstrap().unwrap();

    let threshold = service
        .pillar_consensus_threshold_with_final_chain(&final_chain, 0)
        .unwrap();
    assert!(threshold.available);
    assert!(threshold.threshold > 0);

    let plan = service
        .plan_pillar_block_creation_with_final_chain(
            &final_chain,
            PillarBlockCreationRequest {
                pillar_block_period: 0,
                state_root: H256::repeat_byte(1),
                bridge_root: H256::repeat_byte(2),
                bridge_epoch: H256::zero(),
                first_pillar_block_period: 0,
                pillar_blocks_interval: 10,
            },
        )
        .unwrap();
    assert!(plan.creation.valid);
    assert_eq!(plan.current_vote_counts.len(), 1);
    assert_eq!(plan.current_vote_counts[0].address, validator.into());
    assert!(plan.current_vote_counts[0].vote_count > 0);
    assert_eq!(plan.vote_count_changes.len(), 1);

    let replacement = CurrentPillarBlockDataDb {
        pillar_block: PillarBlock {
            period: 1,
            state_root: H256::repeat_byte(3),
            previous_pillar_block_hash: H256::zero(),
            bridge_root: H256::repeat_byte(4),
            epoch: 0.into(),
            validator_vote_count_changes: Vec::new(),
        },
        vote_counts: Vec::new(),
    }
    .encode_rlp();
    service
        .apply_pillar_current_block_data_for_generation(replacement.clone(), plan.anchor_generation)
        .unwrap();
    let stale = service
        .apply_pillar_current_block_data_for_generation(replacement, plan.anchor_generation)
        .unwrap_err();
    assert!(format!("{stale:#}").contains("PILLAR_BLOCK_CREATION_STALE_ANCHOR"));

    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn pillar_vote_final_chain_composition_is_owned_by_the_native_root() {
    let context = PillarVoteSingleAdmissionContext {
        first_pillar_block_period: 0,
        pillar_blocks_interval: 10,
    };

    let (zero_path, zero_storage) = temp_storage("rustaxa_consensus_pbft_service_pillar_vote_zero");
    let zero_final_chain = final_chain_with_pillar_voters(zero_storage.clone(), &[]);
    let zero_service = PbftService::restore(zero_storage, config(1)).unwrap();
    zero_service.complete_pillar_bootstrap().unwrap();
    let (zero_anchor, zero_anchor_rlp) = pillar_current_data(0);
    zero_service
        .apply_pillar_current_block_data_for_generation(zero_anchor_rlp, 0)
        .unwrap();
    let (zero_vote, _) = signed_pillar_vote([0x71; 32], 1, zero_anchor.hash());
    let zero_plan = zero_service
        .validate_single_pillar_vote_with_final_chain(
            &zero_final_chain,
            zero_vote.encode_rlp(),
            context,
        )
        .unwrap();
    assert_eq!(zero_plan.status, 7);
    assert_eq!(zero_plan.vote_hash, zero_vote.hash(true).0);
    let missing = zero_service
        .pillar()
        .pbft_service_pillar_apply_prepared_single_vote_admission(
            crate::pillar_vote_service::PillarVoteSingleAdmissionApplyInput {
                vote_hash: zero_vote.hash(true).0,
                validator_vote_count: 5,
                has_total_eligible_vote_count: false,
                total_eligible_vote_count: 0,
            },
        )
        .unwrap();
    assert_eq!(missing.status, 11);
    drop(zero_service);
    let _ = std::fs::remove_dir_all(zero_path);

    let (apply_path, apply_storage) =
        temp_storage("rustaxa_consensus_pbft_service_pillar_vote_apply");
    let apply_secret = [0x72; 32];
    let apply_voter = voter_from_secret(&apply_secret);
    let apply_final_chain = final_chain_with_pillar_voters(apply_storage.clone(), &[apply_voter]);
    let apply_service = PbftService::restore(apply_storage, config(1)).unwrap();
    apply_service.complete_pillar_bootstrap().unwrap();
    let (apply_anchor, apply_anchor_rlp) = pillar_current_data(0);
    apply_service
        .apply_pillar_current_block_data_for_generation(apply_anchor_rlp, 0)
        .unwrap();
    let (apply_vote, _) = signed_pillar_vote(apply_secret, 1, apply_anchor.hash());
    let applied = apply_service
        .apply_single_pillar_vote_with_final_chain(
            &apply_final_chain,
            apply_vote.encode_rlp(),
            context,
            false,
        )
        .unwrap();
    assert_eq!(applied.status, 0);
    assert!(applied.accepted);
    assert!(applied.validator_vote_count > 0);
    assert_eq!(applied.voter, apply_voter);
    drop(apply_service);
    let _ = std::fs::remove_dir_all(apply_path);

    let (future_path, future_storage) =
        temp_storage("rustaxa_consensus_pbft_service_pillar_bundle_future");
    let future_secret = [0x73; 32];
    let future_voter = voter_from_secret(&future_secret);
    let future_final_chain =
        final_chain_with_pillar_voters(future_storage.clone(), &[future_voter]);
    let future_service = PbftService::restore(future_storage, config(1)).unwrap();
    future_service.complete_pillar_bootstrap().unwrap();
    let (future_anchor, future_anchor_rlp) = pillar_current_data(41);
    future_service
        .apply_pillar_current_block_data_for_generation(future_anchor_rlp, 0)
        .unwrap();
    let (future_vote, _) = signed_pillar_vote(future_secret, 42, future_anchor.hash());
    // The selected anchor has no validator snapshot at period 41.
    let future_status = 8;
    let validation = future_service
        .validate_single_pillar_vote_with_final_chain(
            &future_final_chain,
            future_vote.encode_rlp(),
            context,
        )
        .unwrap();
    assert_eq!(validation.status, future_status);
    for _ in 0..2 {
        let attempt = future_service
            .apply_single_pillar_vote_with_final_chain(
                &future_final_chain,
                future_vote.encode_rlp(),
                context,
                false,
            )
            .unwrap();
        assert_eq!(attempt.status, future_status);
        assert!(!attempt.accepted && !attempt.duplicate && !attempt.conflict_found);
    }
    let future_plan = future_service
        .apply_pillar_vote_bundle_with_final_chain(
            &future_final_chain,
            vec![PillarVoteRlpPayload {
                vote_rlp: future_vote.encode_rlp(),
            }],
            42,
        )
        .unwrap();
    assert!(future_plan.missing_threshold);
    drop(future_service);
    let _ = std::fs::remove_dir_all(future_path);

    let (bundle_path, bundle_storage) =
        temp_storage("rustaxa_consensus_pbft_service_pillar_bundle_zero");
    let bundle_final_chain = final_chain_with_pillar_voters(bundle_storage.clone(), &[]);
    let bundle_service = PbftService::restore(bundle_storage, config(1)).unwrap();
    bundle_service.complete_pillar_bootstrap().unwrap();
    let (bundle_anchor, bundle_anchor_rlp) = pillar_current_data(0);
    bundle_service
        .apply_pillar_current_block_data_for_generation(bundle_anchor_rlp, 0)
        .unwrap();
    let (bundle_vote, _) = signed_pillar_vote([0x74; 32], 1, bundle_anchor.hash());
    let bundle_hash: [u8; 32] = bundle_vote.hash(true).into();
    let bundle_plan = bundle_service
        .apply_pillar_vote_bundle_with_final_chain(
            &bundle_final_chain,
            vec![PillarVoteRlpPayload {
                vote_rlp: bundle_vote.encode_rlp(),
            }],
            1,
        )
        .unwrap();
    assert_eq!(bundle_plan.status, 5);
    assert_eq!(bundle_plan.first_bad_vote_hash, bundle_hash);
    drop(bundle_service);
    let _ = std::fs::remove_dir_all(bundle_path);
}

#[test]
fn pillar_vote_packet_report_preserves_accepted_packet_bytes() {
    let (path, storage) = temp_storage("pbft_service_pillar_vote_packet_report");
    let secret = [0x72; 32];
    let final_chain =
        final_chain_with_pillar_voters(storage.clone(), &[voter_from_secret(&secret)]);
    let mut configuration = config(1);
    configuration.ficus_activation_period = 1;
    let service = PbftService::restore(storage, configuration).unwrap();
    service.complete_pillar_bootstrap().unwrap();
    let (anchor, anchor_rlp) = pillar_current_data(0);
    service
        .apply_pillar_current_block_data_for_generation(anchor_rlp, 0)
        .unwrap();
    let (vote, _) = signed_pillar_vote(secret, 1, anchor.hash());
    let mut packet = RlpStream::new_list(1);
    packet.append_raw(&vote.encode_rlp(), 1);
    let packet = packet.out();
    let request = crate::NetworkConsensusPacketRequest {
        transport_lane: 6,
        peer_id: [0x71; 64],
        peer_pbft_chain_size: 0,
        source_payload_id: 71,
        packet_rlp: packet.as_ref(),
        current_period: 1,
        current_round: 1,
        current_step: 3,
        max_future_period_delta: 0,
        max_future_round_delta: 0,
        max_future_step_delta: 0,
        validate_max_round_step: false,
        can_request_pbft_sync: false,
        can_request_next_votes_sync: false,
    };
    let network = service.network_service();
    let report = network
        .ingest_pillar_vote_packet(&service, &final_chain, request.clone())
        .unwrap();
    assert_eq!(report.accepted_count, 1, "{report:?}");
    assert_eq!(report.egress_payload_bytes, packet.as_ref());
    let repeated = network
        .ingest_pillar_vote_packet(&service, &final_chain, request)
        .unwrap();
    assert_eq!(repeated.accepted_count, 0);
    assert!(repeated.egress_payload_bytes.is_empty());

    drop(network);
    drop(service);
    drop(final_chain);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn startup_restores_own_pillar_vote_outside_live_anchor() -> Result<()> {
    use crate::consensus_application_startup::{
        StartupPersistedPillarVote, apply_startup_persisted_pillar_vote,
    };

    let (path, storage) = temp_storage("pillar_restore_outside_live_anchor");
    let service = PbftService::restore(storage.clone(), config(1))?;
    service.complete_pillar_bootstrap()?;
    let (anchor, anchor_rlp) = pillar_current_data(0);
    service.apply_pillar_current_block_data_for_generation(anchor_rlp, 0)?;
    let block_hash = H256::from_low_u64_be(0xbad);
    assert_ne!(anchor.hash(), block_hash);
    let (vote, voter) = signed_pillar_vote([0x73; 32], 1, block_hash);
    service.apply_own_pillar_vote(vote.encode_rlp())?;
    drop(service);

    let restored = PbftService::restore(storage, config(1))?;
    let persisted = StartupPersistedPillarVote {
        vote_rlp: restored.own_pillar_block_vote()?,
        period: 1,
        dpos_period: 0,
        voter,
    };
    apply_startup_persisted_pillar_vote(&persisted, 1, 1, &restored)?;
    restored.complete_pillar_bootstrap()?;
    let lookup = restored.pillar_verified_vote_payloads(1, &block_hash.0, false)?;
    assert_eq!(lookup.votes.len(), 1);
    assert_eq!(lookup.votes[0].vote_hash, vote.hash(true).0);
    drop(restored);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn pillar_recovery_requires_the_scheduled_period_and_current_hash() -> Result<()> {
    use crate::pbft::application_finalization::{CertifiedPillarVotes, certified_pillar_votes};
    let path = tempfile::tempdir()?;
    let storage = Arc::new(Storage::new(Config::new(path.path().to_owned()))?);
    let service = PbftService::restore(storage, config(1))?;
    service.complete_pillar_bootstrap()?;
    let (anchor, data) = pillar_current_data(10);
    service.apply_pillar_current_block_data_for_generation(data, 0)?;

    let block_with_reference = |hash: H256| {
        let mut extra = rlp::RlpStream::new_list(6);
        for _ in 0..5 {
            extra.append_empty_data();
        }
        extra.append(&hash);
        let mut block = rlp::RlpStream::new_list(9);
        for _ in 0..7 {
            block.append_empty_data();
        }
        block.append(&extra.out().to_vec());
        block.append_empty_data();
        block.out()
    };
    let correct = block_with_reference(anchor.hash());
    let reference = rlp::Rlp::new(&correct);
    assert!(matches!(certified_pillar_votes(&service, &reference, 11)?,
        CertifiedPillarVotes::Missing { period: 11, hash } if hash == anchor.hash().0));
    for period in [1, 10, 12, 21] {
        assert!(certified_pillar_votes(&service, &reference, period).is_err());
    }
    let wrong = block_with_reference(H256::repeat_byte(7));
    assert!(certified_pillar_votes(&service, &rlp::Rlp::new(&wrong), 11).is_err());
    Ok(())
}
