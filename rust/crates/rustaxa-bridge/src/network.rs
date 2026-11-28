//! CXX conversions for native network routing, lane-local effects, and executor acknowledgements.

mod sync;
mod votes;

use crate::ffi::{rustaxa_ffi, BridgeConsensusNetworkApi};
use ethereum_types::U256;
use rustaxa_consensus::{
    PbftSyncIngressStep, SlashingSubmitterIdentity as DomainSlashingSubmitterIdentity,
    SlashingTransactionEffect as DomainSlashingTransactionEffect,
};

fn consensus_packet_request_to_domain(
    value: rustaxa_ffi::NetworkConsensusPacketRequest,
) -> rustaxa_consensus::NetworkConsensusPacketRequest {
    rustaxa_consensus::NetworkConsensusPacketRequest {
        transport_lane: value.transport_lane,
        peer_id: value.peer_id,
        peer_pbft_chain_size: value.peer_pbft_chain_size,
        source_payload_id: value.source_payload_id,
        packet_rlp: value.packet_rlp,
        current_period: value.current_period,
        current_round: value.current_round,
        current_step: value.current_step,
        max_future_period_delta: value.max_future_period_delta,
        max_future_round_delta: value.max_future_round_delta,
        max_future_step_delta: value.max_future_step_delta,
        validate_max_round_step: value.validate_max_round_step,
        can_request_pbft_sync: value.can_request_pbft_sync,
        can_request_next_votes_sync: value.can_request_next_votes_sync,
    }
}

/// Creates a network client for the existing application owner.
pub fn create_consensus_network_api(
    service: &crate::ffi::BridgeConsensusApplication,
) -> Box<BridgeConsensusNetworkApi> {
    Box::new(BridgeConsensusNetworkApi(match &service.0 {
        crate::dag_transaction_service::ApplicationBackend::Historical(owner) => {
            crate::ffi::NetworkBackend::Historical(owner.consensus_network_api_for_bridge())
        }
        crate::dag_transaction_service::ApplicationBackend::Production(owner) => {
            crate::ffi::NetworkBackend::Production(owner.network_client())
        }
    }))
}

impl BridgeConsensusNetworkApi {
    /// Drains lane work, optionally scoped to an exact source payload id.
    pub fn consensus_network_drain_work(
        &self,
        transport_lane: u32,
        source_payload_id: u64,
        source_scoped: bool,
        budget: u32,
    ) -> anyhow::Result<rustaxa_ffi::NetworkEffectBatch> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let batch = api.drain_work(transport_lane, source_payload_id, source_scoped, budget)?;
            Ok(rustaxa_ffi::NetworkEffectBatch {
                status: batch.status,
                effects: batch
                    .effects
                    .into_iter()
                    .map(to_bridge_network_effect)
                    .collect(),
                more_available: batch.more_available,
                error_code: batch.error_code,
            })
        })
    }

    /// Records network executor result reports.
    ///
    /// Results are validated against active Rust-owned effects before cursors advance.
    pub fn consensus_network_report_effect_results(
        &self,
        results: Vec<rustaxa_ffi::NetworkEffectResult>,
    ) -> anyhow::Result<rustaxa_ffi::NetworkEffectAck> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let ack = api.report_effect_results(
                results.into_iter().map(from_bridge_effect_result).collect(),
            )?;
            Ok(rustaxa_ffi::NetworkEffectAck {
                status: ack.status,
                accepted_results: ack.accepted_results,
                failed_results: ack.failed_results,
                error_code: ack.error_code,
            })
        })
    }

    /// Prepares canonical packets and exact known-object probes for one
    /// application-owned egress operation. DAG and transaction payloads are
    /// materialized from native application state; no C++ consensus object or
    /// transaction sidecar crosses this boundary.
    pub fn consensus_network_prepare_egress(
        &self,
        request: rustaxa_ffi::NetworkEgressPrepareRequest,
    ) -> anyhow::Result<rustaxa_ffi::NetworkEgressPreparation> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let payload_bytes = request.payload_bytes;
            let preparation =
                api.prepare_egress(rustaxa_consensus::NetworkEgressPrepareRequest {
                    family: request.family,
                    transport_lane: request.transport_lane,
                    source_payload_id: request.source_payload_id,
                    source_peer_id: request.source_peer_id,
                    rebroadcast: request.rebroadcast,
                    object_hash: request.object_hash,
                    payload_bytes,
                    related_payload_bytes: request.related_payload_bytes,
                })?;
            Ok(rustaxa_ffi::NetworkEgressPreparation {
                token: preparation.token,
                probes: preparation
                    .probes
                    .into_iter()
                    .map(|probe| rustaxa_ffi::NetworkEgressProbe {
                        probe_id: probe.probe_id,
                        object_kind: probe.object_kind,
                        object_hash: probe.object_hash,
                    })
                    .collect(),
            })
        })
    }

    /// Commits an immutable peer snapshot and queues exact-target transport effects.
    pub fn consensus_network_plan_egress(
        &self,
        token: u64,
        peers: Vec<rustaxa_ffi::NetworkEgressPeerSnapshot>,
    ) -> anyhow::Result<rustaxa_ffi::NetworkIngressDecision> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            Ok(to_bridge_network_ingress_decision(
                api.plan_egress(rustaxa_consensus::NetworkEgressPlanRequest {
                    token,
                    peers: peers
                        .into_iter()
                        .map(|peer| rustaxa_consensus::NetworkEgressPeerSnapshot {
                            transport_lane: peer.transport_lane,
                            peer_id: peer.peer_id,
                            syncing: peer.syncing,
                            known_probe_ids: peer.known_probe_ids,
                            pbft_chain_size: peer.pbft_chain_size,
                            dag_level: peer.dag_level,
                            is_light_node: peer.is_light_node,
                            light_node_history: peer.light_node_history,
                        })
                        .collect(),
                })?,
            ))
        })
    }

    /// Cancels one preparation during C++ lane-operation unwinding.
    pub fn consensus_network_cancel_egress(&self, token: u64) -> anyhow::Result<bool> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, { api.cancel_egress(token) })
    }
}

fn pbft_sync_ingress_step_to_ffi(value: PbftSyncIngressStep) -> rustaxa_ffi::PbftSyncIngressStep {
    let has_effect = value.slashing_transaction_effect.is_some();
    rustaxa_ffi::PbftSyncIngressStep {
        action: value.action.as_u8(),
        error_code: value.error_code,
        source_payload_id: value.source_payload_id,
        block_hash: value.block_hash.0,
        period: value.period,
        max_dag_level: value.max_dag_level,
        last_block: value.last_block,
        current_cert_present: value.current_cert_present,
        has_slashing_transaction_effect: has_effect,
        slashing_transaction_effect: value
            .slashing_transaction_effect
            .map(slashing_transaction_effect_to_ffi)
            .unwrap_or_else(empty_slashing_transaction_effect),
    }
}

fn slashing_submitters_to_domain(
    values: Vec<rustaxa_ffi::SlashingSubmitterIdentity>,
) -> Vec<DomainSlashingSubmitterIdentity> {
    values
        .into_iter()
        .map(|value| DomainSlashingSubmitterIdentity {
            wallet_index: value.wallet_index,
            address: value.address,
            nonce: U256::from_big_endian(&value.nonce),
            balance: U256::from_big_endian(&value.balance),
        })
        .collect()
}

fn slashing_transaction_effect_to_ffi(
    value: DomainSlashingTransactionEffect,
) -> rustaxa_ffi::SlashingTransactionEffect {
    rustaxa_ffi::SlashingTransactionEffect {
        status: value.status.as_u8(),
        proof_hash: value.proof_hash.0,
        wallet_index: value.wallet_index,
        nonce: value.nonce.to_big_endian(),
        contract_address: value.contract_address,
        value: value.value.to_big_endian(),
        gas_limit: value.gas_limit,
        call_data: value.call_data,
    }
}

fn empty_slashing_transaction_effect() -> rustaxa_ffi::SlashingTransactionEffect {
    rustaxa_ffi::SlashingTransactionEffect {
        status: 0,
        proof_hash: [0; 32],
        wallet_index: 0,
        nonce: [0; 32],
        contract_address: [0; 20],
        value: [0; 32],
        gas_limit: 0,
        call_data: Vec::new(),
    }
}

fn to_bridge_network_effect(
    effect: rustaxa_consensus::NetworkEffect,
) -> rustaxa_ffi::NetworkEffect {
    rustaxa_ffi::NetworkEffect {
        effect_id: effect.effect_id,
        source_payload_id: effect.source_payload_id,
        transport_lane: effect.transport_lane,
        kind: effect.kind,
        peer_id: effect.peer_id,
        packet_kind: effect.packet_kind,
        payload_bytes: effect.payload_bytes,
        object_kind: effect.object_kind,
        object_hash: effect.object_hash,
        sync_kind: effect.sync_kind,
        sync_start: effect.sync_start,
        reason_code: effect.reason_code,
        dependency_id: effect.dependency_id,
        period: effect.period,
        round: effect.round,
    }
}

pub(crate) fn to_bridge_network_ingress_decision(
    decision: rustaxa_consensus::NetworkIngressDecision,
) -> rustaxa_ffi::NetworkIngressDecision {
    rustaxa_ffi::NetworkIngressDecision {
        payload_id: decision.payload_id,
        payload_accepted: decision.payload_accepted,
        routed: decision.routed,
        status: decision.status,
        error_code: decision.error_code,
        queued_effect_count: decision.queued_effect_count,
        application_effect_id: decision.application_effect_id,
    }
}

fn from_bridge_effect_result(
    result: rustaxa_ffi::NetworkEffectResult,
) -> rustaxa_consensus::NetworkEffectResult {
    rustaxa_consensus::NetworkEffectResult {
        effect_id: result.effect_id,
        kind: result.kind,
        peer_id: result.peer_id,
        packet_kind: result.packet_kind,
        object_kind: result.object_kind,
        object_hash: result.object_hash,
        status: result.status,
        diagnostic: result.diagnostic,
        admission_accepted: result.admission_accepted,
        admission_already_present: result.admission_already_present,
        admission_mark_vote_known: result.admission_mark_vote_known,
        admission_gossip_vote: result.admission_gossip_vote,
        admission_report_slashing: result.admission_report_slashing,
    }
}
