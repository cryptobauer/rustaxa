//! Checks requested pillar periods and routes ordered pillar vote bundles.

use super::*;

/// A get-pillar-votes request predates Ficus activation.
pub const NETWORK_INGRESS_STATUS_PILLAR_VOTES_INACTIVE: u8 = 6;

/// A get-pillar-votes request does not target an exact pillar PBFT period.
pub const NETWORK_INGRESS_STATUS_PILLAR_VOTES_INVALID_PERIOD: u8 = 7;

/// A valid pillar-vote request found no live or stored votes.
pub const NETWORK_INGRESS_STATUS_PILLAR_VOTES_NO_DATA: u8 = 8;

const ERROR_PILLAR_VOTES_INACTIVE: &str = "NETWORK_PILLAR_VOTES_REQUEST_BEFORE_FICUS";

const ERROR_PILLAR_VOTES_INVALID_PERIOD: &str = "NETWORK_PILLAR_VOTES_REQUEST_INVALID_PERIOD";

pub(super) const ERROR_PILLAR_VOTES_NO_DATA: &str = "NETWORK_PILLAR_VOTES_NO_DATA";

const ERROR_PILLAR_VOTES_LOOKUP_FAILED: &str = "NETWORK_PILLAR_VOTES_LOCAL_LOOKUP_FAILED";

pub(super) const ERROR_PILLAR_VOTES_INVALID_NATIVE_RESULT: &str =
    "NETWORK_PILLAR_VOTES_INVALID_NATIVE_RESULT";

/// Canonical get-pillar-votes-bundle packet and transport identity.
///
/// The carrier accepts owned or borrowed bytes. The network service decodes the
/// complete two-field packet and checks the schedule from application bootstrap.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkGetPillarVotesBundlePacketRequest<P = Vec<u8>> {
    /// Tarcap version/lane that owns physical packet sends.
    pub transport_lane: u32,
    /// Peer that requested the pillar votes.
    pub peer_id: [u8; 64],
    /// Optional network-owned packet identity for effect correlation.
    pub source_payload_id: u64,
    /// Complete canonical request payload `[period, pillar_block_hash]`.
    pub packet_rlp: P,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct GetPillarVotesBundleQuery {
    pub(super) period: u64,
    pub(super) pillar_block_hash: [u8; 32],
}

pub(super) fn validate_and_chunk_pillar_votes(
    records: Vec<PillarVoteRecord>,
    expected_period: u64,
    expected_block_hash: [u8; 32],
) -> Result<Vec<PillarVoteNetworkChunk>> {
    let expected_block_hash = H256::from(expected_block_hash);
    let mut seen = HashSet::with_capacity(records.len());
    let mut validated = Vec::with_capacity(records.len());
    for record in records {
        let vote = PillarVote::decode_rlp(&record.vote_rlp)
            .context("NETWORK_PILLAR_VOTE_NATIVE_PAYLOAD_DECODE_FAILED")?;
        ensure!(
            vote.encode_rlp() == record.vote_rlp,
            "NETWORK_PILLAR_VOTE_NATIVE_PAYLOAD_NONCANONICAL"
        );
        ensure!(
            vote.period == expected_period && vote.block_hash == expected_block_hash,
            "NETWORK_PILLAR_VOTE_NATIVE_PAYLOAD_IDENTITY_MISMATCH"
        );
        let inspection = inspect_pillar_vote_from_rlp(&record.vote_rlp)
            .context("NETWORK_PILLAR_VOTE_NATIVE_PAYLOAD_INSPECTION_FAILED")?;
        ensure!(
            inspection.signature_valid,
            "NETWORK_PILLAR_VOTE_NATIVE_PAYLOAD_INVALID_SIGNATURE"
        );
        let vote_hash = inspection.vote_hash.to_fixed_bytes();
        ensure!(
            vote_hash == record.vote_hash,
            "NETWORK_PILLAR_VOTE_NATIVE_PAYLOAD_HASH_MISMATCH"
        );
        ensure!(
            seen.insert(vote_hash),
            "NETWORK_PILLAR_VOTE_NATIVE_PAYLOAD_DUPLICATE_HASH"
        );
        validated.push((vote, vote_hash));
    }

    let mut chunks =
        Vec::with_capacity(validated.len().div_ceil(MAX_PILLAR_VOTES_PER_BUNDLE_PACKET));
    for entries in validated.chunks(MAX_PILLAR_VOTES_PER_BUNDLE_PACKET) {
        let votes = entries
            .iter()
            .map(|(vote, _)| vote.clone())
            .collect::<Vec<_>>();
        let bundle_bytes = encode_optimized_pillar_votes_bundle_rlp(&votes)
            .context("NETWORK_PILLAR_VOTE_NATIVE_BUNDLE_ENCODING_FAILED")?;
        let decoded = rustaxa_types::decode_optimized_pillar_votes_bundle_rlp(&bundle_bytes)
            .context("NETWORK_PILLAR_VOTE_NATIVE_BUNDLE_REVALIDATION_FAILED")?;
        ensure!(
            decoded == votes,
            "NETWORK_PILLAR_VOTE_NATIVE_BUNDLE_ORDER_MISMATCH"
        );
        let mut packet = RlpStream::new_list(1);
        packet.append_raw(&bundle_bytes, 1);
        chunks.push(PillarVoteNetworkChunk {
            vote_hashes: entries.iter().map(|(_, hash)| *hash).collect(),
            payload_bytes: packet.out().to_vec(),
        });
    }
    Ok(chunks)
}

pub(super) fn encode_get_pillar_votes_bundle_packet(
    period: u64,
    pillar_block_hash: [u8; 32],
) -> Vec<u8> {
    let mut stream = RlpStream::new_list(2);
    stream.append(&period);
    stream.append(&pillar_block_hash.as_slice());
    stream.out().to_vec()
}

pub(super) fn decode_get_pillar_votes_bundle_packet(
    bytes: &[u8],
) -> Result<GetPillarVotesBundleQuery> {
    let rlp = Rlp::new(bytes);
    ensure!(
        rlp.item_count()? == 2,
        "NETWORK_GET_PILLAR_VOTES_BUNDLE_INVALID_FIELD_COUNT"
    );
    let period = rlp.val_at(0)?;
    let hash_bytes: Vec<u8> = rlp.val_at(1)?;
    ensure!(
        hash_bytes.len() == 32,
        "NETWORK_GET_PILLAR_VOTES_BUNDLE_INVALID_HASH_LENGTH"
    );
    let mut pillar_block_hash = [0_u8; 32];
    pillar_block_hash.copy_from_slice(&hash_bytes);
    ensure!(
        encode_get_pillar_votes_bundle_packet(period, pillar_block_hash) == bytes,
        "NETWORK_GET_PILLAR_VOTES_BUNDLE_NON_CANONICAL_RLP"
    );
    Ok(GetPillarVotesBundleQuery {
        period,
        pillar_block_hash,
    })
}

pub(super) fn pillar_vote_bundle_rejection(
    context: &NetworkPillarVoteIngressContext,
    vote_count: usize,
    status: u8,
    error_code: &str,
    queued_effect_count: u32,
) -> Vec<NetworkIngressDecision> {
    (0..vote_count)
        .map(|index| NetworkIngressDecision {
            payload_id: context.source_payload_id,
            payload_accepted: context.source_payload_id != 0,
            routed: true,
            status,
            error_code: error_code.to_owned(),
            queued_effect_count: if index == 0 { queued_effect_count } else { 0 },
            application_effect_id: 0,
        })
        .collect()
}

impl ConsensusNetworkService {
    /// Serves one pillar-vote bundle request from owned or borrowed packet bytes.
    ///
    /// Malformed packets return a typed decision with no effects.
    /// Before Ficus or off the exact pillar PBFT schedule, the peer is reported
    /// and then disconnected through a dependent effect. Valid requests query
    /// the pillar sibling for ordered live-first, stored-period-fallback full
    /// vote payloads. Every payload is revalidated for canonical encoding,
    /// period, block hash, signature, retained hash, uniqueness, and output
    /// order before the network queue is locked. Empty lookups and local
    /// failures return distinct typed zero-effect decisions; lock poisoning
    /// propagates as an error.
    pub fn ingest_get_pillar_votes_bundle_request(
        &self,
        request: NetworkGetPillarVotesBundlePacketRequest<impl AsRef<[u8]>>,
    ) -> Result<NetworkIngressDecision> {
        let query = match decode_get_pillar_votes_bundle_packet(request.packet_rlp.as_ref()) {
            Ok(query) => query,
            Err(_) => {
                return Ok(local_network_decision(
                    request.source_payload_id,
                    NETWORK_INGRESS_STATUS_MALFORMED_PACKET,
                    "NETWORK_GET_PILLAR_VOTES_BUNDLE_MALFORMED_RLP",
                ));
            }
        };
        {
            let mut api = self.lock_api()?;
            if let Some(decision) = api.reject_invalid_pillar_votes_request(&request, &query) {
                return Ok(decision);
            }
        }

        let records = match self.pillar.pbft_service_pillar_get_verified_vote_payloads(
            query.period,
            &query.pillar_block_hash,
            false,
        ) {
            Ok(lookup) => lookup.votes,
            Err(error) if native_lock_poisoned(&error) => return Err(error),
            Err(_) => {
                return Ok(local_network_decision(
                    request.source_payload_id,
                    NETWORK_INGRESS_STATUS_LOCAL_LOOKUP_FAILED,
                    ERROR_PILLAR_VOTES_LOOKUP_FAILED,
                ));
            }
        };
        if records.is_empty() {
            return Ok(local_network_decision(
                request.source_payload_id,
                NETWORK_INGRESS_STATUS_PILLAR_VOTES_NO_DATA,
                ERROR_PILLAR_VOTES_NO_DATA,
            ));
        }
        let chunks =
            match validate_and_chunk_pillar_votes(records, query.period, query.pillar_block_hash) {
                Ok(chunks) => chunks,
                Err(_) => {
                    return Ok(local_network_decision(
                        request.source_payload_id,
                        NETWORK_INGRESS_STATUS_INVALID_NATIVE_RESULT,
                        ERROR_PILLAR_VOTES_INVALID_NATIVE_RESULT,
                    ));
                }
            };
        Ok(self
            .lock_api()?
            .enqueue_pillar_vote_bundle_send_effects(request, query, chunks))
    }
}

impl ConsensusNetworkApi {
    pub(super) fn reject_invalid_pillar_votes_request<P>(
        &mut self,
        request: &NetworkGetPillarVotesBundlePacketRequest<P>,
        query: &GetPillarVotesBundleQuery,
    ) -> Option<NetworkIngressDecision> {
        let inactive =
            self.ficus_activation_period == u64::MAX || query.period < self.ficus_activation_period;
        let first_pillar_period = if self.ficus_activation_period == 0 {
            self.pillar_blocks_interval
        } else {
            self.ficus_activation_period
        };
        let wrong_period = !inactive
            && (query.period < first_pillar_period
                || query.period % self.pillar_blocks_interval != 1);
        let (status, error_code) = if inactive {
            (
                NETWORK_INGRESS_STATUS_PILLAR_VOTES_INACTIVE,
                ERROR_PILLAR_VOTES_INACTIVE,
            )
        } else if wrong_period {
            (
                NETWORK_INGRESS_STATUS_PILLAR_VOTES_INVALID_PERIOD,
                ERROR_PILLAR_VOTES_INVALID_PERIOD,
            )
        } else {
            return None;
        };

        let report_id = self.enqueue_effect(NetworkEffect {
            effect_id: 0,
            source_payload_id: request.source_payload_id,
            transport_lane: request.transport_lane,
            kind: NETWORK_EFFECT_KIND_REPORT_PEER,
            peer_id: request.peer_id,
            packet_kind: 0,
            payload_bytes: Vec::new(),
            object_kind: NETWORK_OBJECT_KIND_PILLAR_VOTE,
            object_hash: query.pillar_block_hash,
            sync_kind: 0,
            sync_start: 0,
            reason_code: NETWORK_REASON_INVALID_PILLAR_VOTES_REQUEST,
            dependency_id: 0,
            period: query.period,
            round: 0,
        });
        self.enqueue_effect(NetworkEffect {
            effect_id: 0,
            source_payload_id: request.source_payload_id,
            transport_lane: request.transport_lane,
            kind: NETWORK_EFFECT_KIND_DISCONNECT_PEER,
            peer_id: request.peer_id,
            packet_kind: 0,
            payload_bytes: Vec::new(),
            object_kind: NETWORK_OBJECT_KIND_PILLAR_VOTE,
            object_hash: query.pillar_block_hash,
            sync_kind: 0,
            sync_start: 0,
            reason_code: NETWORK_REASON_INVALID_PILLAR_VOTES_REQUEST,
            dependency_id: report_id,
            period: query.period,
            round: 0,
        });
        Some(NetworkIngressDecision {
            payload_id: request.source_payload_id,
            payload_accepted: request.source_payload_id != 0,
            routed: true,
            status,
            error_code: error_code.to_owned(),
            queued_effect_count: 2,
            application_effect_id: 0,
        })
    }

    pub(super) fn enqueue_pillar_vote_bundle_send_effects<P>(
        &mut self,
        request: NetworkGetPillarVotesBundlePacketRequest<P>,
        query: GetPillarVotesBundleQuery,
        chunks: Vec<PillarVoteNetworkChunk>,
    ) -> NetworkIngressDecision {
        let queued_effect_count = chunks.iter().fold(0_u32, |count, chunk| {
            count.saturating_add(
                1_u32.saturating_add(u32::try_from(chunk.vote_hashes.len()).unwrap_or(u32::MAX)),
            )
        });
        for chunk in chunks {
            let send_id = self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: request.source_payload_id,
                transport_lane: request.transport_lane,
                kind: NETWORK_EFFECT_KIND_SEND_PACKET,
                peer_id: request.peer_id,
                packet_kind: NETWORK_PACKET_KIND_PILLAR_VOTES_BUNDLE,
                payload_bytes: chunk.payload_bytes,
                object_kind: NETWORK_OBJECT_KIND_PILLAR_VOTE,
                object_hash: query.pillar_block_hash,
                sync_kind: 0,
                sync_start: 0,
                reason_code: 0,
                dependency_id: 0,
                period: query.period,
                round: 0,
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
                    object_kind: NETWORK_OBJECT_KIND_PILLAR_VOTE,
                    object_hash: vote_hash,
                    sync_kind: 0,
                    sync_start: 0,
                    reason_code: 0,
                    dependency_id: send_id,
                    period: query.period,
                    round: 0,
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
