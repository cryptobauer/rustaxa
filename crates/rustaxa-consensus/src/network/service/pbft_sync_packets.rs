//! Validates PBFT sync requests and encodes bounded responses for the transport version.

use super::*;

pub(super) const MAX_VOTES_PER_BUNDLE_PACKET: usize = 1000;

const MAX_PROPOSED_BLOCKS_PER_BUNDLE_PACKET: usize = 10;

const TARCAP_VERSION_5: u32 = 5;

const TARCAP_VERSION_6: u32 = 6;

/// A get-PBFT-sync request is not canonical one-field RLP.
pub const NETWORK_INGRESS_STATUS_PBFT_SYNC_MALFORMED_REQUEST: u8 = 11;

/// A get-PBFT-sync request arrived on an unsupported tarcap version.
pub const NETWORK_INGRESS_STATUS_PBFT_SYNC_UNSUPPORTED_VERSION: u8 = 12;

/// A peer requested a period ahead of the local finalized chain.
pub const NETWORK_INGRESS_STATUS_PBFT_SYNC_HEIGHT_AHEAD: u8 = 13;

/// A light node cannot serve the requested historical period.
pub const NETWORK_INGRESS_STATUS_PBFT_SYNC_HISTORY_UNAVAILABLE: u8 = 14;

/// One required finalized period was absent from native storage.
pub const NETWORK_INGRESS_STATUS_PBFT_SYNC_PERIOD_DATA_MISSING: u8 = 15;

/// A proposed-block bundle is not canonical one-field RLP.
pub const NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_MALFORMED: u8 = 16;

/// A proposed-block bundle exceeds the legacy ten-block limit.
pub const NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_TOO_LARGE: u8 = 17;

/// Two relevant proposed blocks have the same author and period.
pub const NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_DUPLICATE_AUTHOR: u8 = 18;

/// A relevant proposed block author is not eligible for its prior period.
pub const NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_INELIGIBLE_AUTHOR: u8 = 19;

/// A valid PBFT-sync block is already present in the native finalized chain.
pub const NETWORK_INGRESS_STATUS_PBFT_SYNC_DUPLICATE_BLOCK: u8 = 20;

/// A final-certificate packet proves the local sync cursor is complete.
pub const NETWORK_INGRESS_STATUS_PBFT_SYNC_COMPLETE: u8 = 21;

/// A valid PBFT-sync packet has an ordinary unexpected period and is dropped.
pub const NETWORK_INGRESS_STATUS_PBFT_SYNC_UNEXPECTED_PERIOD: u8 = 22;

/// A malformed or deterministically invalid PBFT-sync packet is malicious.
pub const NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS: u8 = 23;

pub(super) const ERROR_PBFT_SYNC_MALFORMED_REQUEST: &str = "NETWORK_PBFT_SYNC_MALFORMED_REQUEST";

const ERROR_PBFT_SYNC_UNSUPPORTED_VERSION: &str = "NETWORK_PBFT_SYNC_UNSUPPORTED_VERSION";

const ERROR_PBFT_SYNC_HEIGHT_AHEAD: &str = "NETWORK_PBFT_SYNC_HEIGHT_AHEAD";

const ERROR_PBFT_SYNC_HISTORY_UNAVAILABLE: &str = "NETWORK_PBFT_SYNC_HISTORY_UNAVAILABLE";

pub(super) const ERROR_PBFT_SYNC_PERIOD_DATA_MISSING: &str =
    "NETWORK_PBFT_SYNC_PERIOD_DATA_MISSING";

pub(super) const ERROR_PBFT_BLOCKS_BUNDLE_MALFORMED: &str = "NETWORK_PBFT_BLOCKS_BUNDLE_MALFORMED";

pub(super) const ERROR_PBFT_BLOCKS_BUNDLE_TOO_LARGE: &str = "NETWORK_PBFT_BLOCKS_BUNDLE_TOO_LARGE";

pub(super) const ERROR_PBFT_BLOCKS_BUNDLE_DUPLICATE_AUTHOR: &str =
    "NETWORK_PBFT_BLOCKS_BUNDLE_DUPLICATE_AUTHOR";

pub(super) const ERROR_PBFT_BLOCKS_BUNDLE_INELIGIBLE_AUTHOR: &str =
    "NETWORK_PBFT_BLOCKS_BUNDLE_INELIGIBLE_AUTHOR";

const ERROR_PBFT_SYNC_PACKET_MALFORMED: &str = "NETWORK_PBFT_SYNC_PACKET_MALFORMED";

const ERROR_PBFT_SYNC_PACKET_DUPLICATE_BLOCK: &str = "NETWORK_PBFT_SYNC_PACKET_DUPLICATE_BLOCK";

const ERROR_PBFT_SYNC_PACKET_COMPLETE: &str = "NETWORK_PBFT_SYNC_PACKET_COMPLETE";

const ERROR_PBFT_SYNC_PACKET_UNEXPECTED_PERIOD: &str = "NETWORK_PBFT_SYNC_PACKET_UNEXPECTED_PERIOD";

pub(super) const ERROR_PBFT_SYNC_PACKET_CERT_SIGNATURE: &str =
    "NETWORK_PBFT_SYNC_PACKET_CERT_SIGNATURE";

pub(super) const ERROR_PBFT_SYNC_PACKET_CURRENT_CERT_HASH: &str =
    "NETWORK_PBFT_SYNC_PACKET_CURRENT_CERT_HASH";

pub(super) const ERROR_PBFT_SYNC_PACKET_PREVIOUS_CERT_HASH: &str =
    "NETWORK_PBFT_SYNC_PACKET_PREVIOUS_CERT_HASH";

pub(super) const ERROR_PBFT_SYNC_PACKET_PILLAR_SCHEDULE: &str =
    "NETWORK_PBFT_SYNC_PACKET_PILLAR_SCHEDULE";

pub(super) const ERROR_PBFT_SYNC_PACKET_ORDER_HASH: &str = "NETWORK_PBFT_SYNC_PACKET_ORDER_HASH";

/// Get-PBFT-sync ingress request with owned or borrowed packet bytes.
///
/// `request_rlp` is the complete one-field packet payload `[height_to_sync]`.
/// Versions five and six share finalized-period responses; only version six
/// receives proposed-block bundles. A zero `source_payload_id` remains a valid
/// unretained transport identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkGetPbftSyncRequest<P = Vec<u8>> {
    /// Tarcap protocol version; exactly versions five and six are supported.
    pub tarcap_version: u32,
    /// Requesting peer.
    pub peer_id: [u8; 64],
    /// Canonical one-field get-PBFT-sync packet RLP.
    pub request_rlp: P,
    /// Optional network-owned packet identity for effect correlation.
    pub source_payload_id: u64,
}

pub(super) fn classify_pbft_sync_packet_precheck(
    packet: DecodedPbftSyncPacketPrecheck,
    source_payload_id: u64,
    block_in_chain: bool,
    syncing_period: u64,
    last_block_hash: H256,
    ficus_activation_period: u64,
    pillar_blocks_interval: u64,
) -> NetworkIngressDecision {
    let block = &packet.period_data.entry;
    if block_in_chain {
        return local_network_decision(
            source_payload_id,
            NETWORK_INGRESS_STATUS_PBFT_SYNC_DUPLICATE_BLOCK,
            ERROR_PBFT_SYNC_PACKET_DUPLICATE_BLOCK,
        );
    }
    if block.period != syncing_period.saturating_add(1) {
        if packet.current_cert_votes_present && block.period == syncing_period {
            return local_network_decision(
                source_payload_id,
                NETWORK_INGRESS_STATUS_PBFT_SYNC_COMPLETE,
                ERROR_PBFT_SYNC_PACKET_COMPLETE,
            );
        }
        return local_network_decision(
            source_payload_id,
            NETWORK_INGRESS_STATUS_PBFT_SYNC_UNEXPECTED_PERIOD,
            ERROR_PBFT_SYNC_PACKET_UNEXPECTED_PERIOD,
        );
    }
    if packet
        .period_data
        .current_block_cert_vote_rlps
        .iter()
        .chain(block.previous_cert_vote_rlps.iter())
        .any(|vote| {
            inspect_canonical_pbft_vote(vote).map_or(true, |inspection| !inspection.signature_valid)
        })
    {
        return local_network_decision(
            source_payload_id,
            NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS,
            ERROR_PBFT_SYNC_PACKET_CERT_SIGNATURE,
        );
    }
    if packet
        .period_data
        .current_block_cert_vote_rlps
        .iter()
        .any(|vote| {
            inspect_canonical_pbft_vote(vote)
                .map_or(true, |vote| vote.block_hash != block.block_hash)
        })
    {
        return local_network_decision(
            source_payload_id,
            NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS,
            ERROR_PBFT_SYNC_PACKET_CURRENT_CERT_HASH,
        );
    }
    if block.previous_cert_vote_rlps.iter().any(|vote| {
        inspect_canonical_pbft_vote(vote).map_or(true, |vote| vote.block_hash != last_block_hash)
    }) {
        return local_network_decision(
            source_payload_id,
            NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS,
            ERROR_PBFT_SYNC_PACKET_PREVIOUS_CERT_HASH,
        );
    }
    let ficus_active =
        ficus_activation_period != u64::MAX && block.period >= ficus_activation_period;
    let first_pillar_period = if ficus_activation_period == 0 {
        pillar_blocks_interval
    } else {
        ficus_activation_period
    };
    let pillar_period = ficus_activation_period != u64::MAX
        && block.period >= first_pillar_period
        && block.period % pillar_blocks_interval == 1;
    if block.extra_data_present != ficus_active
        || block.extra_data_pillar_block_hash_present != pillar_period
        || block.pillar_votes_present != pillar_period
    {
        return local_network_decision(
            source_payload_id,
            NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS,
            ERROR_PBFT_SYNC_PACKET_PILLAR_SCHEDULE,
        );
    }
    if packet.declared_order_hash != packet.calculated_order_hash {
        return local_network_decision(
            source_payload_id,
            NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS,
            ERROR_PBFT_SYNC_PACKET_ORDER_HASH,
        );
    }
    local_network_decision(source_payload_id, NETWORK_INGRESS_STATUS_ACCEPTED, "")
}

pub(super) fn decode_get_pbft_sync_request(request_rlp: &[u8]) -> Option<u64> {
    let request = Rlp::new(request_rlp);
    if !request.is_list() || request.item_count().ok()? != 1 {
        return None;
    }
    let height: u64 = request.val_at(0).ok()?;
    let mut canonical = RlpStream::new_list(1);
    canonical.append(&height);
    (canonical.out().as_ref() == request_rlp).then_some(height)
}

pub(super) fn encode_pbft_sync_packet(
    last_block: bool,
    period_data_rlp: &[u8],
    reward_votes_bundle_rlp: Option<&[u8]>,
) -> Vec<u8> {
    let mut packet = RlpStream::new_list(3);
    packet.append(&last_block);
    packet.append_raw(period_data_rlp, 1);
    if let Some(reward_votes_bundle_rlp) = reward_votes_bundle_rlp {
        packet.append_raw(reward_votes_bundle_rlp, 1);
    } else {
        packet.append(&0u8);
    }
    packet.out().to_vec()
}

pub(super) fn encode_proposed_block_bundles(
    proposed_blocks: Vec<crate::proposed_blocks::ProposedBlockEntry>,
) -> Vec<Vec<u8>> {
    proposed_blocks
        .chunks(MAX_PROPOSED_BLOCKS_PER_BUNDLE_PACKET)
        .map(|blocks| {
            let mut packet = RlpStream::new_list(1);
            packet.begin_list(blocks.len());
            for block in blocks {
                packet.append_raw(&block.block_rlp, 1);
            }
            packet.out().to_vec()
        })
        .collect()
}

pub(super) fn encode_get_pbft_sync_packet(height_to_sync: u64) -> Vec<u8> {
    let mut stream = RlpStream::new_list(1);
    stream.append(&height_to_sync);
    stream.out().to_vec()
}

impl ConsensusNetworkService {
    /// Serves a get-PBFT-sync request from owned or borrowed bytes and native snapshots.
    ///
    /// Rust validates protocol version and canonical request bytes, snapshots
    /// chain, reward-vote, and shared proposal state, then completes every
    /// storage read before taking the network queue lock. Unsupported versions
    /// return a decision with no effects. Malformed requests and requests outside
    /// the supported height range queue a peer report and a dependent disconnect.
    /// Successful v5 and v6 requests produce full PBFT sync packet payloads.
    /// Version six also produces proposal bundles of at most ten blocks. Completed
    /// sync queues an independent clear-peer-syncing effect before proposals. Missing
    /// period data queues the already-built prefix and any v6 proposal snapshot.
    pub fn ingest_get_pbft_sync_request(
        &self,
        request: NetworkGetPbftSyncRequest<impl AsRef<[u8]>>,
    ) -> Result<NetworkIngressDecision> {
        if request.tarcap_version != TARCAP_VERSION_5 && request.tarcap_version != TARCAP_VERSION_6
        {
            return Ok(local_network_decision(
                request.source_payload_id,
                NETWORK_INGRESS_STATUS_PBFT_SYNC_UNSUPPORTED_VERSION,
                ERROR_PBFT_SYNC_UNSUPPORTED_VERSION,
            ));
        }
        let Some(height_to_sync) = decode_get_pbft_sync_request(request.request_rlp.as_ref())
        else {
            return Ok(self.lock_api()?.reject_invalid_pbft_sync_request(
                &request,
                0,
                NETWORK_INGRESS_STATUS_PBFT_SYNC_MALFORMED_REQUEST,
                ERROR_PBFT_SYNC_MALFORMED_REQUEST,
            ));
        };
        let chain_size = self.chain.try_head()?.size;
        if height_to_sync > chain_size {
            return Ok(self.lock_api()?.reject_invalid_pbft_sync_request(
                &request,
                height_to_sync,
                NETWORK_INGRESS_STATUS_PBFT_SYNC_HEIGHT_AHEAD,
                ERROR_PBFT_SYNC_HEIGHT_AHEAD,
            ));
        }
        if self.is_light_node
            && height_to_sync
                .checked_add(self.light_node_history)
                .is_none_or(|retained_end| retained_end <= chain_size)
        {
            return Ok(self.lock_api()?.reject_invalid_pbft_sync_request(
                &request,
                height_to_sync,
                NETWORK_INGRESS_STATUS_PBFT_SYNC_HISTORY_UNAVAILABLE,
                ERROR_PBFT_SYNC_HISTORY_UNAVAILABLE,
            ));
        }

        let total = chain_size - height_to_sync + 1;
        let blocks_to_transfer = total.min(self.sync_level_size);
        let chain_synced = total <= self.sync_level_size;
        let reward_snapshot = chain_synced
            .then(|| {
                self.verified_votes
                    .current_reward_vote_snapshot()
                    .context("NETWORK_PBFT_SYNC_REWARD_SNAPSHOT")
            })
            .transpose()?;
        let proposed_blocks = if chain_synced && request.tarcap_version == TARCAP_VERSION_6 {
            self.proposed_blocks.try_snapshot_entries()?
        } else {
            Vec::new()
        };
        let mut sync_payloads = Vec::with_capacity(blocks_to_transfer as usize);
        let mut missing_period_data = false;
        for offset in 0..blocks_to_transfer {
            let period = height_to_sync + offset;
            let period_data = self
                .storage
                .period()
                .data_raw(period)
                .context("PBFT_SYNC_EGRESS_PERIOD_DATA_LOAD")?;
            if period_data.is_empty() {
                missing_period_data = true;
                break;
            }
            let last_block = offset + 1 == blocks_to_transfer;
            let reward_bundle = if chain_synced
                && last_block
                && reward_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.cursor.found
                        && snapshot.cursor.period == period
                        && !snapshot.records.is_empty()
                }) {
                let reward_snapshot = reward_snapshot
                    .as_ref()
                    .expect("matching reward snapshot checked above");
                Some(
                    build_optimized_pbft_vote_bundle(
                        &reward_snapshot.records,
                        reward_snapshot.cursor.block_hash,
                        reward_snapshot.cursor.period,
                        reward_snapshot.cursor.round,
                        reward_snapshot.cursor.step,
                    )?
                    .bundle_rlp,
                )
            } else {
                None
            };
            sync_payloads.push(encode_pbft_sync_packet(
                last_block,
                &period_data,
                reward_bundle.as_deref(),
            ));
        }
        let proposal_payloads = encode_proposed_block_bundles(proposed_blocks);
        Ok(self.lock_api()?.enqueue_pbft_sync_egress_effects(
            request,
            height_to_sync,
            sync_payloads,
            proposal_payloads,
            chain_synced && !missing_period_data,
            if missing_period_data {
                NETWORK_INGRESS_STATUS_PBFT_SYNC_PERIOD_DATA_MISSING
            } else {
                NETWORK_INGRESS_STATUS_ACCEPTED
            },
            if missing_period_data {
                ERROR_PBFT_SYNC_PERIOD_DATA_MISSING
            } else {
                ERROR_NONE
            },
        ))
    }

    /// Prechecks one raw latest-tarcap PBFT-sync packet without mutation.
    ///
    /// Rust owns exact outer decoding, optimized certificate reconstruction,
    /// strict `PeriodData` decoding, native chain/queue sequencing checks,
    /// certificate target hashes, Ficus pillar/extra-data scheduling, and DAG
    /// order hashing. The existing ingress-decision carrier distinguishes
    /// continue, duplicate, sync-complete, ordinary-drop, and malicious
    /// outcomes. Queue insertion and verified-vote mutation remain outside this
    /// precheck. The application root consumes accepted decisions immediately
    /// in its resumable weighted-admission and queue-push session.
    pub(crate) fn precheck_pbft_sync_packet(
        &self,
        packet_rlp: &[u8],
        source_payload_id: u64,
    ) -> Result<NetworkIngressDecision> {
        let packet = match decode_pbft_sync_packet_precheck(packet_rlp) {
            Ok(packet) => packet,
            Err(_) => {
                return Ok(local_network_decision(
                    source_payload_id,
                    NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS,
                    ERROR_PBFT_SYNC_PACKET_MALFORMED,
                ));
            }
        };
        let block_in_chain = self
            .chain
            .block_exists(packet.period_data.entry.block_hash)?;

        let manager = self.manager.lock();
        let chain_head = manager.chain.head();
        let syncing_period = manager.period_data_queue.syncing_period(chain_head.size);
        let last_block_hash = manager.period_data_queue.last_block_hash_or_chain(
            chain_head.size.saturating_add(1),
            chain_head.last_pbft_block_hash,
        );
        drop(manager);

        let (ficus_activation_period, pillar_blocks_interval) = {
            let api = self.lock_api()?;
            (api.ficus_activation_period, api.pillar_blocks_interval)
        };
        Ok(classify_pbft_sync_packet_precheck(
            packet,
            source_payload_id,
            block_in_chain,
            syncing_period,
            last_block_hash,
            ficus_activation_period,
            pillar_blocks_interval,
        ))
    }
}
