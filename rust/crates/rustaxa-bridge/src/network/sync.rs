//! Translates status and synchronization requests and their native results.

use super::{
    pbft_sync_ingress_step_to_ffi, slashing_submitters_to_domain,
    to_bridge_network_ingress_decision,
};
use crate::ffi::{rustaxa_ffi, BridgeConsensusNetworkApi};

fn to_domain_network_pbft_sync_peer_candidate(
    candidate: rustaxa_ffi::NetworkPbftSyncPeerCandidate,
) -> rustaxa_consensus::NetworkPbftSyncPeerCandidate {
    rustaxa_consensus::NetworkPbftSyncPeerCandidate {
        peer_id: candidate.peer_id,
        pbft_chain_size: candidate.pbft_chain_size,
        dag_level: candidate.dag_level,
        is_light_node: candidate.is_light_node,
        light_node_history: candidate.light_node_history,
        peer_dag_synced: candidate.peer_dag_synced,
        peer_dag_syncing: candidate.peer_dag_syncing,
        dag_sync_allowed: candidate.dag_sync_allowed,
    }
}

fn to_domain_network_pending_dag_blocks_request_facts(
    value: rustaxa_ffi::NetworkPendingDagBlocksRequestFacts,
) -> rustaxa_consensus::NetworkPendingDagBlocksRequestFacts {
    rustaxa_consensus::NetworkPendingDagBlocksRequestFacts {
        local_pbft_syncing_period: value.local_pbft_syncing_period,
        has_explicit_peer: value.has_explicit_peer,
        explicit_peer: to_domain_network_pbft_sync_peer_candidate(value.explicit_peer),
        candidates: value
            .candidates
            .into_iter()
            .map(to_domain_network_pbft_sync_peer_candidate)
            .collect(),
    }
}

impl BridgeConsensusNetworkApi {
    /// Atomically selects a serviceable peer and starts one native PBFT-sync generation.
    pub fn consensus_network_begin_pbft_sync(
        &self,
        request: rustaxa_ffi::NetworkPbftSyncStartRequest,
    ) -> anyhow::Result<rustaxa_ffi::NetworkPbftSyncStartOutcome> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let outcome = api.begin_pbft_sync(rustaxa_consensus::NetworkPbftSyncStartRequest {
                start: request.start,
                now_ms: request.now_ms,
                local_pbft_synced_period: request.local_pbft_synced_period,
                local_pbft_chain_size: request.local_pbft_chain_size,
                candidates: request
                    .candidates
                    .into_iter()
                    .map(to_domain_network_pbft_sync_peer_candidate)
                    .collect(),
            })?;
            Ok(rustaxa_ffi::NetworkPbftSyncStartOutcome {
                status: outcome.status,
                error_code: outcome.error_code,
                started: outcome.started,
                has_peer: outcome.has_peer,
                peer_id: outcome.peer_id,
                peer_pbft_chain_size: outcome.peer_pbft_chain_size,
                request_period: outcome.request_period,
                generation: outcome.generation,
                deep_syncing: outcome.deep_syncing,
                enable_snapshot_creation: outcome.enable_snapshot_creation,
            })
        })
    }

    /// Decodes canonical status bytes into typed peer bookkeeping and exact follow-up transport.
    pub fn consensus_network_ingest_status_packet(
        &self,
        request: rustaxa_ffi::NetworkStatusPacketRequest,
    ) -> anyhow::Result<rustaxa_ffi::NetworkStatusPacketReport> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let outcome =
                api.ingest_status_packet(rustaxa_consensus::NetworkStatusPacketRequest {
                    peer_id: request.peer_id,
                    packet_rlp: request.packet_rlp,
                    source_peer_ready: request.source_peer_ready,
                    local_pbft_synced_period: request.local_pbft_synced_period,
                    local_pbft_period: request.local_pbft_period,
                    local_pbft_round: request.local_pbft_round,
                    peer_dag_synced: request.peer_dag_synced,
                })?;
            Ok(rustaxa_ffi::NetworkStatusPacketReport {
                status: outcome.status,
                error_code: outcome.error_code,
                malicious: outcome.malicious,
                initial: outcome.initial,
                accept_peer: outcome.accept_peer,
                disconnect_peer: outcome.disconnect_peer,
                peer_pbft_chain_size: outcome.peer_pbft_chain_size,
                peer_pbft_period: outcome.peer_pbft_period,
                peer_pbft_round: outcome.peer_pbft_round,
                peer_dag_level: outcome.peer_dag_level,
                peer_syncing: outcome.peer_syncing,
                peer_is_light_node: outcome.peer_is_light_node,
                peer_light_node_history: outcome.peer_light_node_history,
                node_major_version: outcome.node_major_version,
                node_minor_version: outcome.node_minor_version,
                node_patch_version: outcome.node_patch_version,
                request_pbft_sync: outcome.request_pbft_sync,
                request_pending_dag_blocks: outcome.request_pending_dag_blocks,
                request_next_votes: outcome.request_next_votes,
                next_votes_period: outcome.next_votes_period,
                next_votes_round: outcome.next_votes_round,
                next_votes_request_rlp: outcome.next_votes_request_rlp,
                sync_generation: outcome.sync_generation,
            })
        })
    }

    /// Builds canonical status bytes from native immutable identity and lock-coherent sync state.
    pub fn consensus_network_build_status_packet(
        &self,
        request: rustaxa_ffi::NetworkStatusPacketBuildRequest,
    ) -> anyhow::Result<rustaxa_ffi::NetworkStatusPacketBuildOutcome> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let outcome =
                api.build_status_packet(rustaxa_consensus::NetworkStatusPacketBuildRequest {
                    initial: request.initial,
                    local_pbft_chain_size: request.local_pbft_chain_size,
                    local_pbft_round: request.local_pbft_round,
                    local_dag_level: request.local_dag_level,
                })?;
            Ok(rustaxa_ffi::NetworkStatusPacketBuildOutcome {
                status: outcome.status,
                error_code: outcome.error_code,
                packet_rlp: outcome.packet_rlp,
            })
        })
    }

    /// Applies source, activity, stop, disconnect, or timer-expiry work to one
    /// generation; unknown kinds fail without mutation.
    pub fn consensus_network_apply_pbft_sync_command(
        &self,
        request: rustaxa_ffi::NetworkPbftSyncCommand,
    ) -> anyhow::Result<rustaxa_ffi::NetworkPbftSyncCommandOutcome> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let outcome =
                api.apply_pbft_sync_command(rustaxa_consensus::NetworkPbftSyncCommandRequest {
                    kind: request.kind,
                    now_ms: request.now_ms,
                    generation: request.generation,
                    peer_id: request.peer_id,
                    source: request.source,
                    reason: request.reason,
                    sync_queue_size: request.sync_queue_size,
                    syncing_period: request.syncing_period,
                    finalized_period: request.finalized_period,
                    remote_period: request.remote_period,
                    sync_level_size: request.sync_level_size,
                    retry_count: request.retry_count,
                    retry_delay_ms: request.retry_delay_ms,
                })?;
            Ok(rustaxa_ffi::NetworkPbftSyncCommandOutcome {
                accepted: outcome.accepted,
                active: outcome.active,
                stopped: outcome.stopped,
                expired: outcome.expired,
                restart_sync: outcome.restart_sync,
                retry: outcome.retry,
                request_next: outcome.request_next,
                request_pending_dag_if_idle: outcome.request_pending_dag_if_idle,
                deep_syncing: outcome.deep_syncing,
                generation: outcome.generation,
                error_code: outcome.error_code,
            })
        })
    }

    /// Selects the pending-DAG peer and queues canonical non-finalized hashes.
    pub fn consensus_network_request_pending_dag_blocks(
        &self,
        transport_lane: u32,
        source_payload_id: u64,
        facts: rustaxa_ffi::NetworkPendingDagBlocksRequestFacts,
    ) -> anyhow::Result<rustaxa_ffi::NetworkIngressDecision> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            Ok(to_bridge_network_ingress_decision(
                api.request_pending_dag_blocks(
                    transport_lane,
                    source_payload_id,
                    to_domain_network_pending_dag_blocks_request_facts(facts),
                )?,
            ))
        })
    }

    /// Routes canonical get-PBFT-sync bytes through native range validation,
    /// snapshotting, storage reads, packet encoding, and ordered effect queueing.
    pub fn consensus_network_ingest_get_pbft_sync_request(
        &self,
        request: rustaxa_ffi::NetworkGetPbftSyncRequest,
    ) -> anyhow::Result<rustaxa_ffi::NetworkIngressDecision> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            Ok(to_bridge_network_ingress_decision(
                api.ingest_get_pbft_sync_request(rustaxa_consensus::NetworkGetPbftSyncRequest {
                    tarcap_version: request.tarcap_version,
                    peer_id: request.peer_id,
                    request_rlp: request.request_rlp,
                    source_payload_id: request.source_payload_id,
                })?,
            ))
        })
    }

    /// Admits one latest-tarcap proposed-block bundle through native consensus.
    pub fn consensus_network_ingest_pbft_blocks_bundle(
        &self,
        packet_rlp: Vec<u8>,
        source_payload_id: u64,
    ) -> anyhow::Result<rustaxa_ffi::NetworkIngressDecision> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            Ok(to_bridge_network_ingress_decision(
                api.ingest_pbft_blocks_bundle(&packet_rlp, source_payload_id)?,
            ))
        })
    }

    /// Serves one canonical get-DAG-sync request from application-owned bytes.
    pub fn consensus_network_ingest_get_dag_sync_request(
        &self,
        request: rustaxa_ffi::NetworkGetDagSyncRequest,
    ) -> anyhow::Result<rustaxa_ffi::NetworkIngressDecision> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            Ok(to_bridge_network_ingress_decision(
                api.ingest_get_dag_sync_request(
                    rustaxa_consensus::NetworkGetDagSyncContext {
                        transport_lane: request.transport_lane,
                        peer_id: request.peer_id,
                        source_payload_id: request.source_payload_id,
                        request_allowed: request.request_allowed,
                    },
                    &request.request_rlp,
                )?,
            ))
        })
    }

    /// Starts one native PBFT-sync ingress operation for the network adapter.
    pub fn consensus_network_begin_pbft_sync_ingress(
        &self,
        packet_rlp: &[u8],
        source_payload_id: u64,
        source_peer_id: [u8; 64],
        sync_generation: u64,
        slashing_submitters: Vec<rustaxa_ffi::SlashingSubmitterIdentity>,
    ) -> anyhow::Result<rustaxa_ffi::PbftSyncIngressStep> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            api.begin_pbft_sync_ingress(
                packet_rlp,
                source_payload_id,
                source_peer_id,
                sync_generation,
                slashing_submitters_to_domain(slashing_submitters),
            )
            .map(pbft_sync_ingress_step_to_ffi)
        })
    }

    /// Resumes PBFT-sync ingress after one external slashing submission.
    pub fn consensus_network_report_pbft_sync_ingress_slashing(
        &self,
        proof_hash: [u8; 32],
        transaction_inserted: bool,
        source_payload_id: u64,
        source_peer_id: [u8; 64],
        sync_generation: u64,
    ) -> anyhow::Result<rustaxa_ffi::PbftSyncIngressStep> {
        let source = rustaxa_consensus::pbft_service::PbftSyncIngressSource {
            payload_id: source_payload_id,
            peer_id: source_peer_id,
            generation: sync_generation,
        };
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            api.report_pbft_sync_ingress_slashing(proof_hash.into(), transaction_inserted, source)
                .map(pbft_sync_ingress_step_to_ffi)
        })
    }
}
