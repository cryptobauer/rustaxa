//! Packet, effect, and acknowledgement ABI for the application-bound network client.

use crate::consensus_host_ports::*;
use crate::ffi::BridgeConsensusNetworkApi;
use crate::network::create_consensus_network_api;

#[cxx::bridge(namespace = "rustaxa")]
pub mod declarations {
    unsafe extern "C++" {
        include!("rustaxa-bridge/src/application_ffi.rs.h");
        type BridgeConsensusApplication = crate::ffi::BridgeConsensusApplication;
        type DagHash = crate::application_ffi::declarations::DagHash;
        type PublicTransactionSubmissionRequest =
            crate::application_ffi::declarations::PublicTransactionSubmissionRequest;
        type PublicTransactionSubmissionReport =
            crate::application_ffi::declarations::PublicTransactionSubmissionReport;
        type NetworkTransactionPacketRequest =
            crate::application_ffi::declarations::NetworkTransactionPacketRequest;
    }

    /// Transport operation selected by Rust consensus.
    struct NetworkEffect {
        effect_id: u64,
        source_payload_id: u64,
        transport_lane: u32,
        kind: u8,
        peer_id: [u8; 64],
        packet_kind: u32,
        payload_bytes: Vec<u8>,
        object_kind: u8,
        object_hash: [u8; 32],
        sync_kind: u8,
        sync_start: u64,
        reason_code: u8,
        dependency_id: u64,
        period: u64,
        round: u64,
    }

    /// Ordered network effects returned to network/tarcap for execution.
    struct NetworkEffectBatch {
        status: u8,
        effects: Vec<NetworkEffect>,
        more_available: bool,
        error_code: String,
    }

    /// Network/tarcap executor result for one effect.
    struct NetworkEffectResult {
        effect_id: u64,
        kind: u8,
        peer_id: [u8; 64],
        packet_kind: u32,
        object_kind: u8,
        object_hash: [u8; 32],
        status: u8,
        diagnostic: String,
        admission_accepted: bool,
        admission_already_present: bool,
        admission_mark_vote_known: bool,
        admission_gossip_vote: bool,
        admission_report_slashing: bool,
    }

    /// Summary returned after Rust records network effect results.
    struct NetworkEffectAck {
        status: u8,
        accepted_results: u64,
        failed_results: u64,
        error_code: String,
    }

    /// Complete canonical vote-family packet plus compact live ingress policy.
    struct NetworkConsensusPacketRequest {
        transport_lane: u32,
        peer_id: [u8; 64],
        peer_pbft_chain_size: u64,
        source_payload_id: u64,
        packet_rlp: Vec<u8>,
        current_period: u64,
        current_round: u64,
        current_step: u64,
        max_future_period_delta: u64,
        max_future_round_delta: u64,
        max_future_step_delta: u64,
        validate_max_round_step: bool,
        can_request_pbft_sync: bool,
        can_request_next_votes_sync: bool,
    }

    /// Operation-specific canonical get-PBFT-sync ingress request.
    struct NetworkGetPbftSyncRequest {
        tarcap_version: u32,
        peer_id: [u8; 64],
        request_rlp: Vec<u8>,
        source_payload_id: u64,
    }

    /// One transaction member admitted from a canonical network packet.
    struct NetworkTransactionPacketMemberReport {
        submission: PublicTransactionSubmissionReport,
        observe_transaction: bool,
        transaction_rlp: Vec<u8>,
    }

    /// Terminal report for one canonical transaction packet.
    struct NetworkTransactionPacketReport {
        decision: NetworkIngressDecision,
        transactions: Vec<NetworkTransactionPacketMemberReport>,
        extra_transaction_hashes: Vec<DagHash>,
    }

    /// Canonical get-DAG-sync ingress plus transport rate-limit fact.
    struct NetworkGetDagSyncRequest {
        transport_lane: u32,
        peer_id: [u8; 64],
        source_payload_id: u64,
        request_allowed: bool,
        request_rlp: Vec<u8>,
    }

    /// Canonical input for one bounded native egress preparation.
    struct NetworkEgressPrepareRequest {
        family: u8,
        transport_lane: u32,
        source_payload_id: u64,
        source_peer_id: [u8; 64],
        rebroadcast: bool,
        object_hash: [u8; 32],
        payload_bytes: Vec<u8>,
        related_payload_bytes: Vec<u8>,
    }

    struct NetworkEgressProbe {
        probe_id: u32,
        object_kind: u8,
        object_hash: [u8; 32],
    }

    struct NetworkEgressPreparation {
        token: u64,
        probes: Vec<NetworkEgressProbe>,
    }

    struct NetworkEgressPeerSnapshot {
        transport_lane: u32,
        peer_id: [u8; 64],
        syncing: bool,
        known_probe_ids: Vec<u32>,
        pbft_chain_size: u64,
        dag_level: u64,
        is_light_node: bool,
        light_node_history: u64,
    }

    struct NetworkDagPacketRequest {
        transport_lane: u32,
        peer_id: [u8; 64],
        source_payload_id: u64,
        packet_rlp: Vec<u8>,
        expected_chain_id: u64,
        maximum_gas_limit: u64,
        minimum_gas_price: [u8; 32],
        last_block_number: u64,
        cornus_active: bool,
        rebroadcast: bool,
        peer_dag_synced: bool,
        dag_sync_allowed: bool,
        transactions_dropped: bool,
        pending_dag_request: bool,
        local_pbft_syncing: bool,
    }

    #[derive(Default)]
    struct DagBlockIngressReport {
        block_hash: [u8; 32],
        block_level: u64,
        accepted: bool,
        duplicate: bool,
        reject_code: u32,
        observe_block: bool,
        gossip_block: bool,
        block_rlp: Vec<u8>,
    }

    struct NetworkDagBlockIngressReport {
        decision: NetworkIngressDecision,
        admission_found: bool,
        admission: DagBlockIngressReport,
        rejection_action: u8,
    }

    struct NetworkDagSyncIngressReport {
        decision: NetworkIngressDecision,
        request_period: u64,
        response_period: u64,
        transactions: Vec<NetworkTransactionPacketMemberReport>,
        blocks: Vec<DagBlockIngressReport>,
    }

    /// Packet-specific network ingress decision with queued-effect summary.
    struct NetworkIngressDecision {
        payload_id: u64,
        payload_accepted: bool,
        routed: bool,
        status: u8,
        error_code: String,
        queued_effect_count: u32,
        application_effect_id: u64,
    }

    /// Routing rejection or cancellation clears `has_admission`. Transport effects are already queued.
    struct NetworkPbftVoteAdmissionOutcome {
        decision: NetworkIngressDecision,
        has_admission: bool,
        accepted: bool,
        already_present: bool,
        mark_vote_known: bool,
        gossip_vote: bool,
        report_slashing: bool,
        has_slashing_transaction_effect: bool,
        slashing_transaction_effect: SlashingTransactionEffect,
    }

    /// One pillar vote packet after native routing and root-owned admission.
    struct NetworkPillarVoteAdmissionOutcome {
        decision: NetworkIngressDecision,
        has_admission: bool,
        status: u8,
        accepted: bool,
        duplicate: bool,
        conflict_found: bool,
        vote_hash: [u8; 32],
        conflicting_vote_hash: [u8; 32],
    }

    /// Terminal native result for one PBFT vote-family packet.
    struct NetworkPbftVotePacketReport {
        status: u8,
        error_code: String,
        malicious: bool,
        outcomes: Vec<NetworkPbftVoteAdmissionOutcome>,
        has_peer_pbft_chain_size: bool,
        peer_pbft_chain_size: u64,
        egress_payload_bytes: Vec<u8>,
    }

    /// Terminal native result for one pillar-vote-family packet.
    struct NetworkPillarVotePacketReport {
        status: u8,
        error_code: String,
        malicious: bool,
        outcomes: Vec<NetworkPillarVoteAdmissionOutcome>,
    }

    /// Complete canonical status ingress plus mutable local follow-up facts.
    struct NetworkStatusPacketRequest {
        peer_id: [u8; 64],
        packet_rlp: Vec<u8>,
        source_peer_ready: bool,
        local_pbft_synced_period: u64,
        local_pbft_period: u64,
        local_pbft_round: u64,
        peer_dag_synced: bool,
    }

    /// Typed peer bookkeeping and exact follow-up transport for one status packet.
    struct NetworkStatusPacketReport {
        status: u8,
        error_code: String,
        malicious: bool,
        initial: bool,
        accept_peer: bool,
        disconnect_peer: bool,
        peer_pbft_chain_size: u64,
        peer_pbft_period: u64,
        peer_pbft_round: u64,
        peer_dag_level: u64,
        peer_syncing: bool,
        peer_is_light_node: bool,
        peer_light_node_history: u64,
        node_major_version: u32,
        node_minor_version: u32,
        node_patch_version: u32,
        request_pbft_sync: bool,
        request_pending_dag_blocks: bool,
        request_next_votes: bool,
        next_votes_period: u64,
        next_votes_round: u64,
        next_votes_request_rlp: Vec<u8>,
        sync_generation: u64,
    }

    /// Compact peer candidate for PBFT sync-start planning.
    struct NetworkPbftSyncPeerCandidate {
        peer_id: [u8; 64],
        pbft_chain_size: u64,
        dag_level: u64,
        is_light_node: bool,
        light_node_history: u64,
        peer_dag_synced: bool,
        peer_dag_syncing: bool,
        dag_sync_allowed: bool,
    }

    /// Compact facts needed to plan a pending-DAG-block request.
    struct NetworkPendingDagBlocksRequestFacts {
        local_pbft_syncing_period: u64,
        has_explicit_peer: bool,
        explicit_peer: NetworkPbftSyncPeerCandidate,
        candidates: Vec<NetworkPbftSyncPeerCandidate>,
    }

    /// Canonical peer snapshot used to start one application-owned PBFT-sync generation.
    struct NetworkPbftSyncStartRequest {
        start: bool,
        now_ms: u64,
        local_pbft_synced_period: u64,
        local_pbft_chain_size: u64,
        candidates: Vec<NetworkPbftSyncPeerCandidate>,
    }

    /// Atomic result of selecting a peer and starting native PBFT sync.
    struct NetworkPbftSyncStartOutcome {
        status: u8,
        error_code: String,
        started: bool,
        has_peer: bool,
        peer_id: [u8; 64],
        peer_pbft_chain_size: u64,
        request_period: u64,
        generation: u64,
        deep_syncing: bool,
        enable_snapshot_creation: bool,
    }

    /// Mutable status fields; immutable identity is application-owned.
    struct NetworkStatusPacketBuildRequest {
        initial: bool,
        local_pbft_chain_size: u64,
        local_pbft_round: u64,
        local_dag_level: u64,
    }

    /// Exact canonical legacy status payload ready for packet wrapping.
    struct NetworkStatusPacketBuildOutcome {
        status: u8,
        error_code: String,
        packet_rlp: Vec<u8>,
    }

    /// Complete canonical request packet with transport correlation.
    struct NetworkCanonicalRequestPacket {
        transport_lane: u32,
        peer_id: [u8; 64],
        source_payload_id: u64,
        packet_rlp: Vec<u8>,
    }

    /// Exact native lifecycle command. Kinds 0-4 consume source/time/generation/
    /// peer/reason fields; completion kind 5 consumes queue size, and continuation
    /// kinds 6-7 consume period/level plus retry count/delay facts.
    struct NetworkPbftSyncCommand {
        kind: u8,
        now_ms: u64,
        generation: u64,
        peer_id: [u8; 64],
        source: u8,
        reason: u8,
        sync_queue_size: u64,
        syncing_period: u64,
        finalized_period: u64,
        remote_period: u64,
        sync_level_size: u64,
        retry_count: u32,
        retry_delay_ms: u64,
    }

    /// Shared typed result projection for exact native sync lifecycle operations.
    struct NetworkPbftSyncCommandOutcome {
        accepted: bool,
        active: bool,
        stopped: bool,
        expired: bool,
        restart_sync: bool,
        retry: bool,
        request_next: bool,
        request_pending_dag_if_idle: bool,
        deep_syncing: bool,
        generation: u64,
        error_code: String,
    }

    /// Bootstrap identity or live concrete-EVM slashing account fact in stable wallet order.
    struct SlashingSubmitterIdentity {
        wallet_index: usize,
        address: [u8; 20],
        nonce: [u8; 32],
        balance: [u8; 32],
    }

    /// Status zero permits submission. Other statuses explain why the conflict produced no transaction.
    struct SlashingTransactionEffect {
        status: u8,
        proof_hash: [u8; 32],
        wallet_index: usize,
        nonce: [u8; 32],
        contract_address: [u8; 20],
        value: [u8; 32],
        gas_limit: u64,
        call_data: Vec<u8>,
    }

    /// One terminal or slashing-resumable native PBFT-sync ingress step.
    struct PbftSyncIngressStep {
        action: u8,
        error_code: String,
        source_payload_id: u64,
        block_hash: [u8; 32],
        period: u64,
        max_dag_level: u64,
        last_block: bool,
        current_cert_present: bool,
        has_slashing_transaction_effect: bool,
        slashing_transaction_effect: SlashingTransactionEffect,
    }

    extern "Rust" {
        type BridgeConsensusNetworkApi;

        pub fn create_consensus_network_api(
            service: &BridgeConsensusApplication,
        ) -> Box<BridgeConsensusNetworkApi>;
        pub fn consensus_network_drain_work(
            self: &BridgeConsensusNetworkApi,
            transport_lane: u32,
            source_payload_id: u64,
            source_scoped: bool,
            budget: u32,
        ) -> Result<NetworkEffectBatch>;
        pub fn consensus_network_report_effect_results(
            self: &BridgeConsensusNetworkApi,
            results: Vec<NetworkEffectResult>,
        ) -> Result<NetworkEffectAck>;
        pub fn consensus_network_ingest_pbft_vote_packet(
            self: &BridgeConsensusNetworkApi,
            request: NetworkConsensusPacketRequest,
            slashing_submitters: Vec<SlashingSubmitterIdentity>,
        ) -> Result<NetworkPbftVotePacketReport>;
        pub fn consensus_network_ingest_pbft_votes_bundle_packet(
            self: &BridgeConsensusNetworkApi,
            request: NetworkConsensusPacketRequest,
            slashing_submitters: Vec<SlashingSubmitterIdentity>,
        ) -> Result<NetworkPbftVotePacketReport>;
        pub fn consensus_network_ingest_pillar_vote_packet(
            self: &BridgeConsensusNetworkApi,
            request: NetworkConsensusPacketRequest,
        ) -> Result<NetworkPillarVotePacketReport>;
        pub fn consensus_network_ingest_pillar_votes_bundle_packet(
            self: &BridgeConsensusNetworkApi,
            request: NetworkConsensusPacketRequest,
        ) -> Result<NetworkPillarVotePacketReport>;
        pub fn consensus_network_ingest_pbft_next_votes_bundle_request(
            self: &BridgeConsensusNetworkApi,
            request: NetworkCanonicalRequestPacket,
        ) -> Result<NetworkIngressDecision>;
        pub fn consensus_network_ingest_pillar_votes_bundle_request(
            self: &BridgeConsensusNetworkApi,
            request: NetworkCanonicalRequestPacket,
        ) -> Result<NetworkIngressDecision>;
        pub fn consensus_network_ingest_get_pbft_sync_request(
            self: &BridgeConsensusNetworkApi,
            request: NetworkGetPbftSyncRequest,
        ) -> Result<NetworkIngressDecision>;
        pub fn consensus_network_ingest_pbft_blocks_bundle(
            self: &BridgeConsensusNetworkApi,
            packet_rlp: Vec<u8>,
            source_payload_id: u64,
        ) -> Result<NetworkIngressDecision>;
        pub fn consensus_network_ingest_get_dag_sync_request(
            self: &BridgeConsensusNetworkApi,
            request: NetworkGetDagSyncRequest,
        ) -> Result<NetworkIngressDecision>;
        pub fn consensus_network_prepare_egress(
            self: &BridgeConsensusNetworkApi,
            request: NetworkEgressPrepareRequest,
        ) -> Result<NetworkEgressPreparation>;
        pub fn consensus_network_plan_egress(
            self: &BridgeConsensusNetworkApi,
            token: u64,
            peers: Vec<NetworkEgressPeerSnapshot>,
        ) -> Result<NetworkIngressDecision>;
        pub fn consensus_network_cancel_egress(
            self: &BridgeConsensusNetworkApi,
            token: u64,
        ) -> Result<bool>;
        pub fn consensus_network_begin_pbft_sync(
            self: &BridgeConsensusNetworkApi,
            request: NetworkPbftSyncStartRequest,
        ) -> Result<NetworkPbftSyncStartOutcome>;
        pub fn consensus_network_ingest_status_packet(
            self: &BridgeConsensusNetworkApi,
            request: NetworkStatusPacketRequest,
        ) -> Result<NetworkStatusPacketReport>;
        pub fn consensus_network_build_status_packet(
            self: &BridgeConsensusNetworkApi,
            request: NetworkStatusPacketBuildRequest,
        ) -> Result<NetworkStatusPacketBuildOutcome>;
        pub fn consensus_network_apply_pbft_sync_command(
            self: &BridgeConsensusNetworkApi,
            request: NetworkPbftSyncCommand,
        ) -> Result<NetworkPbftSyncCommandOutcome>;
        pub fn consensus_network_request_pending_dag_blocks(
            self: &BridgeConsensusNetworkApi,
            transport_lane: u32,
            source_payload_id: u64,
            facts: NetworkPendingDagBlocksRequestFacts,
        ) -> Result<NetworkIngressDecision>;
        pub fn consensus_network_begin_pbft_sync_ingress(
            self: &BridgeConsensusNetworkApi,
            packet_rlp: &[u8],
            source_payload_id: u64,
            source_peer_id: [u8; 64],
            sync_generation: u64,
            slashing_submitters: Vec<SlashingSubmitterIdentity>,
        ) -> Result<PbftSyncIngressStep>;
        pub fn consensus_network_report_pbft_sync_ingress_slashing(
            self: &BridgeConsensusNetworkApi,
            proof_hash: [u8; 32],
            transaction_inserted: bool,
            source_payload_id: u64,
            source_peer_id: [u8; 64],
            sync_generation: u64,
        ) -> Result<PbftSyncIngressStep>;
        pub fn consensus_network_report_verified_vote_slashing_submission(
            self: &BridgeConsensusNetworkApi,
            proof_hash: &[u8; 32],
            transaction_inserted: bool,
        ) -> Result<bool>;
        pub fn consensus_network_transaction_gas_price_bid(
            network: &BridgeConsensusNetworkApi,
        ) -> Result<[u8; 32]>;
        pub fn consensus_network_submit_transaction(
            network: &BridgeConsensusNetworkApi,
            request: PublicTransactionSubmissionRequest,
        ) -> Result<PublicTransactionSubmissionReport>;
        /// Returns admission results for a canonical transaction packet.
        pub fn consensus_network_ingest_transaction_packet(
            network: &BridgeConsensusNetworkApi,
            request: NetworkTransactionPacketRequest,
        ) -> Result<NetworkTransactionPacketReport>;
    }
}
