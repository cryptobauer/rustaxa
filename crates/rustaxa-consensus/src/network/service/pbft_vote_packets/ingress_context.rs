//! Builds PBFT vote ingress facts from canonical packet data.

use super::*;

pub(super) fn pbft_vote_ingress_fact(
    inspection: &crate::PbftCanonicalVoteInspection,
) -> PbftVoteIngressFact {
    PbftVoteIngressFact {
        period: inspection.period,
        round: inspection.round,
        step: inspection.step,
        vote_type: inspection.vote_type,
    }
}

pub(super) fn pbft_vote_packet_context<P>(
    request: &NetworkConsensusPacketRequest<P>,
    inspection: &crate::PbftCanonicalVoteInspection,
    vote_rlp: Vec<u8>,
) -> NetworkPbftVoteIngressContext {
    NetworkPbftVoteIngressContext {
        ingress: PbftVoteIngressContext {
            current_period: request.current_period,
            current_round: request.current_round,
            current_step: request.current_step,
            max_future_period_delta: request.max_future_period_delta,
            max_future_round_delta: request.max_future_round_delta,
            max_future_step_delta: request.max_future_step_delta,
            validate_max_round_step: request.validate_max_round_step,
            source_peer_is_voter: request.peer_id == inspection.recovered_public_key,
            can_request_pbft_sync: request.can_request_pbft_sync,
            can_request_next_votes_sync: request.can_request_next_votes_sync,
        },
        transport_lane: request.transport_lane,
        peer_id: request.peer_id,
        peer_pbft_chain_size: request.peer_pbft_chain_size,
        source_payload_id: request.source_payload_id,
        enqueue_admission: true,
        vote_hash: inspection.vote_hash.to_fixed_bytes(),
        vote_rlp,
        pbft_block_rlp: Vec::new(),
        pbft_block_hash: [0; 32],
        pbft_block_period: 0,
    }
}
