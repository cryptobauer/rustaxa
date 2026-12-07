//! Checks strict PBFT vote ingress and source effects.

use super::*;
use crate::pbft_vote_validation::InspectedPbftVoteInput;

#[test]
fn duplicate_vote_can_publish_a_sidecar_and_marks_the_current_source() -> Result<()> {
    use crate::NetworkConsensusPacketRequest;
    use crate::network_api::{
        NETWORK_EFFECT_KIND_MARK_PEER_KNOWN, NETWORK_OBJECT_KIND_PBFT_BLOCK,
        NETWORK_OBJECT_KIND_PBFT_VOTE,
    };

    let (_, storage) = temp_storage("pbft_vote_duplicate_sidecar");
    let mut policy = config(0);
    policy.number_of_proposers = 5;
    let service = PbftService::restore_with_deferred_manager_step(storage.clone(), policy)?;
    let chain = final_chain_with_vote_validator(
        storage,
        voter_from_secret(&NODE_SECRET),
        vrf::public_key_from_secret(&VRF_SECRET)?,
        5_000,
    );
    let network = service.network_service();
    let (block, link) = proposed_admission_block_rlp(1, H256::zero(), H256::zero());
    let vote = generate_pbft_vote(PbftVoteGenerationInput {
        block_hash: link.block_hash,
        ..vote_input(PbftVoteType::Propose, 1, NODE_SECRET, 1)
    })?;
    let inspection = inspect_canonical_pbft_vote(&vote.vote_rlp)?;
    let mut bare = RlpStream::new_list(2);
    bare.append_raw(&vote.vote_rlp, 1);
    bare.append_empty_data();
    let bare = bare.out();

    let request = NetworkConsensusPacketRequest {
        transport_lane: 6,
        peer_id: inspection.recovered_public_key,
        peer_pbft_chain_size: 0,
        source_payload_id: 101,
        packet_rlp: bare.as_ref(),
        current_period: 1,
        current_round: 1,
        current_step: 1,
        max_future_period_delta: 2,
        max_future_round_delta: 2,
        max_future_step_delta: 2,
        validate_max_round_step: true,
        can_request_pbft_sync: false,
        can_request_next_votes_sync: false,
    };
    let report = network.ingest_pbft_vote_packet(&service, &chain, request.clone(), &[])?;
    assert_eq!(report.accepted_count, 1);
    assert_eq!(report.egress_payload_bytes, bare.as_ref());
    assert!(service.proposed_block(1, link.block_hash).is_none());
    let effects = network.drain_work(6, 10)?.effects;
    let [vote_known] = effects.as_slice() else {
        panic!("expected one source vote effect: {effects:?}")
    };
    assert_eq!(vote_known.kind, NETWORK_EFFECT_KIND_MARK_PEER_KNOWN);
    assert_eq!(vote_known.object_kind, NETWORK_OBJECT_KIND_PBFT_VOTE);
    assert_eq!(vote_known.object_hash, inspection.vote_hash.0);
    assert_eq!(vote_known.peer_id, request.peer_id);
    assert_eq!(vote_known.source_payload_id, request.source_payload_id);

    let packet_with_block = |block: &[u8]| {
        let mut packet = RlpStream::new_list(2);
        packet.append_raw(&vote.vote_rlp, 1);
        packet.begin_list(2);
        packet.append_raw(block, 1);
        packet.append(&9_u64);
        packet.out()
    };
    let (wrong_block, _) = proposed_admission_block_rlp(1, H256::repeat_byte(9), H256::zero());
    let mismatched = packet_with_block(&wrong_block);
    let mut relay = NetworkConsensusPacketRequest {
        peer_id: [0x51; 64],
        source_payload_id: 102,
        packet_rlp: mismatched.as_ref(),
        ..request
    };
    let error = network
        .ingest_pbft_vote_packet(&service, &chain, relay.clone(), &[])
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "NETWORK_PBFT_VOTE_PACKET_PROPOSED_BLOCK_MISMATCH"
    );
    assert!(network.drain_work(6, 10)?.effects.is_empty());
    assert!(service.proposed_block(1, link.block_hash).is_none());

    let attached = packet_with_block(&block);
    relay.packet_rlp = attached.as_ref();
    let report = network.ingest_pbft_vote_packet(&service, &chain, relay.clone(), &[])?;
    assert_eq!(report.duplicate_count, 1);
    assert_eq!(report.peer_pbft_chain_size, Some(9));
    assert!(report.egress_payload_bytes.is_empty());
    assert_eq!(
        service
            .proposed_block(1, link.block_hash)
            .unwrap()
            .block_rlp,
        block
    );
    let effects = network.drain_work(6, 10)?.effects;
    let [block_known, vote_known] = effects.as_slice() else {
        panic!("expected source block and vote effects: {effects:?}")
    };
    assert_eq!(block_known.object_kind, NETWORK_OBJECT_KIND_PBFT_BLOCK);
    assert_eq!(block_known.object_hash, link.block_hash.0);
    assert_eq!(vote_known.object_kind, NETWORK_OBJECT_KIND_PBFT_VOTE);
    assert_eq!(vote_known.object_hash, inspection.vote_hash.0);
    for effect in &effects {
        assert_eq!(effect.kind, NETWORK_EFFECT_KIND_MARK_PEER_KNOWN);
        assert_eq!(effect.peer_id, relay.peer_id);
        assert_eq!(effect.source_payload_id, relay.source_payload_id);
    }

    for invalid_vote in [
        &[0xc0][..],
        invalid_signature_vote(link.block_hash, 1).as_slice(),
    ] {
        let mut packet = RlpStream::new_list(2);
        packet.append_raw(invalid_vote, 1);
        packet.append_empty_data();
        let packet = packet.out();
        let error = network
            .ingest_pbft_vote_packet(
                &service,
                &chain,
                NetworkConsensusPacketRequest {
                    packet_rlp: packet.as_ref(),
                    ..relay.clone()
                },
                &[],
            )
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "NETWORK_PBFT_VOTE_PACKET_INVALID_SIGNATURE"
        );
        assert!(network.drain_work(6, 10)?.effects.is_empty());
    }

    relay.current_round = 2;
    let report = network.ingest_pbft_vote_packet(&service, &chain, relay, &[])?;
    assert_eq!(report.rejected_count, 1);
    assert_eq!(report.error_code, "PBFT_VOTE_INGRESS_IRRELEVANT");
    assert!(report.egress_payload_bytes.is_empty());
    assert!(network.drain_work(6, 10)?.effects.is_empty());
    Ok(())
}

#[test]
fn strict_network_admission_checks_the_current_vrf_key_for_a_repeated_proof() -> Result<()> {
    let (_, storage) = temp_storage("pbft_vote_repeated_proof_key");
    let mut policy = config(0);
    policy.committee_size = 10;
    let service = PbftService::restore_with_deferred_manager_step(storage.clone(), policy)?;
    let correct_key = vrf::public_key_from_secret(&VRF_SECRET)?;
    let (other_key, _) = vrf::keypair_from_seed(&[0x21; 32])?;
    let chain = final_chain_with_vote_validators_and_delay(
        storage,
        &[
            (voter_from_secret(&NODE_SECRET), correct_key, 5_000),
            (voter_from_secret(&NODE_SECRET_TWO), other_key, 5_000),
        ],
        0,
    );

    let first = generate_pbft_vote(vote_input(PbftVoteType::Cert, 3, NODE_SECRET, 1))?;
    let second = generate_pbft_vote(vote_input(PbftVoteType::Cert, 3, NODE_SECRET_TWO, 1))?;
    let first_identity = inspect_canonical_pbft_vote(&first.vote_rlp)?;
    let second_identity = inspect_canonical_pbft_vote(&second.vote_rlp)?;
    assert_eq!(first_identity.vrf_proof, second_identity.vrf_proof);
    assert_ne!(
        first_identity.recovered_voter,
        second_identity.recovered_voter
    );

    let first_input = InspectedPbftVoteInput::from_rlp(&first.vote_rlp);
    let second_input = InspectedPbftVoteInput::from_rlp(&second.vote_rlp);
    let accepted = service.admit_network_inspected_vote(&chain, &first_input, &[])?;
    assert!(accepted.transport_facts().accepted);
    let rejected = service.admit_network_inspected_vote(&chain, &second_input, &[])?;
    assert_eq!(
        rejected.validation.status,
        PbftVoteValidationStatus::InvalidVrfProof
    );
    assert_eq!(
        rejected.transport_facts(),
        PbftVoteAdmissionFacts::default()
    );
    assert!(rejected.transaction.outcome.replay.inserted);
    Ok(())
}

#[test]
fn strict_network_vrf_cache_preserves_conflicts_and_slashing() -> Result<()> {
    let run = |use_cache: bool,
               reuse_inspection: bool|
     -> Result<[PbftVoteAdmissionWithSlashingResult; 3]> {
        let (_, storage) = temp_storage("pbft_vote_cached_proof_conflict");
        let mut policy = config(0);
        policy.committee_size = 5;
        let mut service = PbftService::restore_with_deferred_manager_step(storage.clone(), policy)?;
        if !use_cache {
            service.strict_network_vrf_cache = None;
        }
        let voter = voter_from_secret(&NODE_SECRET);
        let account = [0x78; 20];
        let chain = final_chain_with_vote_validator_and_account(
            storage,
            voter,
            vrf::public_key_from_secret(&VRF_SECRET)?,
            5_000,
            account,
        );
        let submitters = [SlashingSubmitterIdentity {
            wallet_index: 0,
            address: account,
            nonce: U256::zero(),
            balance: U256::from(1_000_000u64),
        }];
        let input = vote_input(PbftVoteType::Cert, 3, NODE_SECRET, 1);
        let accepted = generate_pbft_vote(input.clone())?;
        let conflict = generate_pbft_vote(PbftVoteGenerationInput {
            block_hash: H256::repeat_byte(0x92),
            ..input
        })?;
        let admit = |vote_rlp: &[u8]| {
            if reuse_inspection {
                let input = InspectedPbftVoteInput::from_rlp(vote_rlp);
                service.admit_network_inspected_vote(&chain, &input, &submitters)
            } else {
                service.admit_network_verified_vote(&chain, vote_rlp, &submitters)
            }
        };
        let first = admit(&accepted.vote_rlp)?;
        assert!(first.transport_facts().accepted);
        let duplicate = admit(&accepted.vote_rlp)?;
        assert!(duplicate.transport_facts().already_present);
        let outcome = admit(&conflict.vote_rlp)?;
        assert!(outcome.transport_facts().report_slashing);
        assert!(outcome.slashing_transaction_effect.is_some());
        Ok([first, duplicate, outcome])
    };

    let baseline = run(false, false)?;
    assert_eq!(run(true, false)?, baseline);
    assert_eq!(run(true, true)?, baseline);
    Ok(())
}
