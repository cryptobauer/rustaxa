//! Validates next-vote queries and sends bounded, ordered bundles.

use super::*;

/// A get-next-votes request carries a different PBFT period.
pub const NETWORK_INGRESS_STATUS_NEXT_VOTES_PERIOD_MISMATCH: u8 = 1;

/// Local PBFT round one has no previous-round next-vote family.
pub const NETWORK_INGRESS_STATUS_NEXT_VOTES_NO_PREVIOUS_ROUND: u8 = 2;

/// The requester claims a PBFT round ahead of the local snapshot.
pub const NETWORK_INGRESS_STATUS_NEXT_VOTES_PEER_ROUND_AHEAD: u8 = 3;

const ERROR_NEXT_VOTES_PERIOD_MISMATCH: &str = "NETWORK_NEXT_VOTES_PERIOD_MISMATCH";

const ERROR_NEXT_VOTES_NO_PREVIOUS_ROUND: &str = "NETWORK_NEXT_VOTES_NO_PREVIOUS_ROUND";

const ERROR_NEXT_VOTES_PEER_ROUND_AHEAD: &str = "NETWORK_NEXT_VOTES_PEER_ROUND_AHEAD";

pub(super) const ERROR_NEXT_VOTES_LOOKUP_FAILED: &str = "NETWORK_NEXT_VOTES_LOCAL_LOOKUP_FAILED";

const ERROR_NEXT_VOTES_INVALID_NATIVE_RESULT: &str = "NETWORK_NEXT_VOTES_INVALID_NATIVE_RESULT";

/// Scalar request facts for PBFT next-vote bundle egress.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftNextVotesBundleRequest {
    /// Tarcap version/lane that owns physical packet sends.
    pub transport_lane: u32,
    /// Peer that requested previous-round next votes.
    pub peer_id: [u8; 64],
    /// Peer period carried by the request packet.
    pub peer_period: u64,
    /// Peer round carried by the request packet.
    pub peer_round: u64,
    /// Optional network-owned packet identity for effect correlation.
    pub source_payload_id: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct NextVotesNetworkChunk {
    pub(super) vote_hashes: Vec<[u8; 32]>,
    pub(super) payload_bytes: Vec<u8>,
}

/// Get-next-votes ingress with borrowed packet bytes and exact transport identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftNextVotesBundlePacketRequest<'a> {
    /// Tarcap version that owns physical sends.
    pub transport_lane: u32,
    /// Peer that sent the request.
    pub peer_id: [u8; 64],
    /// Packet identity used to correlate resulting effects.
    pub source_payload_id: u64,
    /// Encoded request bytes. Ingress checks the canonical RLP form.
    pub packet_rlp: &'a [u8],
}

pub(super) fn next_votes_request_rejection(
    request: &NetworkPbftNextVotesBundleRequest,
    current_period: u64,
    current_round: u64,
) -> Option<NetworkIngressDecision> {
    let (status, error_code) = if current_period != request.peer_period {
        (
            NETWORK_INGRESS_STATUS_NEXT_VOTES_PERIOD_MISMATCH,
            ERROR_NEXT_VOTES_PERIOD_MISMATCH,
        )
    } else if current_round <= 1 {
        (
            NETWORK_INGRESS_STATUS_NEXT_VOTES_NO_PREVIOUS_ROUND,
            ERROR_NEXT_VOTES_NO_PREVIOUS_ROUND,
        )
    } else if current_round < request.peer_round {
        (
            NETWORK_INGRESS_STATUS_NEXT_VOTES_PEER_ROUND_AHEAD,
            ERROR_NEXT_VOTES_PEER_ROUND_AHEAD,
        )
    } else {
        return None;
    };
    Some(NetworkIngressDecision {
        payload_id: request.source_payload_id,
        payload_accepted: request.source_payload_id != 0,
        routed: true,
        status,
        error_code: error_code.to_owned(),
        queued_effect_count: 0,
        application_effect_id: 0,
    })
}

pub(super) fn validate_next_votes_payloads(
    payloads: PbftNextVotesBundleEgressPayloads,
    period: u64,
    round: u64,
) -> Result<Vec<NextVotesNetworkChunk>> {
    let next =
        validate_and_chunk_next_votes_bundle(&payloads.next_votes_bundle_rlp, period, round, false)
            .ok_or_else(|| anyhow!("NETWORK_NEXT_VOTES_NATIVE_PAYLOAD_INVALID"))?;
    let next_null = validate_and_chunk_next_votes_bundle(
        &payloads.next_null_votes_bundle_rlp,
        period,
        round,
        true,
    )
    .ok_or_else(|| anyhow!("NETWORK_NEXT_NULL_VOTES_NATIVE_PAYLOAD_INVALID"))?;
    Ok(next.into_iter().chain(next_null).collect())
}

fn validate_and_chunk_next_votes_bundle(
    payload: &[u8],
    expected_period: u64,
    expected_round: u64,
    expect_null_block: bool,
) -> Option<Vec<NextVotesNetworkChunk>> {
    if payload.is_empty() {
        return Some(Vec::new());
    }
    let bundle = Rlp::new(payload);
    if !bundle.is_list() || bundle.item_count().ok()? != 5 {
        return None;
    }
    let block_hash: H256 = bundle.val_at(0).ok()?;
    let period: u64 = bundle.val_at(1).ok()?;
    let round: u64 = bundle.val_at(2).ok()?;
    let step: u64 = bundle.val_at(3).ok()?;
    if period != expected_period
        || round != expected_round
        || block_hash.is_zero() != expect_null_block
    {
        return None;
    }
    let votes = bundle.at(4).ok()?;
    if !votes.is_list() {
        return None;
    }
    let vote_count = votes.item_count().ok()?;
    if vote_count == 0 {
        return None;
    }
    let mut raw_votes = Vec::with_capacity(vote_count);
    for index in 0..vote_count {
        let vote = votes.at(index).ok()?;
        if !vote.is_list() || vote.item_count().ok()? != 2 {
            return None;
        }
        let proof = vote.at(0).ok()?.data().ok()?;
        let signature = vote.at(1).ok()?.data().ok()?;
        if proof.len() != 80 || signature.len() != 65 {
            return None;
        }
        let mut sortition = RlpStream::new_list(4);
        sortition.append(&period);
        sortition.append(&round);
        sortition.append(&step);
        sortition.append(&proof);
        let sortition = sortition.out().to_vec();
        let mut canonical_vote = RlpStream::new_list(3);
        canonical_vote.append(&block_hash);
        canonical_vote.append(&sortition);
        canonical_vote.append(&signature);
        let inspection = inspect_canonical_pbft_vote(&canonical_vote.out()).ok()?;
        if !inspection.signature_valid
            || inspection.block_hash != block_hash
            || inspection.period != period
            || inspection.round != round
            || inspection.step != step
            || inspection.vote_type != rustaxa_pbft_voting::PbftVoteType::Next
        {
            return None;
        }
        raw_votes.push((vote.as_raw(), inspection.vote_hash.to_fixed_bytes()));
    }

    Some(
        raw_votes
            .chunks(MAX_VOTES_PER_BUNDLE_PACKET)
            .map(|chunk| {
                let mut stream = RlpStream::new_list(5);
                stream.append(&block_hash);
                stream.append(&period);
                stream.append(&round);
                stream.append(&step);
                stream.begin_list(chunk.len());
                for (vote, _) in chunk {
                    stream.append_raw(vote, 1);
                }
                NextVotesNetworkChunk {
                    vote_hashes: chunk.iter().map(|(_, hash)| *hash).collect(),
                    payload_bytes: stream.out().to_vec(),
                }
            })
            .collect(),
    )
}

pub(super) fn encode_get_next_votes_packet(period: u64, round: u64) -> Vec<u8> {
    let mut stream = RlpStream::new_list(2);
    stream.append(&period);
    stream.append(&round);
    stream.out().to_vec()
}

pub(super) fn decode_get_next_votes_packet(bytes: &[u8]) -> Result<(u64, u64)> {
    let rlp = Rlp::new(bytes);
    ensure!(
        rlp.item_count()? == 2,
        "NETWORK_GET_NEXT_VOTES_INVALID_FIELD_COUNT"
    );
    let period = rlp.val_at(0)?;
    let round = rlp.val_at(1)?;
    ensure!(
        encode_get_next_votes_packet(period, round) == bytes,
        "NETWORK_GET_NEXT_VOTES_NON_CANONICAL_RLP"
    );
    Ok((period, round))
}

impl ConsensusNetworkService {
    /// Serves one eligible previous-round next-vote request directly.
    ///
    /// Eligibility is resolved without a lock. The verified-vote sibling then
    /// returns both complete bundle families in one sibling lock epoch. Rust
    /// validates and chunks those canonical payloads before acquiring the
    /// network lock to append ordered send effects. Missing families and an
    /// empty pair succeeds with no effects; local lookup or payload-invariant
    /// failures return typed zero-effect decisions. Lock poisoning propagates.
    pub fn ingest_pbft_next_votes_bundle_request(
        &self,
        request: NetworkPbftNextVotesBundleRequest,
    ) -> Result<NetworkIngressDecision> {
        let manager_snapshot = self.manager.lock().state.snapshot();
        let current_period = manager_snapshot.period;
        let current_round = manager_snapshot.round;
        if let Some(decision) =
            next_votes_request_rejection(&request, current_period, current_round)
        {
            return Ok(decision);
        }
        let period = current_period;
        let round = current_round - 1;
        let payloads = match self
            .verified_votes
            .verified_votes_build_next_votes_bundle_egress(period, round)
        {
            Ok(payloads) => payloads,
            Err(error) if native_lock_poisoned(&error) => return Err(error),
            Err(_) => {
                return Ok(local_network_decision(
                    request.source_payload_id,
                    NETWORK_INGRESS_STATUS_LOCAL_LOOKUP_FAILED,
                    ERROR_NEXT_VOTES_LOOKUP_FAILED,
                ));
            }
        };
        let chunks = match validate_next_votes_payloads(payloads, period, round) {
            Ok(chunks) => chunks,
            Err(_) => {
                return Ok(local_network_decision(
                    request.source_payload_id,
                    NETWORK_INGRESS_STATUS_INVALID_NATIVE_RESULT,
                    ERROR_NEXT_VOTES_INVALID_NATIVE_RESULT,
                ));
            }
        };
        Ok(self.lock_api()?.enqueue_next_votes_bundle_send_effects(
            request,
            current_period,
            current_round,
            chunks,
        ))
    }

    /// Strictly decodes and serves one canonical get-next-votes request.
    /// Malformed peer bytes produce a typed zero-effect decision.
    pub fn ingest_pbft_next_votes_bundle_packet_request(
        &self,
        request: NetworkPbftNextVotesBundlePacketRequest<'_>,
    ) -> Result<NetworkIngressDecision> {
        let (peer_period, peer_round) = match decode_get_next_votes_packet(request.packet_rlp) {
            Ok(decoded) => decoded,
            Err(_) => {
                return Ok(local_network_decision(
                    request.source_payload_id,
                    NETWORK_INGRESS_STATUS_MALFORMED_PACKET,
                    "NETWORK_GET_NEXT_VOTES_MALFORMED_RLP",
                ));
            }
        };
        self.ingest_pbft_next_votes_bundle_request(NetworkPbftNextVotesBundleRequest {
            transport_lane: request.transport_lane,
            peer_id: request.peer_id,
            peer_period,
            peer_round,
            source_payload_id: request.source_payload_id,
        })
    }
}

impl ConsensusNetworkApi {
    pub(super) fn enqueue_next_votes_bundle_send_effects(
        &mut self,
        request: NetworkPbftNextVotesBundleRequest,
        current_period: u64,
        current_round: u64,
        chunks: Vec<NextVotesNetworkChunk>,
    ) -> NetworkIngressDecision {
        let queued_effect_count = chunks.iter().fold(0_u32, |count, chunk| {
            count.saturating_add(
                1_u32.saturating_add(u32::try_from(chunk.vote_hashes.len()).unwrap_or(u32::MAX)),
            )
        });
        let round = current_round - 1;
        for chunk in chunks {
            let mut packet = RlpStream::new_list(1);
            packet.append_raw(&chunk.payload_bytes, 1);
            let send_id = self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: request.source_payload_id,
                transport_lane: request.transport_lane,
                kind: NETWORK_EFFECT_KIND_SEND_PACKET,
                peer_id: request.peer_id,
                packet_kind: NETWORK_PACKET_KIND_PBFT_VOTES_BUNDLE,
                payload_bytes: packet.out().to_vec(),
                object_kind: NETWORK_OBJECT_KIND_PBFT_VOTE,
                object_hash: [0; 32],
                sync_kind: 0,
                sync_start: 0,
                reason_code: 0,
                dependency_id: 0,
                period: current_period,
                round,
            });
            for vote_hash in chunk.vote_hashes {
                self.enqueue_effect(NetworkEffect {
                    effect_id: 0,
                    source_payload_id: request.source_payload_id,
                    transport_lane: request.transport_lane,
                    kind: NETWORK_EFFECT_KIND_MARK_PEER_KNOWN,
                    peer_id: request.peer_id,
                    packet_kind: 0,
                    payload_bytes: Vec::new(),
                    object_kind: NETWORK_OBJECT_KIND_PBFT_VOTE,
                    object_hash: vote_hash,
                    sync_kind: 0,
                    sync_start: 0,
                    reason_code: 0,
                    dependency_id: send_id,
                    period: current_period,
                    round,
                });
            }
        }
        NetworkIngressDecision {
            payload_id: request.source_payload_id,
            payload_accepted: request.source_payload_id != 0,
            routed: true,
            status: NETWORK_INGRESS_STATUS_ACCEPTED,
            error_code: ERROR_NONE.to_owned(),
            queued_effect_count,
            application_effect_id: 0,
        }
    }
}
