//! Bootstrap, storage administration, and public transaction ABI for the application owner.

use crate::consensus_host_ports::consensus_application_live_status;
use crate::dag_transaction_service::*;
use crate::storage_admin::*;

#[cxx::bridge(namespace = "rustaxa")]
pub mod declarations {
    unsafe extern "C++" {
        include!("rustaxa-native-config/src/lib.rs.h");
        type ConsensusApplicationBootstrapConfig =
            rustaxa_native_config::ConsensusApplicationBootstrapConfig;
    }

    struct LightHistoryPruneRequest {
        end_period_exclusive: u64,
        first_retained_dag_level: u64,
        live_cleanup: bool,
        non_block_periods_to_keep: u64,
    }

    struct LightHistoryPruneReport {
        changed: bool,
        end_period_exclusive: u64,
        first_retained_dag_level: u64,
        rebuilt_secondary_indexes: bool,
    }

    struct StorageConformanceObservation {
        key: String,
        value: String,
    }

    /// Canonical signed transaction and the chain policy at `last_block_number`.
    struct PublicTransactionSubmissionRequest {
        transaction_rlp: Vec<u8>,
        expected_chain_id: u64,
        maximum_gas_limit: u64,
        minimum_gas_price: [u8; 32],
        last_block_number: u64,
        cornus_active: bool,
    }

    /// A rejected transaction clears `accepted`. Malformed input and backend failures return bridge errors.
    struct PublicTransactionSubmissionReport {
        transaction_hash: [u8; 32],
        accepted: bool,
        message: String,
        verification_status: u8,
        queue_status_found: bool,
        queue_status: u8,
        transaction_observed: bool,
    }

    /// Canonical transaction-packet ingress plus immutable chain policy.
    struct NetworkTransactionPacketRequest {
        transport_lane: u32,
        peer_id: [u8; 64],
        source_payload_id: u64,
        packet_rlp: Vec<u8>,
        expected_chain_id: u64,
        maximum_gas_limit: u64,
        minimum_gas_price: [u8; 32],
        last_block_number: u64,
        cornus_active: bool,
    }

    impl Vec<DagHash> {}

    struct DagHash {
        hash: [u8; 32],
    }

    /// Hot application-root PBFT status used by App scheduling and networking.
    struct HostConsensusLiveStatus {
        period: u64,
        round: u64,
        step: u64,
        finalized_chain_size: u64,
        syncing_period: u64,
        sync_queue_size: u64,
        has_current_node_votes: bool,
        current_node_votes: u64,
        has_total_eligible_votes: bool,
        total_eligible_votes: u64,
    }

    /// One validator's eligible DPoS vote count returned by FinalChain queries.
    struct HostValidatorVoteCount {
        address: [u8; 20],
        vote_count: u64,
    }

    extern "Rust" {
        type BridgeConsensusApplication;

        pub fn consensus_application_prune_light_history(
            runtime: &BridgeConsensusApplication,
            request: LightHistoryPruneRequest,
        ) -> Result<LightHistoryPruneReport>;
        pub fn consensus_application_run_storage_conformance_v1(
            runtime: &BridgeConsensusApplication,
        ) -> Result<Vec<StorageConformanceObservation>>;
        pub fn create_consensus_application(
            config: ConsensusApplicationBootstrapConfig,
        ) -> Result<Box<BridgeConsensusApplication>>;
        pub fn consensus_application_live_status(
            application: &BridgeConsensusApplication,
        ) -> Result<HostConsensusLiveStatus>;
        pub fn consensus_application_submit_transaction(
            application: &BridgeConsensusApplication,
            request: PublicTransactionSubmissionRequest,
        ) -> Result<PublicTransactionSubmissionReport>;
    }
}
