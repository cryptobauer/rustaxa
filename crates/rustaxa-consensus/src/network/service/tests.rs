//! Shared PBFT test setup and behavior checks.

mod proposed_blocks;
mod sync_packets;
mod vote_packets;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use proposed_blocks::signed_pbft_block;
mod dag_packets;
mod effects;
mod next_votes;
mod peers;
mod pillar_egress;
mod pillar_ingress;
mod status;
mod sync_lifecycle;
mod transaction_packets;
mod vote_admission;
mod vote_effects;
mod vote_egress;

use super::*;

use crate::pbft_vote_generation::{PbftVoteGenerationInput, generate_pbft_vote};

use crate::verified_votes::PbftVoteType;

use k256::ecdsa::SigningKey;

use rlp::Rlp;

use rustaxa_types::PillarVote;

use rustaxa_vdf::vrf;

use tiny_keccak::{Hasher, Keccak};

const TEST_VRF_SECRET: [u8; 64] = [
    0x90, 0xf5, 0x9a, 0x7e, 0xe7, 0xa3, 0x92, 0xc8, 0x11, 0xc5, 0xd2, 0x99, 0xb5, 0x57, 0xa4, 0xe0,
    0x9e, 0x61, 0x0d, 0xe7, 0xd1, 0x09, 0xd6, 0xb3, 0xfc, 0xb1, 0x9a, 0xb8, 0xd5, 0x1c, 0x9a, 0x0d,
    0x93, 0x1f, 0x5e, 0x7d, 0xb0, 0x7c, 0x99, 0x69, 0xe4, 0x38, 0xdb, 0x7e, 0x28, 0x7e, 0xab, 0xba,
    0xac, 0xa4, 0x9c, 0xa4, 0x14, 0xf5, 0xf3, 0xa4, 0x02, 0xea, 0x69, 0x97, 0xad, 0xe4, 0x00, 0x81,
];

fn peer(byte: u8) -> [u8; 64] {
    [byte; 64]
}

const fn vote_fact(
    period: u64,
    round: u64,
    step: u64,
    vote_type: PbftVoteType,
) -> PbftVoteIngressFact {
    PbftVoteIngressFact {
        period,
        round,
        step,
        vote_type,
    }
}

const fn status_sync_facts() -> NetworkStatusSyncFacts {
    NetworkStatusSyncFacts {
        local_pbft_syncing: false,
        local_pbft_synced_period: 10,
        local_pbft_period: 11,
        local_pbft_round: 2,
        peer_pbft_chain_size: 10,
        peer_pbft_period: 11,
        peer_pbft_round: 2,
        peer_dag_synced: true,
        peer_last_status_pbft_chain_size: 9,
    }
}

fn initial_status_facts() -> NetworkInitialStatusFacts {
    NetworkInitialStatusFacts {
        local_chain_id: 7,
        peer_chain_id: 7,
        expected_genesis_hash: hash(1),
        peer_genesis_hash: hash(1),
        local_pbft_synced_period: 10,
        peer_pbft_chain_size: 12,
        peer_is_light_node: false,
        peer_light_node_history: 0,
    }
}

fn sync_candidate(byte: u8, pbft_chain_size: u64, dag_level: u64) -> NetworkPbftSyncPeerCandidate {
    NetworkPbftSyncPeerCandidate {
        peer_id: peer(byte),
        pbft_chain_size,
        dag_level,
        is_light_node: false,
        light_node_history: 0,
        peer_dag_synced: false,
        peer_dag_syncing: false,
        dag_sync_allowed: true,
    }
}

fn vote_context() -> NetworkPbftVoteIngressContext {
    NetworkPbftVoteIngressContext {
        ingress: PbftVoteIngressContext {
            current_period: 10,
            current_round: 3,
            current_step: 2,
            max_future_period_delta: 2,
            max_future_round_delta: 2,
            max_future_step_delta: 2,
            validate_max_round_step: true,
            source_peer_is_voter: true,
            can_request_pbft_sync: true,
            can_request_next_votes_sync: true,
        },
        transport_lane: 6,
        peer_id: peer(7),
        peer_pbft_chain_size: 11,
        source_payload_id: 99,
        enqueue_admission: false,
        vote_hash: [0; 32],
        vote_rlp: Vec::new(),
        pbft_block_rlp: Vec::new(),
        pbft_block_hash: [0; 32],
        pbft_block_period: 0,
    }
}

fn pillar_vote_context() -> NetworkPillarVoteIngressContext {
    NetworkPillarVoteIngressContext {
        transport_lane: 6,
        peer_id: peer(8),
        source_payload_id: 101,
    }
}

fn signed_pillar_vote(seed: u8, period: u64, block_hash: u64) -> PillarVote {
    let signing_key = SigningKey::from_slice(&[seed; 32]).unwrap();
    let mut vote = PillarVote {
        period,
        block_hash: H256::from_low_u64_be(block_hash),
        signature: [0; 65],
    };
    let (signature, recovery_id) = signing_key
        .sign_prehash(vote.hash(false).as_bytes())
        .unwrap();
    vote.signature[..64].copy_from_slice(&signature.to_bytes());
    vote.signature[64] = recovery_id.to_byte();
    vote
}

fn pillar_admission(
    vote_rlp: &[u8],
    accepted: bool,
    duplicate: bool,
) -> PillarVoteSingleAdmissionWithFinalChainPlan {
    let inspection = inspect_pillar_vote_from_rlp(vote_rlp).unwrap();
    PillarVoteSingleAdmissionWithFinalChainPlan {
        status: 0,
        accepted,
        duplicate,
        conflict_found: false,
        conflicting_vote_hash: [0; 32],
        block_weight: u64::from(accepted),
        validator_vote_count: u64::from(accepted),
        period: inspection.period,
        vote_hash: inspection.vote_hash.to_fixed_bytes(),
        voter: inspection.voter.to_fixed_bytes(),
    }
}

fn pillar_request(period: u64, block_hash: H256) -> NetworkGetPillarVotesBundlePacketRequest {
    NetworkGetPillarVotesBundlePacketRequest {
        transport_lane: 6,
        peer_id: peer(8),
        source_payload_id: 102,
        packet_rlp: encode_get_pillar_votes_bundle_packet(period, block_hash.into()),
    }
}

fn pillar_record(vote: &PillarVote) -> PillarVoteRecord {
    PillarVoteRecord {
        vote_hash: vote.hash(true).into(),
        weight: 0,
        vote_rlp: vote.encode_rlp(),
    }
}

fn hash(byte: u8) -> [u8; 32] {
    [byte; 32]
}

fn next_votes_request() -> NetworkPbftNextVotesBundleRequest {
    NetworkPbftNextVotesBundleRequest {
        transport_lane: 6,
        peer_id: peer(7),
        peer_period: 10,
        peer_round: 2,
        source_payload_id: 99,
    }
}

fn optimized_bundle(
    block_hash: [u8; 32],
    period: u64,
    round: u64,
    vote_count: usize,
    marker: u8,
) -> Vec<u8> {
    let node_secret = [marker; 32];
    let signing_key = SigningKey::from_slice(&node_secret).unwrap();
    let public_key = signing_key.verifying_key().to_sec1_point(false);
    let mut digest = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&public_key.as_bytes()[1..]);
    hasher.finalize(&mut digest);
    let generated = generate_pbft_vote(PbftVoteGenerationInput {
        block_hash: H256::from(block_hash),
        vote_type: PbftVoteType::Next,
        period,
        round,
        step: 4,
        node_secret,
        vrf_secret: TEST_VRF_SECRET,
        expected_voter: ethereum_types::H160::from_slice(&digest[12..]),
        expected_vrf_public_key: vrf::public_key_from_secret(&TEST_VRF_SECRET).unwrap(),
    })
    .unwrap();
    let vote = Rlp::new(&generated.vote_rlp);
    let sortition_rlp: Vec<u8> = vote.val_at(1).unwrap();
    let proof: Vec<u8> = Rlp::new(&sortition_rlp).val_at(3).unwrap();
    let signature: Vec<u8> = vote.val_at(2).unwrap();
    let mut optimized_vote = RlpStream::new_list(2);
    optimized_vote.append(&proof);
    optimized_vote.append(&signature);
    let optimized_vote = optimized_vote.out().to_vec();

    let mut stream = RlpStream::new_list(5);
    stream.append(&H256::from(block_hash));
    stream.append(&period);
    stream.append(&round);
    stream.append(&4_u64);
    stream.begin_list(vote_count);
    for _ in 0..vote_count {
        stream.append_raw(&optimized_vote, 1);
    }
    stream.out().to_vec()
}

fn structurally_valid_unrecoverable_bundle(block_hash: H256, period: u64) -> Vec<u8> {
    let mut optimized_vote = RlpStream::new_list(2);
    optimized_vote.append(&[0x41_u8; 80].as_slice());
    optimized_vote.append(&[0_u8; 65].as_slice());
    let mut bundle = RlpStream::new_list(5);
    bundle.append(&block_hash);
    bundle.append(&period);
    bundle.append(&0_u64);
    bundle.append(&3_u64);
    bundle.begin_list(1);
    bundle.append_raw(&optimized_vote.out(), 1);
    bundle.out().to_vec()
}

fn signed_pbft_sync_block(period: u64, order_hash: H256) -> Vec<u8> {
    fn append_fields(stream: &mut RlpStream, period: u64, order_hash: H256) {
        stream.append(&H256::zero());
        stream.append(&H256::zero());
        stream.append(&order_hash);
        stream.append(&H256::zero());
        stream.append(&period);
        stream.append(&7_u64);
        stream.begin_list(0);
    }

    let signing_key = SigningKey::from_slice(&[0x6a; 32]).unwrap();
    let mut unsigned = RlpStream::new_list(7);
    append_fields(&mut unsigned, period, order_hash);
    let mut digest = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&unsigned.out());
    hasher.finalize(&mut digest);
    let (signature, recovery_id) = signing_key.sign_prehash(&digest).unwrap();
    let mut signature = signature.to_bytes().to_vec();
    signature.push(recovery_id.to_byte());

    let mut block = RlpStream::new_list(8);
    append_fields(&mut block, period, order_hash);
    block.append(&signature);
    block.out().to_vec()
}

fn decoded_pbft_sync_packet(
    period: u64,
    order_hash: H256,
    previous_cert_bundle: Option<&[u8]>,
    current_cert_bundle: Option<&[u8]>,
) -> DecodedPbftSyncPacketPrecheck {
    let block = signed_pbft_sync_block(period, order_hash);
    let mut period_data = RlpStream::new_list(4);
    period_data.append_raw(&block, 1);
    if let Some(bundle) = previous_cert_bundle {
        period_data.append_raw(bundle, 1);
    } else {
        period_data.append_empty_data();
    }
    period_data.append_empty_data();
    period_data.begin_list(0);

    let mut packet = RlpStream::new_list(3);
    packet.append(&true);
    packet.append_raw(&period_data.out(), 1);
    if let Some(bundle) = current_cert_bundle {
        packet.append_raw(bundle, 1);
    } else {
        packet.append(&0_u8);
    }
    decode_pbft_sync_packet_precheck(&packet.out()).unwrap()
}

fn classify_test_pbft_sync_packet(
    packet: DecodedPbftSyncPacketPrecheck,
    block_in_chain: bool,
    syncing_period: u64,
    last_block_hash: H256,
    ficus_activation_period: u64,
) -> NetworkIngressDecision {
    classify_pbft_sync_packet_precheck(
        packet,
        77,
        block_in_chain,
        syncing_period,
        last_block_hash,
        ficus_activation_period,
        10,
    )
}

fn effect_result(effect: &NetworkEffect, status: u8) -> NetworkEffectResult {
    NetworkEffectResult {
        effect_id: effect.effect_id,
        kind: effect.kind,
        peer_id: effect.peer_id,
        packet_kind: effect.packet_kind,
        object_kind: effect.object_kind,
        object_hash: effect.object_hash,
        status,
        diagnostic: String::new(),
        admission_accepted: false,
        admission_already_present: false,
        admission_mark_vote_known: false,
        admission_gossip_vote: false,
        admission_report_slashing: false,
    }
}

fn canonical_bundle_vote(secret_byte: u8) -> PbftVotePayloadRecord {
    let node_secret = [secret_byte; 32];
    let vrf_secret = TEST_VRF_SECRET;
    let signing_key = SigningKey::from_slice(&node_secret).unwrap();
    let public_key = signing_key.verifying_key().to_sec1_point(false);
    let mut digest = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&public_key.as_bytes()[1..]);
    hasher.finalize(&mut digest);
    let generated = generate_pbft_vote(PbftVoteGenerationInput {
        block_hash: H256::from(hash(0xA4)),
        vote_type: PbftVoteType::Soft,
        period: 10,
        round: 3,
        step: 2,
        node_secret,
        vrf_secret,
        expected_voter: ethereum_types::H160::from_slice(&digest[12..]),
        expected_vrf_public_key: vrf::public_key_from_secret(&vrf_secret).unwrap(),
    })
    .unwrap();
    let inspection = inspect_canonical_pbft_vote(&generated.vote_rlp).unwrap();
    PbftVotePayloadRecord {
        hash: inspection.vote_hash,
        vote_rlp: generated.vote_rlp,
    }
}

fn bundle_context(vote: &PbftVotePayloadRecord) -> NetworkPbftVoteIngressContext {
    let mut context = vote_context();
    context.enqueue_admission = true;
    context.source_payload_id = 41;
    context.peer_id = peer(9);
    context.vote_hash = vote.hash.into();
    context.vote_rlp = vote.vote_rlp.clone();
    context
}
