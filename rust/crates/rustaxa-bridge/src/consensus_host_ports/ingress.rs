//! Adapts transaction and DAG packets to the network client bound to the application.

use super::external_evm::ExternalEvmPortAdapter;
use crate::application_host_bridge::application_host_ffi::*;
use crate::dag_transaction_service::{
    public_transaction_report_to_ffi, public_transaction_request_to_native,
};
use crate::ffi::{rustaxa_ffi, BridgeConsensusNetworkApi};
use crate::network::to_bridge_network_ingress_decision;
use anyhow::Result;

/// Returns the adaptive gas bid from the application-bound network API.
pub fn consensus_network_transaction_gas_price_bid(
    network: &BridgeConsensusNetworkApi,
) -> Result<[u8; 32]> {
    crate::ffi::dispatch_client!(network, NetworkBackend, api, {
        api.transaction_gas_price_bid()
    })
}

/// Submits one host-signed network transaction without escaping to the root.
pub fn consensus_network_submit_transaction(
    network: &BridgeConsensusNetworkApi,
    request: rustaxa_ffi::PublicTransactionSubmissionRequest,
) -> Result<rustaxa_ffi::PublicTransactionSubmissionReport> {
    crate::ffi::dispatch_client!(network, NetworkBackend, api, {
        Ok(public_transaction_report_to_ffi(
            api.submit_transaction_from_native_state(public_transaction_request_to_native(
                request,
            ))?,
        ))
    })
}

/// Routes one canonical packet through native limits, admission, facts, and effects.
pub fn consensus_network_ingest_transaction_packet(
    network: &BridgeConsensusNetworkApi,
    request: rustaxa_ffi::NetworkTransactionPacketRequest,
) -> Result<rustaxa_ffi::NetworkTransactionPacketReport> {
    crate::ffi::dispatch_client!(network, NetworkBackend, api, {
        let context = rustaxa_consensus::NetworkTransactionPacketContext {
            transport_lane: request.transport_lane,
            peer_id: request.peer_id,
            source_payload_id: request.source_payload_id,
        };
        let policy = rustaxa_consensus::PublicTransactionSubmissionRequest {
            transaction_rlp: Vec::new(),
            expected_chain_id: request.expected_chain_id,
            maximum_gas_limit: request.maximum_gas_limit,
            minimum_gas_price: ethereum_types::U256::from_big_endian(&request.minimum_gas_price),
            last_block_number: request.last_block_number,
            cornus_active: request.cornus_active,
        };
        let report = api.ingest_transaction_packet(context, &request.packet_rlp, policy)?;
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

fn dag_ingress_context(
    request: &rustaxa_ffi::NetworkDagPacketRequest,
    rebroadcast: bool,
) -> rustaxa_consensus::NetworkDagBlockIngressContext {
    rustaxa_consensus::NetworkDagBlockIngressContext {
        transport_lane: request.transport_lane,
        peer_id: request.peer_id,
        source_payload_id: request.source_payload_id,
        rebroadcast,
        peer_dag_synced: request.peer_dag_synced,
        dag_sync_allowed: request.dag_sync_allowed,
        transactions_dropped: request.transactions_dropped,
        pending_dag_request: request.pending_dag_request,
        local_pbft_syncing: request.local_pbft_syncing,
    }
}

fn dag_packet_policy(
    request: &rustaxa_ffi::NetworkDagPacketRequest,
    transaction_rlp: Vec<u8>,
) -> rustaxa_consensus::PublicTransactionSubmissionRequest {
    rustaxa_consensus::PublicTransactionSubmissionRequest {
        transaction_rlp,
        expected_chain_id: request.expected_chain_id,
        maximum_gas_limit: request.maximum_gas_limit,
        minimum_gas_price: ethereum_types::U256::from_big_endian(&request.minimum_gas_price),
        last_block_number: request.last_block_number,
        cornus_active: request.cornus_active,
    }
}

/// Routes one canonical DAG-block packet through native verification/admission.
pub fn consensus_network_ingest_dag_block_packet(
    network: &BridgeConsensusNetworkApi,
    request: rustaxa_ffi::NetworkDagPacketRequest,
    external_evm: &cxx::UniquePtr<ExternalEvmPort>,
) -> Result<rustaxa_ffi::NetworkDagBlockIngressReport> {
    use crate::ffi::NetworkBackend;
    let context = dag_ingress_context(&request, request.rebroadcast);
    let report = match &network.0 {
        NetworkBackend::Historical(network) => {
            let external_evm = ExternalEvmPortAdapter::required(external_evm)?;
            network.ingest_dag_block_packet(context, &request.packet_rlp, &external_evm)?
        }
        NetworkBackend::Production(client) => {
            client.ingest_dag_block_packet(context, &request.packet_rlp)?
        }
    };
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

/// Routes one canonical DAG-sync packet with native sequential partial commits.
pub fn consensus_network_ingest_dag_sync_packet(
    network: &BridgeConsensusNetworkApi,
    request: rustaxa_ffi::NetworkDagPacketRequest,
    external_evm: &cxx::UniquePtr<ExternalEvmPort>,
) -> Result<rustaxa_ffi::NetworkDagSyncIngressReport> {
    use crate::ffi::NetworkBackend;
    let context = dag_ingress_context(&request, false);
    let policy = dag_packet_policy(&request, Vec::new());
    let report = match &network.0 {
        NetworkBackend::Historical(network) => {
            let external_evm = ExternalEvmPortAdapter::required(external_evm)?;
            network.ingest_dag_sync_packet(
                context,
                &request.packet_rlp,
                policy,
                &external_evm,
                None,
            )?
        }
        NetworkBackend::Production(client) => {
            client.ingest_dag_sync_packet(context, &request.packet_rlp, policy)?
        }
    };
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
