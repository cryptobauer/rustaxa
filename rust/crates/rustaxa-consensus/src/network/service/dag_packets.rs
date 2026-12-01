//! Decodes and validates DAG packets and applies block and sync ingress effects.

use super::*;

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

type DecodedDagSyncPacket = (u64, u64, Vec<Vec<u8>>, Vec<Vec<u8>>);

pub(super) fn decode_get_dag_sync_request(packet_rlp: &[u8]) -> Option<(u64, Vec<H256>)> {
    let packet = Rlp::new(packet_rlp);
    if packet.item_count().ok()? != 2 {
        return None;
    }
    let request_period = packet.val_at(0).ok()?;
    let hashes = packet.at(1).ok()?;
    if !hashes.is_list() {
        return None;
    }
    let mut unique = HashSet::new();
    let mut ordered = Vec::new();
    for index in 0..hashes.item_count().ok()? {
        let hash = hashes.val_at::<H256>(index).ok()?;
        if unique.insert(hash) {
            ordered.push(hash);
        }
    }
    Some((request_period, ordered))
}

fn encode_dag_sync_packet(
    request_period: u64,
    payload: &DagRuntimeNonFinalizedSyncPayload,
) -> Vec<u8> {
    let mut packet = RlpStream::new_list(4);
    packet.append(&request_period);
    packet.append(&payload.period);
    packet.begin_list(payload.storage.transactions.len());
    for transaction in &payload.storage.transactions {
        packet.append_raw(&transaction.tx_rlp, 1);
    }
    packet.begin_list(payload.storage.blocks.len());
    for block in &payload.storage.blocks {
        packet.append_raw(&block.block_rlp, 1);
    }
    packet.out().to_vec()
}

fn decode_rlp_list_raw(value: &Rlp<'_>) -> Option<Vec<Vec<u8>>> {
    if !value.is_list() {
        return None;
    }
    (0..value.item_count().ok()?)
        .map(|index| value.at(index).ok().map(|item| item.as_raw().to_vec()))
        .collect()
}

pub(super) fn decode_dag_block_packet(packet_rlp: &[u8]) -> Option<(Vec<Vec<u8>>, Vec<u8>)> {
    let packet = Rlp::new(packet_rlp);
    if packet.item_count().ok()? != 2 {
        return None;
    }
    let transactions = decode_rlp_list_raw(&packet.at(0).ok()?)?;
    let block = packet.at(1).ok()?.as_raw().to_vec();
    Some((transactions, block))
}

fn decode_dag_sync_packet(packet_rlp: &[u8]) -> Option<DecodedDagSyncPacket> {
    let packet = Rlp::new(packet_rlp);
    if packet.item_count().ok()? != 4 {
        return None;
    }
    Some((
        packet.val_at(0).ok()?,
        packet.val_at(1).ok()?,
        decode_rlp_list_raw(&packet.at(2).ok()?)?,
        decode_rlp_list_raw(&packet.at(3).ok()?)?,
    ))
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
            if context.peer_dag_synced && context.dag_sync_allowed {
                NETWORK_DAG_REJECTION_ACTION_REQUEST_DAG_SYNC
            } else if context.peer_dag_synced {
                NETWORK_DAG_REJECTION_ACTION_MALICIOUS
            } else if context.pending_dag_request {
                NETWORK_DAG_REJECTION_ACTION_IGNORE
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
        let Some((transactions, block_rlp)) = decode_dag_block_packet(packet_rlp) else {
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
        let admission = admit(block_rlp, transactions.clone())?;
        let (decision, rejection_action) = if admission.accepted || admission.duplicate {
            (
                self.lock_api()?
                    .enqueue_dag_block_effects(&context, &admission, &transactions)?,
                NETWORK_DAG_REJECTION_ACTION_NONE,
            )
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
        let Some((request_period, response_period, transactions, blocks)) =
            decode_dag_sync_packet(packet_rlp)
        else {
            return Ok(NetworkDagSyncIngressReport {
                decision: local_network_decision(
                    context.source_payload_id,
                    NETWORK_INGRESS_STATUS_DAG_PACKET_MALFORMED,
                    ERROR_DAG_PACKET_MALFORMED,
                ),
                request_period: 0,
                response_period: 0,
                transactions: Vec::new(),
                blocks: Vec::new(),
            });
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
        }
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
        let native = admit(transactions.clone(), blocks)?;
        let transaction_reports = native.transactions;
        let reports = native.blocks;
        let mut decision =
            self.lock_api()?
                .enqueue_dag_sync_ingress_effects(&context, &reports, &transactions)?;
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
