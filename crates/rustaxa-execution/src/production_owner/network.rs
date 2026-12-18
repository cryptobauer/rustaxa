//! Routes network client requests through the active production owner.

use anyhow::Result;
use ethereum_types::H256;
use rustaxa_consensus::*;

use super::{ProductionExecutionState, ProductionNetworkClient};

impl ProductionNetworkClient {
    pub fn drain_work(
        &self,
        transport_lane: u32,
        source_payload_id: u64,
        source_scoped: bool,
        budget: u32,
    ) -> Result<NetworkEffectBatch> {
        self.owner.inner.application.network_drain_work(
            transport_lane,
            source_payload_id,
            source_scoped,
            budget,
        )
    }
    pub(super) fn drain_relay_followups(
        &self,
        lane: u32,
        source: u64,
        budget: u32,
    ) -> Result<NetworkEffectBatch> {
        self.owner
            .inner
            .application
            .network_drain_relay_followups(lane, source, budget)
    }

    pub fn report_effect_results(
        &self,
        results: Vec<NetworkEffectResult>,
    ) -> Result<NetworkEffectAck> {
        self.owner
            .inner
            .application
            .network_report_effect_results(results)
    }
    pub fn begin_pbft_sync(
        &self,
        request: NetworkPbftSyncStartRequest,
    ) -> Result<NetworkPbftSyncStartOutcome> {
        self.owner
            .inner
            .application
            .network_begin_pbft_sync(request)
    }
    pub fn ingest_status_packet(
        &self,
        request: NetworkStatusPacketRequest<'_>,
    ) -> Result<NetworkStatusPacketReport> {
        self.owner
            .inner
            .application
            .network_ingest_status_packet(request)
    }
    pub fn build_status_packet(
        &self,
        request: NetworkStatusPacketBuildRequest,
    ) -> Result<NetworkStatusPacketBuildOutcome> {
        self.owner
            .inner
            .application
            .network_build_status_packet(request)
    }
    pub fn apply_pbft_sync_command(
        &self,
        request: NetworkPbftSyncCommandRequest,
    ) -> Result<NetworkPbftSyncCommandOutcome> {
        self.owner
            .inner
            .application
            .network_apply_pbft_sync_command(request)
    }
    pub fn request_pending_dag_blocks(
        &self,
        transport_lane: u32,
        source_payload_id: u64,
        facts: NetworkPendingDagBlocksRequestFacts,
    ) -> Result<NetworkIngressDecision> {
        self.owner
            .inner
            .application
            .network_request_pending_dag_blocks(transport_lane, source_payload_id, facts)
    }
    /// Returns the native PBFT vote packet report or propagates an application error.
    pub fn ingest_pbft_vote_packet(
        &self,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
        slashing_submitters: &[SlashingSubmitterIdentity],
    ) -> Result<NetworkVotePacketReport> {
        self.ingest_pbft_vote_packet_observed(request, slashing_submitters, None)
    }

    pub(super) fn ingest_pbft_vote_packet_observed(
        &self,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
        slashing_submitters: &[SlashingSubmitterIdentity],
        observe: Option<&mut dyn FnMut(u64, [u8; 32])>,
    ) -> Result<NetworkVotePacketReport> {
        self.owner
            .inner
            .application
            .network_ingest_pbft_vote_packet_observed(request, slashing_submitters, observe)
    }
    /// Returns the native PBFT vote bundle report or propagates an application error.
    pub fn ingest_pbft_votes_bundle_packet(
        &self,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
        slashing_submitters: &[SlashingSubmitterIdentity],
    ) -> Result<NetworkVotePacketReport> {
        self.ingest_pbft_votes_bundle_packet_observed(request, slashing_submitters, None)
    }

    pub(super) fn ingest_pbft_votes_bundle_packet_observed(
        &self,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
        slashing_submitters: &[SlashingSubmitterIdentity],
        observe: Option<&mut dyn FnMut(u64, [u8; 32])>,
    ) -> Result<NetworkVotePacketReport> {
        self.owner
            .inner
            .application
            .network_ingest_pbft_votes_bundle_packet_observed(request, slashing_submitters, observe)
    }
    /// Returns the native pillar vote packet report or propagates an application error.
    pub fn ingest_pillar_vote_packet(
        &self,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
    ) -> Result<NetworkVotePacketReport> {
        self.owner
            .inner
            .application
            .network_ingest_pillar_vote_packet(request)
    }
    /// Returns the native pillar vote bundle report or propagates an application error.
    pub fn ingest_pillar_votes_bundle_packet(
        &self,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
    ) -> Result<NetworkVotePacketReport> {
        self.owner
            .inner
            .application
            .network_ingest_pillar_votes_bundle_packet(request)
    }
    /// Sends a borrowed get-next-votes request to the bound application.
    /// Returns its ingress decision or propagates an application error.
    pub fn ingest_pbft_next_votes_bundle_request(
        &self,
        request: NetworkPbftNextVotesBundlePacketRequest<'_>,
    ) -> Result<NetworkIngressDecision> {
        self.owner
            .inner
            .application
            .network_ingest_pbft_next_votes_bundle_request(request)
    }
    /// Sends an owned or borrowed pillar-vote bundle request to the bound application.
    /// Returns its ingress decision or propagates an application error.
    pub fn ingest_pillar_votes_bundle_request(
        &self,
        request: NetworkGetPillarVotesBundlePacketRequest<impl AsRef<[u8]>>,
    ) -> Result<NetworkIngressDecision> {
        self.owner
            .inner
            .application
            .network_ingest_pillar_votes_bundle_request(request)
    }
    /// Sends an owned or borrowed get-PBFT-sync request to the bound application.
    /// Returns its ingress decision or propagates an application error.
    pub fn ingest_get_pbft_sync_request(
        &self,
        request: NetworkGetPbftSyncRequest<impl AsRef<[u8]>>,
    ) -> Result<NetworkIngressDecision> {
        self.owner
            .inner
            .application
            .network_ingest_get_pbft_sync_request(request)
    }
    pub fn ingest_pbft_blocks_bundle(
        &self,
        packet_rlp: &[u8],
        source_payload_id: u64,
    ) -> Result<NetworkIngressDecision> {
        self.ingest_pbft_blocks_bundle_observed(packet_rlp, source_payload_id, None)
    }

    pub(super) fn ingest_pbft_blocks_bundle_observed(
        &self,
        packet_rlp: &[u8],
        source_payload_id: u64,
        observe: Option<&mut dyn FnMut(u64, [u8; 32])>,
    ) -> Result<NetworkIngressDecision> {
        self.owner
            .inner
            .application
            .network_ingest_pbft_blocks_bundle_observed(packet_rlp, source_payload_id, observe)
    }
    pub fn ingest_get_dag_sync_request(
        &self,
        context: NetworkGetDagSyncContext,
        request_rlp: &[u8],
        throttled_period: Option<u64>,
    ) -> Result<NetworkIngressDecision> {
        self.owner
            .inner
            .application
            .network_ingest_get_dag_sync_request(context, request_rlp, throttled_period)
    }
    pub fn ingest_transaction_packet(
        &self,
        context: NetworkTransactionPacketContext,
        packet_rlp: &[u8],
    ) -> Result<NetworkTransactionPacketReport> {
        self.owner
            .inner
            .application
            .network_ingest_transaction_packet(context, packet_rlp)
    }
    /// Identifies the cache set for a signed fixture before the benchmark starts.
    #[cfg(feature = "packet_pipeline_bench")]
    pub fn transaction_verification_cache_set(&self, bytes: &[u8]) -> usize {
        self.owner
            .inner
            .application
            .transaction_verification_cache_set(bytes)
    }

    /// Returns a benchmark snapshot of this application's signed transaction cache.
    #[cfg(feature = "packet_pipeline_bench")]
    pub fn transaction_verification_cache_stats(
        &self,
    ) -> rustaxa_consensus::consensus_application::TransactionVerificationCacheStats {
        self.owner
            .inner
            .application
            .transaction_verification_cache_stats()
    }
    pub fn ingest_dag_block_packet(
        &self,
        context: NetworkDagBlockIngressContext,
        packet_rlp: &[u8],
    ) -> Result<NetworkDagBlockIngressReport> {
        self.ingest_dag_block_packet_observed(context, packet_rlp, None)
    }
    pub(super) fn ingest_dag_block_packet_observed(
        &self,
        context: NetworkDagBlockIngressContext,
        packet_rlp: &[u8],
        trace: Option<&mut dyn DagIngressTrace>,
    ) -> Result<NetworkDagBlockIngressReport> {
        self.owner
            .inner
            .application
            .network_ingest_dag_block_packet_observed(
                context,
                packet_rlp,
                &ProductionExecutionState::Network(&self.owner),
                trace,
            )
    }
    pub fn ingest_dag_sync_packet(
        &self,
        context: NetworkDagBlockIngressContext,
        packet_rlp: &[u8],
    ) -> Result<NetworkDagSyncIngressReport> {
        self.ingest_dag_sync_packet_observed(context, packet_rlp, None)
    }
    pub(super) fn ingest_dag_sync_packet_observed(
        &self,
        context: NetworkDagBlockIngressContext,
        packet_rlp: &[u8],
        trace: Option<&mut dyn DagIngressTrace>,
    ) -> Result<NetworkDagSyncIngressReport> {
        self.owner
            .inner
            .application
            .network_ingest_dag_sync_packet_observed(
                context,
                packet_rlp,
                &ProductionExecutionState::Network(&self.owner),
                trace,
            )
    }
    pub fn transaction_gas_price_bid(&self) -> Result<[u8; 32]> {
        self.owner
            .inner
            .application
            .network_transaction_gas_price_bid()
    }
    pub fn submit_transaction_from_native_state(
        &self,
        transaction_rlp: Vec<u8>,
    ) -> Result<PublicTransactionSubmissionReport> {
        self.owner
            .inner
            .application
            .network_submit_transaction_from_native_state(transaction_rlp)
    }
    pub fn prepare_egress(
        &self,
        request: NetworkEgressPrepareRequest,
    ) -> Result<NetworkEgressPreparation> {
        self.owner.inner.application.network_prepare_egress(request)
    }
    pub(super) fn prepare_periodic_gossip(
        &self,
        request: NetworkEgressPrepareRequest,
        peers: &[&rustaxa_consensus::transaction::queue::PeerKnowledge],
    ) -> Result<NetworkEgressPreparation> {
        self.owner
            .inner
            .application
            .network_prepare_egress_with_peers(request, peers)
    }
    pub fn plan_egress(&self, request: NetworkEgressPlanRequest) -> Result<NetworkIngressDecision> {
        self.owner.inner.application.network_plan_egress(request)
    }
    pub fn cancel_egress(&self, token: u64) -> Result<bool> {
        self.owner.inner.application.network_cancel_egress(token)
    }
    pub fn begin_pbft_sync_ingress(
        &self,
        packet_rlp: &[u8],
        source_payload_id: u64,
        source_peer_id: [u8; 64],
        sync_generation: u64,
        slashing_submitters: Vec<SlashingSubmitterIdentity>,
    ) -> Result<PbftSyncIngressStep> {
        self.owner
            .inner
            .application
            .network_begin_pbft_sync_ingress(
                packet_rlp,
                source_payload_id,
                source_peer_id,
                sync_generation,
                slashing_submitters,
            )
    }
    pub fn report_pbft_sync_ingress_slashing(
        &self,
        proof_hash: H256,
        transaction_inserted: bool,
        source: rustaxa_consensus::pbft_service::PbftSyncIngressSource,
    ) -> Result<PbftSyncIngressStep> {
        self.owner
            .inner
            .application
            .network_report_pbft_sync_ingress_slashing(proof_hash, transaction_inserted, source)
    }
    pub fn report_verified_vote_slashing_transaction_submission(
        &self,
        proof_hash: H256,
        transaction_inserted: bool,
    ) -> Result<bool> {
        self.owner
            .inner
            .application
            .network_report_verified_vote_slashing_transaction_submission(
                proof_hash,
                transaction_inserted,
            )
    }
}
