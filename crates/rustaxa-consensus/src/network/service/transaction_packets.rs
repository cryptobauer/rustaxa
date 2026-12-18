//! Decodes transaction packets and queues send and admission outcomes.

use super::*;
use rustaxa_types::validator_signals::metrics_enabled;
use rustaxa_types::validator_signals::network::{
    PEER_TRANSACTION_MEMBERS, PEER_TRANSACTION_PACKETS, PeerTransactionOutcome as MemberOutcome,
    PeerTransactionPacketOutcome as PacketOutcome, transaction_batch::BatchProbe,
};

/// A transaction packet does not have the canonical two-list shape.
pub const NETWORK_INGRESS_STATUS_TRANSACTION_PACKET_MALFORMED: u8 = 24;

/// A transaction packet exceeds a protocol member limit.
pub const NETWORK_INGRESS_STATUS_TRANSACTION_PACKET_TOO_LARGE: u8 = 25;

/// A transaction packet contains a deterministically rejected transaction.
pub const NETWORK_INGRESS_STATUS_TRANSACTION_REJECTED: u8 = 26;

const ERROR_TRANSACTION_PACKET_MALFORMED: &str = "NETWORK_TRANSACTION_PACKET_MALFORMED";

const ERROR_TRANSACTION_PACKET_TOO_LARGE: &str = "NETWORK_TRANSACTION_PACKET_TOO_LARGE";

const ERROR_TRANSACTION_PACKET_REJECTED: &str = "NETWORK_TRANSACTION_PACKET_REJECTED";

pub(super) const MAX_TRANSACTIONS_PER_PACKET: usize = 500;

const MAX_TRANSACTION_HASHES_PER_PACKET: usize = 5000;

/// Transport and peer facts for one canonical transaction packet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkTransactionPacketContext {
    pub transport_lane: u32,
    pub peer_id: [u8; 64],
    pub source_payload_id: u64,
}

/// Terminal native transaction-packet admission report.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkTransactionPacketReport {
    pub decision: NetworkIngressDecision,
    pub transactions: Vec<TransactionPacketIngressReport>,
    pub extra_transaction_hashes: Vec<[u8; 32]>,
}

/// Returns whether one native transaction packet member may continue ingress.
///
/// A transaction already known to the local queue is the legacy fast-path: the
/// sending peer is marked as knowing it, but is neither blamed nor regossiped.
pub(super) fn transaction_packet_member_is_benign(report: &TransactionPacketIngressReport) -> bool {
    report.submission.accepted
        || report.submission.queue_status == Some(TransactionQueueInsertStatus::Known)
}

// Count every decoded member exactly once, including a suffix skipped after rejection.
struct PacketMembers {
    remaining: u64,
    outcomes: [u64; MemberOutcome::COUNT],
}

impl PacketMembers {
    fn decoded(count: usize) -> Option<Self> {
        metrics_enabled().then(|| {
            PEER_TRANSACTION_MEMBERS.add(MemberOutcome::Decoded as usize, count as u64);
            Self {
                remaining: count as u64,
                outcomes: [0; MemberOutcome::COUNT],
            }
        })
    }

    fn process(&mut self, outcome: MemberOutcome) {
        self.remaining -= 1;
        self.outcomes[outcome as usize] += 1;
    }
}

impl Drop for PacketMembers {
    fn drop(&mut self) {
        self.outcomes[MemberOutcome::Unprocessed as usize] += self.remaining;
        for (outcome, count) in self.outcomes.into_iter().enumerate() {
            if count != 0 {
                PEER_TRANSACTION_MEMBERS.add(outcome, count);
            }
        }
    }
}

#[derive(Debug)]
pub(super) enum TransactionPacketDecodeError {
    Malformed,
    TooLarge,
}

type DecodedTransactionPacket = (Vec<Vec<u8>>, Vec<[u8; 32]>);

pub(super) fn decode_transaction_packet(
    packet_rlp: &[u8],
) -> std::result::Result<DecodedTransactionPacket, TransactionPacketDecodeError> {
    let packet = Rlp::new(packet_rlp);
    if packet.item_count().ok() != Some(2) {
        return Err(TransactionPacketDecodeError::Malformed);
    }
    let transactions = packet
        .at(0)
        .ok()
        .filter(Rlp::is_list)
        .ok_or(TransactionPacketDecodeError::Malformed)?;
    let hashes = packet
        .at(1)
        .ok()
        .filter(Rlp::is_list)
        .ok_or(TransactionPacketDecodeError::Malformed)?;
    let transaction_count = transactions
        .item_count()
        .map_err(|_| TransactionPacketDecodeError::Malformed)?;
    let hash_count = hashes
        .item_count()
        .map_err(|_| TransactionPacketDecodeError::Malformed)?;
    if transaction_count > MAX_TRANSACTIONS_PER_PACKET
        || hash_count > MAX_TRANSACTION_HASHES_PER_PACKET
    {
        return Err(TransactionPacketDecodeError::TooLarge);
    }
    let transactions = (0..transaction_count)
        .map(|index| {
            transactions
                .at(index)
                .map(|value| value.as_raw().to_vec())
                .map_err(|_| TransactionPacketDecodeError::Malformed)
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let hashes = (0..hash_count)
        .map(|index| {
            hashes
                .val_at::<H256>(index)
                .map(Into::into)
                .map_err(|_| TransactionPacketDecodeError::Malformed)
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok((transactions, hashes))
}

impl ConsensusNetworkService {
    /// Decodes and admits one canonical transaction packet sequentially.
    ///
    /// Admit members in packet order. The first rejection stops the packet
    /// and returns reports through the rejected member. Earlier admissions
    /// remain in effect. Queue transport effects only after all members pass.
    pub fn ingest_transaction_packet<F>(
        &self,
        context: NetworkTransactionPacketContext,
        packet_rlp: &[u8],
        mut admit: F,
    ) -> Result<NetworkTransactionPacketReport>
    where
        F: FnMut(Vec<u8>) -> Result<TransactionPacketIngressReport>,
    {
        self.ingest_transaction_packet_observed(context, packet_rlp, |bytes| {
            admit(bytes).map(|report| (report, MemberOutcome::Unclassified))
        })
    }

    pub(crate) fn ingest_transaction_packet_observed<F>(
        &self,
        context: NetworkTransactionPacketContext,
        packet_rlp: &[u8],
        mut admit: F,
    ) -> Result<NetworkTransactionPacketReport>
    where
        F: FnMut(Vec<u8>) -> Result<(TransactionPacketIngressReport, MemberOutcome)>,
    {
        #[cfg(feature = "packet_pipeline_bench")]
        use crate::consensus_application::benchmark_tx::{TxStage, finish_stage, start_stage};
        #[cfg(feature = "packet_pipeline_bench")]
        let stage_start = start_stage();
        PEER_TRANSACTION_PACKETS.increment(PacketOutcome::Received as usize);
        let _probe = BatchProbe::start(context.source_payload_id);
        let decoded = decode_transaction_packet(packet_rlp);
        #[cfg(feature = "packet_pipeline_bench")]
        finish_stage(TxStage::PacketDecode, stage_start);
        let (transactions, extra_transaction_hashes) = match decoded {
            Ok(value) => value,
            Err(TransactionPacketDecodeError::Malformed) => {
                PEER_TRANSACTION_PACKETS.increment(PacketOutcome::Malformed as usize);
                return Ok(NetworkTransactionPacketReport {
                    decision: local_network_decision(
                        context.source_payload_id,
                        NETWORK_INGRESS_STATUS_TRANSACTION_PACKET_MALFORMED,
                        ERROR_TRANSACTION_PACKET_MALFORMED,
                    ),
                    transactions: Vec::new(),
                    extra_transaction_hashes: Vec::new(),
                });
            }
            Err(TransactionPacketDecodeError::TooLarge) => {
                PEER_TRANSACTION_PACKETS.increment(PacketOutcome::TooLarge as usize);
                return Ok(NetworkTransactionPacketReport {
                    decision: local_network_decision(
                        context.source_payload_id,
                        NETWORK_INGRESS_STATUS_TRANSACTION_PACKET_TOO_LARGE,
                        ERROR_TRANSACTION_PACKET_TOO_LARGE,
                    ),
                    transactions: Vec::new(),
                    extra_transaction_hashes: Vec::new(),
                });
            }
        };
        let mut members = PacketMembers::decoded(transactions.len());
        let mut reports = Vec::with_capacity(transactions.len());
        for transaction_rlp in transactions {
            let (report, outcome) = admit(transaction_rlp).inspect_err(|_| {
                if let Some(members) = &mut members {
                    members.process(MemberOutcome::MemberError);
                }
                PEER_TRANSACTION_PACKETS.increment(PacketOutcome::Error as usize);
            })?;
            if let Some(members) = &mut members {
                members.process(outcome);
            }
            let accepted = transaction_packet_member_is_benign(&report);
            reports.push(report);
            if !accepted {
                PEER_TRANSACTION_PACKETS.increment(PacketOutcome::MemberRejected as usize);
                return Ok(NetworkTransactionPacketReport {
                    decision: local_network_decision(
                        context.source_payload_id,
                        NETWORK_INGRESS_STATUS_TRANSACTION_REJECTED,
                        ERROR_TRANSACTION_PACKET_REJECTED,
                    ),
                    transactions: reports,
                    extra_transaction_hashes,
                });
            }
        }
        #[cfg(feature = "packet_pipeline_bench")]
        let stage_start = start_stage();
        let decision = self
            .lock_api()
            .inspect_err(|_| {
                PEER_TRANSACTION_PACKETS.increment(PacketOutcome::Error as usize);
            })?
            .enqueue_transaction_packet_effects(&context, &reports, &extra_transaction_hashes);
        #[cfg(feature = "packet_pipeline_bench")]
        finish_stage(TxStage::Effects, stage_start);
        PEER_TRANSACTION_PACKETS.increment(PacketOutcome::Processed as usize);
        Ok(NetworkTransactionPacketReport {
            decision,
            transactions: reports,
            extra_transaction_hashes,
        })
    }
}

impl ConsensusNetworkApi {
    fn enqueue_transaction_packet_effects(
        &mut self,
        context: &NetworkTransactionPacketContext,
        reports: &[TransactionPacketIngressReport],
        extra_hashes: &[[u8; 32]],
    ) -> NetworkIngressDecision {
        let before = self.pending_effects.len();
        for report in reports {
            let hash: [u8; 32] = report.submission.transaction_hash.into();
            self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: context.source_payload_id,
                transport_lane: context.transport_lane,
                kind: NETWORK_EFFECT_KIND_MARK_PEER_KNOWN,
                peer_id: context.peer_id,
                packet_kind: 0,
                payload_bytes: Vec::new(),
                object_kind: NETWORK_OBJECT_KIND_TRANSACTION,
                object_hash: hash,
                sync_kind: 0,
                sync_start: 0,
                reason_code: 0,
                dependency_id: 0,
                period: 0,
                round: 0,
            });
        }
        for hash in extra_hashes {
            self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: context.source_payload_id,
                transport_lane: context.transport_lane,
                kind: NETWORK_EFFECT_KIND_MARK_PEER_KNOWN,
                peer_id: context.peer_id,
                packet_kind: 0,
                payload_bytes: Vec::new(),
                object_kind: NETWORK_OBJECT_KIND_TRANSACTION,
                object_hash: *hash,
                sync_kind: 0,
                sync_start: 0,
                reason_code: 0,
                dependency_id: 0,
                period: 0,
                round: 0,
            });
        }
        NetworkIngressDecision {
            payload_id: context.source_payload_id,
            payload_accepted: true,
            routed: true,
            status: NETWORK_INGRESS_STATUS_ACCEPTED,
            error_code: String::new(),
            queued_effect_count: u32::try_from(self.pending_effects.len() - before)
                .unwrap_or(u32::MAX),
            application_effect_id: 0,
        }
    }

    pub(super) fn enqueue_transaction_gossip(
        &mut self,
        transport_lane: u32,
        source_payload_id: u64,
        peers: Vec<([u8; 64], Vec<u64>)>,
        accounts: Vec<TransactionGossipAccount>,
        last_probe_ids: &[u32],
    ) -> NetworkIngressDecision {
        if accounts.is_empty() || peers.is_empty() {
            return local_network_decision(
                source_payload_id,
                NETWORK_INGRESS_STATUS_ACCEPTED,
                ERROR_NONE,
            );
        }
        let before = self.pending_effects.len();
        let mut account_probe_offsets = Vec::new();
        if !last_probe_ids.is_empty() {
            account_probe_offsets.reserve(accounts.len());
            let mut probe_count = 0;
            for account in &accounts {
                account_probe_offsets.push(probe_count);
                probe_count += account.transactions.len();
            }
            debug_assert_eq!(probe_count, last_probe_ids.len());
        }
        let mut account_start = self.next_transaction_gossip_account % accounts.len();
        for (peer_id, known) in peers {
            let mut full = Vec::new();
            let mut hashes: Vec<[u8; 32]> = Vec::new();
            let mut next_start = (account_start + 1) % accounts.len();
            for offset in 0..accounts.len() {
                let index = (account_start + offset) % accounts.len();
                for (transaction_index, transaction) in
                    accounts[index].transactions.iter().enumerate()
                {
                    if !known.is_empty() {
                        let last_probe_id = last_probe_ids
                            [account_probe_offsets[index] + transaction_index]
                            as usize;
                        let known_hash = known
                            .get(last_probe_id / 64)
                            .is_some_and(|word| word & (1_u64 << (last_probe_id % 64)) != 0);
                        if known_hash {
                            continue;
                        }
                    }
                    if full.len() < MAX_TRANSACTIONS_PER_PACKET {
                        full.push(transaction);
                        if full.len() == MAX_TRANSACTIONS_PER_PACKET {
                            next_start = (index + 1) % accounts.len();
                        }
                    } else if hashes.len() < MAX_TRANSACTION_HASHES_PER_PACKET {
                        hashes.push(transaction.hash.into());
                    }
                }
                if hashes.len() == MAX_TRANSACTION_HASHES_PER_PACKET {
                    break;
                }
            }
            account_start = next_start;
            if full.is_empty() && hashes.is_empty() {
                continue;
            }
            let mut packet = RlpStream::new_list(2);
            packet.begin_list(full.len());
            for transaction in &full {
                packet.append_raw(&transaction.transaction_rlp, 1);
            }
            packet.begin_list(hashes.len());
            for hash in &hashes {
                packet.append(&H256::from(*hash));
            }
            let send_id = self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id,
                transport_lane,
                kind: NETWORK_EFFECT_KIND_SEND_PACKET,
                peer_id,
                packet_kind: NETWORK_PACKET_KIND_TRANSACTION,
                payload_bytes: packet.out().to_vec(),
                object_kind: NETWORK_OBJECT_KIND_TRANSACTION,
                object_hash: [0; 32],
                sync_kind: 0,
                sync_start: 0,
                reason_code: 0,
                dependency_id: 0,
                period: 0,
                round: 0,
            });
            for transaction in full {
                let hash = transaction.hash.into();
                self.enqueue_effect(NetworkEffect {
                    effect_id: 0,
                    source_payload_id,
                    transport_lane,
                    kind: NETWORK_EFFECT_KIND_MARK_PEER_KNOWN,
                    peer_id,
                    packet_kind: 0,
                    payload_bytes: Vec::new(),
                    object_kind: NETWORK_OBJECT_KIND_TRANSACTION,
                    object_hash: hash,
                    sync_kind: 0,
                    sync_start: 0,
                    reason_code: 0,
                    dependency_id: send_id,
                    period: 0,
                    round: 0,
                });
            }
        }
        self.next_transaction_gossip_account = account_start;
        NetworkIngressDecision {
            payload_id: source_payload_id,
            payload_accepted: true,
            routed: true,
            status: NETWORK_INGRESS_STATUS_ACCEPTED,
            error_code: String::new(),
            queued_effect_count: u32::try_from(self.pending_effects.len() - before)
                .unwrap_or(u32::MAX),
            application_effect_id: 0,
        }
    }
}
