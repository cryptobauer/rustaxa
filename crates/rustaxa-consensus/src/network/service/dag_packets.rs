//! Decodes and validates DAG packets and applies block and sync ingress effects.

mod codec;

pub(super) use codec::{decode_dag_block_packet, decode_get_dag_sync_request};
use codec::{decode_dag_sync_packet, encode_dag_sync_packet};

use super::*;
use crate::consensus_application::{
    DagIngressDecision, DagIngressStage, DagIngressTrace, observe_dag_ingress,
};

/// A get-DAG-sync request is not canonical period/hash-list RLP.
pub const NETWORK_INGRESS_STATUS_DAG_SYNC_REQUEST_MALFORMED: u8 = 27;

/// A peer repeated get-DAG-sync before the transport rate window elapsed.
pub const NETWORK_INGRESS_STATUS_DAG_SYNC_REQUEST_THROTTLED: u8 = 28;

pub const NETWORK_INGRESS_STATUS_DAG_PACKET_MALFORMED: u8 = 29;

pub const NETWORK_INGRESS_STATUS_DAG_BLOCK_REJECTED: u8 = 30;

pub const NETWORK_INGRESS_STATUS_DAG_SYNC_PERIOD_AHEAD: u8 = 31;

pub const NETWORK_INGRESS_STATUS_DAG_SYNC_PERIOD_BEHIND: u8 = 32;

/// A rejected DAG block is intentionally ignored under peer-sync policy.
pub const NETWORK_INGRESS_STATUS_DAG_BLOCK_IGNORED: u8 = 33;

/// A rejected DAG block scheduled DAG recovery work.
pub const NETWORK_INGRESS_STATUS_DAG_BLOCK_SYNC_REQUESTED: u8 = 34;

/// A rejected DAG block requires disconnecting the peer without a malicious report.
pub const NETWORK_INGRESS_STATUS_DAG_BLOCK_DISCONNECT: u8 = 35;

/// A rejected DAG block is malicious under the legacy peer policy.
pub const NETWORK_INGRESS_STATUS_DAG_BLOCK_MALICIOUS: u8 = 36;

/// The local finalized period advanced while a DAG-sync response was in flight.
pub const NETWORK_INGRESS_STATUS_DAG_SYNC_LOCAL_STALE: u8 = 37;

/// No DAG rejection action applies to an accepted or duplicate block.
pub const NETWORK_DAG_REJECTION_ACTION_NONE: u8 = 0;

/// Ignore the rejected block without mutating peer state.
pub const NETWORK_DAG_REJECTION_ACTION_IGNORE: u8 = 1;

/// Mark the peer DAG-unsynced and request DAG synchronization.
pub const NETWORK_DAG_REJECTION_ACTION_REQUEST_DAG_SYNC: u8 = 2;

/// Request pending DAG blocks once from an already-unsynced peer.
pub const NETWORK_DAG_REJECTION_ACTION_REQUEST_PENDING_DAG: u8 = 3;

/// Disconnect the peer without classifying it as malicious.
pub const NETWORK_DAG_REJECTION_ACTION_DISCONNECT: u8 = 4;

/// Report the peer as malicious and disconnect it.
pub const NETWORK_DAG_REJECTION_ACTION_MALICIOUS: u8 = 5;

const ERROR_DAG_SYNC_REQUEST_MALFORMED: &str = "NETWORK_DAG_SYNC_REQUEST_MALFORMED";

const ERROR_DAG_SYNC_REQUEST_THROTTLED: &str = "NETWORK_DAG_SYNC_REQUEST_THROTTLED";

const ERROR_DAG_PACKET_MALFORMED: &str = "NETWORK_DAG_PACKET_MALFORMED";

pub(super) const ERROR_DAG_BLOCK_REJECTED: &str = "NETWORK_DAG_BLOCK_REJECTED";

pub(super) const ERROR_DAG_BLOCK_IGNORED: &str = "NETWORK_DAG_BLOCK_IGNORED";

pub(super) const ERROR_DAG_BLOCK_SYNC_REQUESTED: &str = "NETWORK_DAG_BLOCK_SYNC_REQUESTED";

pub(super) const ERROR_DAG_BLOCK_DISCONNECT: &str = "NETWORK_DAG_BLOCK_DISCONNECT";

pub(super) const ERROR_DAG_BLOCK_MALICIOUS: &str = "NETWORK_DAG_BLOCK_MALICIOUS";

const ERROR_DAG_SYNC_PERIOD_AHEAD: &str = "NETWORK_DAG_SYNC_PERIOD_AHEAD";

const ERROR_DAG_SYNC_PERIOD_BEHIND: &str = "NETWORK_DAG_SYNC_PERIOD_BEHIND";

/// Transport facts for one canonical get-DAG-sync request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkGetDagSyncContext {
    pub transport_lane: u32,
    pub peer_id: [u8; 64],
    pub source_payload_id: u64,
    pub request_allowed: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkDagBlockIngressContext {
    pub transport_lane: u32,
    pub peer_id: [u8; 64],
    pub source_payload_id: u64,
    pub rebroadcast: bool,
    /// Whether tarcap currently considers this peer's DAG synchronized.
    pub peer_dag_synced: bool,
    /// Whether a full DAG-sync request may be started for this peer now.
    pub dag_sync_allowed: bool,
    /// Whether the local transaction pool has dropped transactions.
    pub transactions_dropped: bool,
    /// Whether a pending-DAG request is already outstanding for this peer.
    pub pending_dag_request: bool,
    /// Whether local PBFT synchronization suppresses add-stage peer actions.
    pub local_pbft_syncing: bool,
}

impl NetworkDagBlockIngressContext {
    /// Routes a sync response with its receipt identity. Gossip and peer request
    /// eligibility apply only to individual DAG-block ingress.
    pub fn sync_response(transport_lane: u32, peer_id: [u8; 64], source_payload_id: u64) -> Self {
        Self {
            transport_lane,
            peer_id,
            source_payload_id,
            rebroadcast: false,
            peer_dag_synced: false,
            dag_sync_allowed: false,
            transactions_dropped: false,
            pending_dag_request: false,
            local_pbft_syncing: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkDagBlockIngressReport {
    pub decision: NetworkIngressDecision,
    pub admission: Option<DagBlockIngressReport>,
    /// Exact peer-policy action selected from native rejection facts.
    pub rejection_action: u8,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkDagSyncIngressReport {
    pub decision: NetworkIngressDecision,
    pub request_period: u64,
    pub response_period: u64,
    /// Ordered transaction admissions committed before DAG blocks.
    pub transactions: Vec<TransactionPacketIngressReport>,
    pub blocks: Vec<DagBlockIngressReport>,
}

pub(super) fn plan_dag_block_rejection(
    context: &NetworkDagBlockIngressContext,
    reject_code: u32,
) -> Result<u8> {
    let action = match reject_code {
        DAG_VERIFY_REJECT_MISSING_TRANSACTION => {
            if context.dag_sync_allowed {
                NETWORK_DAG_REJECTION_ACTION_REQUEST_DAG_SYNC
            } else if context.transactions_dropped {
                NETWORK_DAG_REJECTION_ACTION_DISCONNECT
            } else {
                NETWORK_DAG_REJECTION_ACTION_MALICIOUS
            }
        }
        DAG_VERIFY_REJECT_MISSING_TIP => {
            // A completed sync is a snapshot. A later tip may still arrive out of order.
            if context.pending_dag_request || (context.peer_dag_synced && !context.dag_sync_allowed)
            {
                NETWORK_DAG_REJECTION_ACTION_IGNORE
            } else if context.peer_dag_synced {
                NETWORK_DAG_REJECTION_ACTION_REQUEST_DAG_SYNC
            } else {
                NETWORK_DAG_REJECTION_ACTION_REQUEST_PENDING_DAG
            }
        }
        DAG_VERIFY_REJECT_AHEAD_BLOCK | DAG_VERIFY_REJECT_FUTURE_BLOCK => {
            if context.peer_dag_synced {
                NETWORK_DAG_REJECTION_ACTION_DISCONNECT
            } else {
                NETWORK_DAG_REJECTION_ACTION_IGNORE
            }
        }
        DAG_VERIFY_REJECT_EXPIRED_BLOCK => NETWORK_DAG_REJECTION_ACTION_IGNORE,
        DAG_VERIFY_REJECT_ADD_BLOCK_METADATA => {
            if context.local_pbft_syncing || context.pending_dag_request {
                NETWORK_DAG_REJECTION_ACTION_IGNORE
            } else if context.peer_dag_synced {
                NETWORK_DAG_REJECTION_ACTION_MALICIOUS
            } else {
                NETWORK_DAG_REJECTION_ACTION_REQUEST_PENDING_DAG
            }
        }
        DAG_VERIFY_REJECT_INCORRECT_TRANSACTIONS_ESTIMATION
        | DAG_VERIFY_REJECT_BLOCK_TOO_BIG
        | DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION
        | DAG_VERIFY_REJECT_NOT_ELIGIBLE
        | DAG_VERIFY_REJECT_FAILED_TIPS_VERIFICATION => NETWORK_DAG_REJECTION_ACTION_MALICIOUS,
        _ => return Err(anyhow!("NETWORK_DAG_UNKNOWN_REJECT_CODE:{reject_code}")),
    };
    Ok(action)
}

impl ConsensusNetworkService {
    /// Serves one canonical get-DAG-sync request from a native DAG snapshot.
    ///
    /// Rust decodes and deduplicates requested hashes, asks the application
    /// owner for canonical non-finalized block/transaction bytes, encodes one
    /// exact DAG-sync response, and queues only the physical send leaf.
    pub fn ingest_get_dag_sync_request<F>(
        &self,
        context: NetworkGetDagSyncContext,
        request_rlp: &[u8],
        prepare: F,
    ) -> Result<NetworkIngressDecision>
    where
        F: FnOnce(Vec<H256>) -> Result<DagRuntimeNonFinalizedSyncPayload>,
    {
        if !context.request_allowed {
            return Ok(local_network_decision(
                context.source_payload_id,
                NETWORK_INGRESS_STATUS_DAG_SYNC_REQUEST_THROTTLED,
                ERROR_DAG_SYNC_REQUEST_THROTTLED,
            ));
        }
        let Some((request_period, hashes)) = decode_get_dag_sync_request(request_rlp) else {
            return Ok(local_network_decision(
                context.source_payload_id,
                NETWORK_INGRESS_STATUS_DAG_SYNC_REQUEST_MALFORMED,
                ERROR_DAG_SYNC_REQUEST_MALFORMED,
            ));
        };
        let payload = prepare(hashes)?;
        let response = encode_dag_sync_packet(request_period, &payload);
        Ok(self.lock_api()?.enqueue_dag_sync_response(
            &context,
            request_period,
            payload.period,
            response,
        ))
    }

    /// Selects a peer and queues one canonical pending-DAG request.
    pub fn request_pending_dag_blocks(
        &self,
        transport_lane: u32,
        source_payload_id: u64,
        facts: NetworkPendingDagBlocksRequestFacts,
        hashes: Vec<H256>,
    ) -> Result<NetworkIngressDecision> {
        let plan = self.plan_pending_dag_blocks_request(facts)?;
        if !plan.request_pending_dag_blocks || !plan.has_peer {
            return Ok(local_network_decision(
                source_payload_id,
                plan.status,
                &plan.error_code,
            ));
        }
        let mut packet = RlpStream::new_list(2);
        packet.append(&plan.request_period);
        packet.begin_list(hashes.len());
        for hash in hashes {
            packet.append(&hash);
        }
        Ok(self.lock_api()?.enqueue_pending_dag_request(
            transport_lane,
            source_payload_id,
            plan.peer_id,
            plan.request_period,
            packet.out().to_vec(),
        ))
    }

    /// Decodes one DAG-block packet and delegates authoritative admission once.
    pub fn ingest_dag_block_packet<F>(
        &self,
        context: NetworkDagBlockIngressContext,
        packet_rlp: &[u8],
        admit: F,
    ) -> Result<NetworkDagBlockIngressReport>
    where
        F: FnOnce(Vec<u8>, Vec<Vec<u8>>) -> Result<DagBlockIngressReport>,
    {
        self.ingest_dag_block_packet_observed(context, packet_rlp, &mut None, |block, txs, _| {
            admit(block, txs).map(|report| (report, None))
        })
    }

    pub(crate) fn ingest_dag_block_packet_observed<F>(
        &self,
        context: NetworkDagBlockIngressContext,
        packet_rlp: &[u8],
        trace: &mut Option<&mut dyn DagIngressTrace>,
        admit: F,
    ) -> Result<NetworkDagBlockIngressReport>
    where
        F: FnOnce(
            Vec<u8>,
            Vec<Vec<u8>>,
            &mut Option<&mut dyn DagIngressTrace>,
        ) -> Result<(DagBlockIngressReport, Option<Vec<H256>>)>,
    {
        let Some((transactions, block_rlp)) = observe_dag_ingress(
            trace,
            DagIngressStage::PacketDecode,
            || Ok(decode_dag_block_packet(packet_rlp)),
            |packet| {
                if packet.is_some() {
                    DagIngressDecision::Decoded
                } else {
                    DagIngressDecision::Malformed
                }
            },
        )?
        else {
            return Ok(NetworkDagBlockIngressReport {
                decision: local_network_decision(
                    context.source_payload_id,
                    NETWORK_INGRESS_STATUS_DAG_PACKET_MALFORMED,
                    ERROR_DAG_PACKET_MALFORMED,
                ),
                admission: None,
                rejection_action: NETWORK_DAG_REJECTION_ACTION_MALICIOUS,
            });
        };
        let (admission, attachment_hashes) = admit(block_rlp, transactions.clone(), trace)?;
        let (decision, rejection_action) = if admission.accepted || admission.duplicate {
            let mut api = self.lock_api()?;
            let decision = if let Some(hashes) = attachment_hashes {
                api.enqueue_dag_block_effects(&context, &admission, hashes.into_iter().map(Ok))?
            } else {
                let hashes = transactions.iter().map(|transaction| {
                    LegacyTransactionEnvelope::decode(transaction)
                        .context("NETWORK_DAG_TRANSACTION_DECODE")
                        .map(|envelope| envelope.hash)
                });
                api.enqueue_dag_block_effects(&context, &admission, hashes)?
            };
            (decision, NETWORK_DAG_REJECTION_ACTION_NONE)
        } else {
            self.lock_api()?
                .plan_dag_block_rejection_decision(&context, admission.reject_code)?
        };
        Ok(NetworkDagBlockIngressReport {
            decision,
            admission: Some(admission),
            rejection_action,
        })
    }

    /// Sequentially admits a canonical DAG-sync packet with partial commits.
    pub fn ingest_dag_sync_packet<F>(
        &self,
        context: NetworkDagBlockIngressContext,
        packet_rlp: &[u8],
        owner_period: Option<u64>,
        admit: F,
    ) -> Result<NetworkDagSyncIngressReport>
    where
        F: FnOnce(Vec<Vec<u8>>, Vec<Vec<u8>>) -> Result<crate::DagSyncIngressReport>,
    {
        self.ingest_dag_sync_packet_observed(
            context,
            packet_rlp,
            owner_period,
            &mut None,
            |transactions, blocks, _| admit(transactions.as_slice().to_vec(), blocks),
        )
    }

    pub(crate) fn ingest_dag_sync_packet_observed<F>(
        &self,
        context: NetworkDagBlockIngressContext,
        packet_rlp: &[u8],
        owner_period: Option<u64>,
        trace: &mut Option<&mut dyn DagIngressTrace>,
        admit: F,
    ) -> Result<NetworkDagSyncIngressReport>
    where
        F: FnOnce(
            &mut std::vec::IntoIter<Vec<u8>>,
            Vec<Vec<u8>>,
            &mut Option<&mut dyn DagIngressTrace>,
        ) -> Result<crate::DagSyncIngressReport>,
    {
        let decoded = observe_dag_ingress(
            trace,
            DagIngressStage::PacketDecode,
            || {
                let Some((request_period, response_period, transactions, blocks)) =
                    decode_dag_sync_packet(packet_rlp)
                else {
                    return Ok(Err((0, 0)));
                };
                if let Some(period) = owner_period {
                    let mut canonical = RlpStream::new_list(4);
                    canonical.append(&request_period).append(&response_period);
                    for values in [&transactions, &blocks] {
                        canonical.begin_list(values.len());
                        for value in values {
                            canonical.append_raw(value, 1);
                        }
                    }
                    if canonical.out().as_ref() != packet_rlp || request_period > period {
                        return Ok(Err((request_period, response_period)));
                    }
                }
                Ok(Ok((request_period, response_period, transactions, blocks)))
            },
            |packet| {
                if packet.is_ok() {
                    DagIngressDecision::Decoded
                } else {
                    DagIngressDecision::Malformed
                }
            },
        )?;
        let (request_period, response_period, transactions, blocks) = match decoded {
            Ok(packet) => packet,
            Err((request_period, response_period)) => {
                return Ok(NetworkDagSyncIngressReport {
                    decision: local_network_decision(
                        context.source_payload_id,
                        NETWORK_INGRESS_STATUS_DAG_PACKET_MALFORMED,
                        ERROR_DAG_PACKET_MALFORMED,
                    ),
                    request_period,
                    response_period,
                    transactions: Vec::new(),
                    blocks: Vec::new(),
                });
            }
        };
        if response_period > request_period {
            return Ok(NetworkDagSyncIngressReport {
                decision: local_network_decision(
                    context.source_payload_id,
                    NETWORK_INGRESS_STATUS_DAG_SYNC_PERIOD_AHEAD,
                    ERROR_DAG_SYNC_PERIOD_AHEAD,
                ),
                request_period,
                response_period,
                transactions: Vec::new(),
                blocks: Vec::new(),
            });
        }
        if response_period < request_period {
            return Ok(NetworkDagSyncIngressReport {
                decision: local_network_decision(
                    context.source_payload_id,
                    NETWORK_INGRESS_STATUS_DAG_SYNC_PERIOD_BEHIND,
                    ERROR_DAG_SYNC_PERIOD_BEHIND,
                ),
                request_period,
                response_period,
                transactions: Vec::new(),
                blocks: Vec::new(),
            });
        }
        if owner_period.is_some_and(|period| request_period < period) {
            return Ok(NetworkDagSyncIngressReport {
                decision: local_network_decision(
                    context.source_payload_id,
                    NETWORK_INGRESS_STATUS_DAG_SYNC_LOCAL_STALE,
                    "PRODUCTION_DAG_SYNC_PREDECESSOR_CHANGED",
                ),
                request_period,
                response_period,
                transactions: Vec::new(),
                blocks: Vec::new(),
            });
        }
        // Only native admission consumes the iterator. External callbacks get a
        // copy, so their reports cannot substitute hashes for the wire bytes.
        let count = transactions.len();
        let mut tail = transactions.into_iter();
        let native = admit(&mut tail, blocks, trace)?;
        let transaction_reports = native.transactions;
        let checked = transaction_reports
            .iter()
            .take(count - tail.len())
            .map(|tx| Ok(tx.submission.transaction_hash));
        // Decode the rejected packet's untouched suffix as effects are applied.
        let hashes = checked.chain(tail.map(|transaction| {
            LegacyTransactionEnvelope::decode(&transaction)
                .context("NETWORK_DAG_SYNC_TRANSACTION_DECODE")
                .map(|envelope| envelope.hash)
        }));
        let reports = native.blocks;
        let mut decision = self
            .lock_api()?
            .enqueue_dag_sync_ingress_effects(&context, &reports, hashes)?;
        if !native.accepted {
            decision.status = NETWORK_INGRESS_STATUS_DAG_BLOCK_REJECTED;
            decision.error_code = ERROR_DAG_BLOCK_REJECTED.to_owned();
        }
        Ok(NetworkDagSyncIngressReport {
            decision,
            request_period,
            response_period,
            transactions: transaction_reports,
            blocks: reports,
        })
    }
}
