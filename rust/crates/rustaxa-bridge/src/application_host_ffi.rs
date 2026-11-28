//! Application-only CXX boundary for concrete consensus host leaves.
//!
//! Its dedicated translation unit keeps storage and query leaf links from
//! retaining callbacks implemented only by the C++ application shell.

use crate::consensus_host_ports::{
    consensus_application_run, consensus_network_ingest_dag_block_packet,
    consensus_network_ingest_dag_sync_packet,
};
use crate::dag_transaction_service::BridgeConsensusApplication;
use crate::ffi::BridgeConsensusNetworkApi;

unsafe impl cxx::ExternType for BridgeConsensusApplication {
    type Id = cxx::type_id!("rustaxa::BridgeConsensusApplication");
    type Kind = cxx::kind::Opaque;
}

unsafe impl cxx::ExternType for BridgeConsensusNetworkApi {
    type Id = cxx::type_id!("rustaxa::BridgeConsensusNetworkApi");
    type Kind = cxx::kind::Opaque;
}

#[cxx::bridge(namespace = "rustaxa")]
pub mod application_host_ffi {
    /// Stable identity for one native-consensus request executed by the host.
    struct HostEffectId {
        generation: u64,
        sequence: u64,
    }
    /// Blocking wait requested by the native consensus runner.
    struct HostWaitRequest {
        effect_id: HostEffectId,
        delay_ms: u64,
    }
    /// Result of one host wait. `outcome` is 0 for elapsed, 1 for stopped.
    struct HostWaitReport {
        effect_id: HostEffectId,
        outcome: u8,
    }
    /// Digest-signing request for a configured wallet index.
    struct HostSignRequest {
        effect_id: HostEffectId,
        wallet_index: u64,
        digest: [u8; 32],
    }
    /// Recoverable-signature result for one digest-signing request.
    struct HostSignReport {
        effect_id: HostEffectId,
        succeeded: bool,
        signature: Vec<u8>,
        error_code: String,
    }
    /// Gossips one canonical vote and its optional proposed PBFT block.
    struct HostGossipVoteRequest {
        effect_id: HostEffectId,
        vote_rlp: Vec<u8>,
        proposed_block_rlp: Vec<u8>,
        rebroadcast: bool,
    }
    /// Gossips one canonical PBFT vote bundle.
    struct HostGossipVoteBundleRequest {
        effect_id: HostEffectId,
        votes_bundle_rlp: Vec<u8>,
        rebroadcast: bool,
    }
    /// Gossips one canonical signed pillar-chain vote.
    struct HostGossipPillarVoteRequest {
        effect_id: HostEffectId,
        pillar_vote_rlp: Vec<u8>,
        rebroadcast: bool,
    }
    /// Publishes one locally committed canonical DAG block by hash.
    struct HostGossipDagBlockRequest {
        effect_id: HostEffectId,
        block_hash: [u8; 32],
        block_rlp: Vec<u8>,
    }
    /// Reports a malicious peer and canonical evidence to the network leaf.
    struct HostMaliciousPeerRequest {
        effect_id: HostEffectId,
        peer_id: [u8; 64],
        evidence_rlp: Vec<u8>,
    }
    /// Common acknowledgement for one operation-specific transport request.
    struct HostTransportReport {
        effect_id: HostEffectId,
        succeeded: bool,
        error_code: String,
    }
    /// Current physical transport availability and packet-queue pressure.
    struct HostTransportStatus {
        available: bool,
        packet_queue_over_limit: bool,
    }
    /// Post-commit public observation emitted by native consensus.
    struct HostConsensusObservationRequest {
        effect_id: HostEffectId,
        kind: u8,
        period: u64,
        hash: [u8; 32],
        canonical_rlp: Vec<u8>,
    }
    struct HostConsensusObservationReport {
        effect_id: HostEffectId,
        succeeded: bool,
        error_code: String,
    }
    /// Terminal reason returned by the blocking native consensus runner.
    struct ConsensusRunExit {
        generation: u64,
        reason: u8,
        error_code: String,
    }

    unsafe extern "C++" {
        include!("consensus/consensus_host_ports.hpp");
        include!("rustaxa-bridge/src/ffi.rs.h");

        type BridgeConsensusApplication =
            crate::dag_transaction_service::BridgeConsensusApplication;
        type DagHash = crate::ffi::rustaxa_ffi::DagHash;
        type HostValidatorVoteCount = crate::ffi::rustaxa_ffi::HostValidatorVoteCount;
        type PublicTransactionSubmissionReport =
            crate::ffi::rustaxa_ffi::PublicTransactionSubmissionReport;
        type NetworkTransactionPacketRequest =
            crate::ffi::rustaxa_ffi::NetworkTransactionPacketRequest;
        type NetworkTransactionPacketReport =
            crate::ffi::rustaxa_ffi::NetworkTransactionPacketReport;
        type NetworkDagPacketRequest = crate::ffi::rustaxa_ffi::NetworkDagPacketRequest;
        type NetworkDagBlockIngressReport = crate::ffi::rustaxa_ffi::NetworkDagBlockIngressReport;
        type NetworkDagSyncIngressReport = crate::ffi::rustaxa_ffi::NetworkDagSyncIngressReport;
        type BridgeConsensusNetworkApi = crate::ffi::BridgeConsensusNetworkApi;

        #[namespace = "taraxa"]
        type ConsensusProcessPort;
        #[namespace = "taraxa"]
        type ConsensusSignerPort;
        #[namespace = "taraxa"]
        type ConsensusTransportPort;

        #[cxx_name = "consensusNowMillis"]
        fn consensus_now_millis(self: &ConsensusProcessPort) -> u64;
        #[cxx_name = "consensusUnixTimeSeconds"]
        fn consensus_unix_time_seconds(self: &ConsensusProcessPort) -> u64;
        #[cxx_name = "consensusWait"]
        fn consensus_wait(
            self: &ConsensusProcessPort,
            request: &HostWaitRequest,
        ) -> Result<HostWaitReport>;
        #[cxx_name = "consensusStopRequested"]
        fn consensus_stop_requested(self: &ConsensusProcessPort, generation: u64) -> bool;

        #[cxx_name = "consensusSignDigest"]
        fn consensus_sign_digest(
            self: &ConsensusSignerPort,
            request: &HostSignRequest,
        ) -> Result<HostSignReport>;
        #[cxx_name = "consensusGossipVote"]
        fn consensus_gossip_vote(
            self: &ConsensusTransportPort,
            request: &HostGossipVoteRequest,
        ) -> Result<HostTransportReport>;
        #[cxx_name = "consensusGossipVoteBundle"]
        fn consensus_gossip_vote_bundle(
            self: &ConsensusTransportPort,
            request: &HostGossipVoteBundleRequest,
        ) -> Result<HostTransportReport>;
        #[cxx_name = "consensusGossipPillarVote"]
        fn consensus_gossip_pillar_vote(
            self: &ConsensusTransportPort,
            request: &HostGossipPillarVoteRequest,
        ) -> Result<HostTransportReport>;
        #[cxx_name = "consensusGossipDagBlock"]
        fn consensus_gossip_dag_block(
            self: &ConsensusTransportPort,
            request: &HostGossipDagBlockRequest,
        ) -> Result<HostTransportReport>;
        #[cxx_name = "consensusTransportStatus"]
        fn consensus_transport_status(self: &ConsensusTransportPort) -> HostTransportStatus;
        #[cxx_name = "consensusReportMaliciousPeer"]
        fn consensus_report_malicious_peer(
            self: &ConsensusTransportPort,
            request: &HostMaliciousPeerRequest,
        ) -> Result<HostTransportReport>;
        #[cxx_name = "consensusObserve"]
        fn consensus_observe(
            self: &ConsensusProcessPort,
            request: &HostConsensusObservationRequest,
        ) -> Result<HostConsensusObservationReport>;

    }

    extern "Rust" {
        /// Runs the production Rust consensus scheduler on the calling thread.
        ///
        /// The call rejects a historical application and borrows the process,
        /// signer, and transport ports until the scheduler stops or completes.
        pub fn consensus_application_run(
            application: &BridgeConsensusApplication,
            process: &ConsensusProcessPort,
            signer: &ConsensusSignerPort,
            transport: &ConsensusTransportPort,
        ) -> Result<ConsensusRunExit>;
        pub fn consensus_network_ingest_dag_block_packet(
            network: &BridgeConsensusNetworkApi,
            request: NetworkDagPacketRequest,
        ) -> Result<NetworkDagBlockIngressReport>;
        pub fn consensus_network_ingest_dag_sync_packet(
            network: &BridgeConsensusNetworkApi,
            request: NetworkDagPacketRequest,
        ) -> Result<NetworkDagSyncIngressReport>;

    }
}
