//! Adapts transaction and DAG packets to the network client bound to the application.

use crate::dag_transaction_service::public_transaction_report_to_ffi;
use crate::ffi::{rustaxa_ffi, BridgeConsensusNetworkApi};
use crate::network::to_bridge_network_ingress_decision;
use anyhow::{Context, Result};
use rustaxa_network::{
    events::{NetworkEvent, PacketSource, PacketStore, StorePacketError},
    packet::{dag_packet_order, DagPacketOrder, PacketType},
    peers::{PeerRef, SessionId},
};
use rustaxa_types::ethereum::NodeId;

/// Returns the adaptive gas bid from the application-bound network API.
pub fn consensus_network_transaction_gas_price_bid(
    network: &BridgeConsensusNetworkApi,
) -> Result<[u8; 32]> {
    network.0.transaction_gas_price_bid()
}

/// Submits one host-signed network transaction without escaping to the root.
pub fn consensus_network_submit_transaction(
    network: &BridgeConsensusNetworkApi,
    transaction_rlp: Vec<u8>,
) -> Result<rustaxa_ffi::PublicTransactionSubmissionReport> {
    Ok(public_transaction_report_to_ffi(
        network
            .0
            .submit_transaction_from_native_state(transaction_rlp)?,
    ))
}

const CONTROL_BYTE_LIMIT: usize = 1024 * 1024;

pub(crate) struct IngressStores {
    transactions: std::sync::Arc<PacketStore>,
    status: std::sync::Arc<PacketStore>,
    next_votes: std::sync::Arc<PacketStore>,
    pillar_requests: std::sync::Arc<PacketStore>,
    sync_requests: std::sync::Arc<PacketStore>,
    block_bundles: std::sync::Arc<PacketStore>,
    dag_bundles: std::sync::Arc<PacketStore>,
    votes: [std::sync::Arc<PacketStore>; 2],
}

impl IngressStores {
    pub(crate) fn new() -> Result<Self> {
        Ok(Self {
            transactions: PacketStore::new(128, 64 * 1024 * 1024)?,
            status: PacketStore::new(128, CONTROL_BYTE_LIMIT)?,
            next_votes: PacketStore::new(128, CONTROL_BYTE_LIMIT)?,
            pillar_requests: PacketStore::new(128, CONTROL_BYTE_LIMIT)?,
            sync_requests: PacketStore::new(128, CONTROL_BYTE_LIMIT)?,
            block_bundles: PacketStore::new(128, 64 * 1024 * 1024)?,
            dag_bundles: PacketStore::new(128, 64 * 1024 * 1024)?,
            votes: [
                PacketStore::new(128, 64 * 1024 * 1024)?,
                PacketStore::new(128, 64 * 1024 * 1024)?,
            ],
        })
    }

    fn store(&self, packet_type: PacketType) -> &std::sync::Arc<PacketStore> {
        match packet_type {
            PacketType::StatusPacket => &self.status,
            PacketType::GetNextVotesSyncPacket => &self.next_votes,
            PacketType::GetPillarVotesBundlePacket => &self.pillar_requests,
            PacketType::GetPbftSyncPacket | PacketType::GetDagSyncPacket => &self.sync_requests,
            PacketType::PbftBlocksBundlePacket | PacketType::PbftSyncPacket => &self.block_bundles,
            PacketType::DagSyncPacket | PacketType::DagBlockPacket => &self.dag_bundles,
            PacketType::VotePacket | PacketType::VotesBundlePacket => &self.votes[0],
            PacketType::PillarVotePacket | PacketType::PillarVotesBundlePacket => &self.votes[1],
            _ => &self.transactions,
        }
    }
}

/// Owns one retained packet during C++ priority scheduling, or a receive rejection.
pub enum BridgeIngressPacket {
    Retained(NetworkEvent, Option<DagPacketOrder>),
    Capacity,
    Malformed,
}

impl BridgeIngressPacket {
    /// Reports reservation status and the available DAG scheduler fields.
    pub fn retention_status(&self) -> rustaxa_ffi::NetworkPacketRetention {
        let (status, dag) = match self {
            Self::Retained(_, dag) => (0, *dag),
            Self::Capacity => (1, None),
            Self::Malformed => (2, None),
        };
        rustaxa_ffi::NetworkPacketRetention {
            status,
            dag_order_found: dag.is_some(),
            dag_level: dag.map_or(0, |order| order.level),
            dag_signature: dag.map_or([0; 65], |order| order.signature),
        }
    }
}

/// Stores the canonical bytes and the source session without decoding the packet.
pub fn retain_ingress_packet(
    network: &BridgeConsensusNetworkApi,
    transport_lane: u32,
    packet_type: u8,
    peer_id: [u8; 64],
    session_id: u64,
    packet_rlp: &[u8],
) -> Result<Box<BridgeIngressPacket>> {
    let source = PacketSource {
        peer: PeerRef::new(NodeId::new(peer_id), SessionId(session_id)),
        capability_version: transport_lane,
        packet_type: PacketType::try_from(packet_type)?,
        packet_id: 0,
    };
    // These control packets contain only fixed-width scalars and a genesis hash.
    let is_control = matches!(
        source.packet_type,
        PacketType::StatusPacket
            | PacketType::GetNextVotesSyncPacket
            | PacketType::GetPillarVotesBundlePacket
            | PacketType::GetPbftSyncPacket
    );
    if is_control && packet_rlp.len() > CONTROL_BYTE_LIMIT {
        return Ok(Box::new(BridgeIngressPacket::Malformed));
    }
    let kind = source.packet_type;
    let packet = match network
        .1
        .store(source.packet_type)
        .store(source, packet_rlp)
    {
        Ok(packet) => {
            let order = if kind == PacketType::DagBlockPacket {
                dag_packet_order(packet_rlp)
            } else {
                None
            };
            BridgeIngressPacket::Retained(packet, order)
        }
        Err(StorePacketError::Reserve(_) | StorePacketError::ByteLimit) => {
            BridgeIngressPacket::Capacity
        }
        Err(error) => return Err(error.into()),
    };
    Ok(Box::new(packet))
}

/// Adds the source ID assigned by the priority scheduler before enqueue.
pub fn set_ingress_packet_id(packet: &mut BridgeIngressPacket, source_payload_id: u64) {
    if let BridgeIngressPacket::Retained(event, _) = packet {
        event.set_packet_id(source_payload_id);
    }
}

impl BridgeIngressPacket {
    /// Checks the source session and family before opening the packet.
    pub(crate) fn dispatch<T>(
        self: Box<Self>,
        current_session_id: u64,
        packet_type: PacketType,
        consume: impl FnOnce(&PacketSource, &[u8]) -> Result<T>,
    ) -> Result<T> {
        let Self::Retained(packet, _) = *self else {
            anyhow::bail!("INGRESS_PACKET_NOT_RETAINED");
        };
        packet
            .dispatch(
                |source| {
                    source.peer.session == SessionId(current_session_id)
                        && source.packet_type == packet_type
                },
                consume,
            )?
            .context("INGRESS_PACKET_SOURCE_MISMATCH")?
    }
}

/// Dispatches retained transaction bytes to the native application owner.
pub fn consensus_network_ingest_transaction_packet(
    network: &BridgeConsensusNetworkApi,
    packet: Box<BridgeIngressPacket>,
    current_session_id: u64,
) -> Result<rustaxa_ffi::NetworkTransactionPacketReport> {
    let report = packet.dispatch(
        current_session_id,
        PacketType::TransactionPacket,
        |source, payload| {
            network.0.ingest_transaction_packet(
                rustaxa_consensus::NetworkTransactionPacketContext {
                    transport_lane: source.capability_version,
                    peer_id: source.peer.node.0.to_fixed_bytes(),
                    source_payload_id: source.packet_id,
                },
                payload,
            )
        },
    )?;
    Ok(rustaxa_ffi::NetworkTransactionPacketReport {
        decision: to_bridge_network_ingress_decision(report.decision),
        transactions: report
            .transactions
            .into_iter()
            .map(transaction_packet_member_to_ffi)
            .collect(),
        extra_transaction_hashes: report
            .extra_transaction_hashes
            .into_iter()
            .map(|hash| rustaxa_ffi::DagHash { hash })
            .collect(),
    })
}

fn dag_block_ingress_report_to_ffi(
    report: rustaxa_consensus::DagBlockIngressReport,
) -> rustaxa_ffi::DagBlockIngressReport {
    rustaxa_ffi::DagBlockIngressReport {
        block_hash: report.block_hash.into(),
        block_level: report.block_level,
        accepted: report.accepted,
        duplicate: report.duplicate,
        reject_code: report.reject_code,
        observe_block: report.observe_block,
        gossip_block: report.gossip_block,
        block_rlp: report.block_rlp,
    }
}

fn transaction_packet_member_to_ffi(
    member: rustaxa_consensus::TransactionPacketIngressReport,
) -> rustaxa_ffi::NetworkTransactionPacketMemberReport {
    rustaxa_ffi::NetworkTransactionPacketMemberReport {
        submission: public_transaction_report_to_ffi(member.submission),
        observe_transaction: member.observe_transaction,
        transaction_rlp: member.transaction_rlp,
    }
}

/// Routes a retained DAG-block packet through native verification and admission.
pub fn consensus_network_ingest_dag_block_packet(
    network: &BridgeConsensusNetworkApi,
    request: rustaxa_ffi::NetworkDagPacketRequest,
    packet: Box<BridgeIngressPacket>,
    current_session_id: u64,
) -> Result<rustaxa_ffi::NetworkDagBlockIngressReport> {
    let report = packet.dispatch(
        current_session_id,
        PacketType::DagBlockPacket,
        |source, rlp| {
            let context = rustaxa_consensus::NetworkDagBlockIngressContext {
                transport_lane: source.capability_version,
                peer_id: source.peer.node.0.to_fixed_bytes(),
                source_payload_id: source.packet_id,
                rebroadcast: request.rebroadcast,
                peer_dag_synced: request.peer_dag_synced,
                dag_sync_allowed: request.dag_sync_allowed,
                transactions_dropped: request.transactions_dropped,
                pending_dag_request: request.pending_dag_request,
                local_pbft_syncing: request.local_pbft_syncing,
            };
            network.0.ingest_dag_block_packet(context, rlp)
        },
    )?;
    Ok(dag_block_packet_to_ffi(report))
}

fn dag_block_packet_to_ffi(
    report: rustaxa_consensus::NetworkDagBlockIngressReport,
) -> rustaxa_ffi::NetworkDagBlockIngressReport {
    let admission_found = report.admission.is_some();
    rustaxa_ffi::NetworkDagBlockIngressReport {
        decision: to_bridge_network_ingress_decision(report.decision),
        admission_found,
        admission: report
            .admission
            .map(dag_block_ingress_report_to_ffi)
            .unwrap_or_default(),
        rejection_action: report.rejection_action,
    }
}

/// Routes a retained DAG-sync packet with native sequential partial commits.
pub fn consensus_network_ingest_dag_sync_packet(
    network: &BridgeConsensusNetworkApi,
    packet: Box<BridgeIngressPacket>,
    current_session_id: u64,
) -> Result<rustaxa_ffi::NetworkDagSyncIngressReport> {
    let report = packet.dispatch(
        current_session_id,
        PacketType::DagSyncPacket,
        |source, rlp| {
            let context = rustaxa_consensus::NetworkDagBlockIngressContext::sync_response(
                source.capability_version,
                source.peer.node.0.to_fixed_bytes(),
                source.packet_id,
            );
            network.0.ingest_dag_sync_packet(context, rlp)
        },
    )?;
    Ok(dag_sync_packet_to_ffi(report))
}

fn dag_sync_packet_to_ffi(
    report: rustaxa_consensus::NetworkDagSyncIngressReport,
) -> rustaxa_ffi::NetworkDagSyncIngressReport {
    rustaxa_ffi::NetworkDagSyncIngressReport {
        decision: to_bridge_network_ingress_decision(report.decision),
        request_period: report.request_period,
        response_period: report.response_period,
        transactions: report
            .transactions
            .into_iter()
            .map(transaction_packet_member_to_ffi)
            .collect(),
        blocks: report
            .blocks
            .into_iter()
            .map(dag_block_ingress_report_to_ffi)
            .collect(),
    }
}
