//! Application-only CXX boundary for concrete consensus host leaves.
//!
//! Its dedicated translation unit keeps storage and query leaf links from
//! retaining callbacks implemented only by the C++ application shell.

use crate::consensus_host_ports::consensus_application_run_with_rust_network;
use crate::dag_transaction_service::BridgeConsensusApplication;
use crate::production_ffi::BridgeProductionNetwork;

unsafe impl cxx::ExternType for BridgeProductionNetwork {
    type Id = cxx::type_id!("rustaxa::BridgeProductionNetwork");
    type Kind = cxx::kind::Opaque;
}

unsafe impl cxx::ExternType for BridgeConsensusApplication {
    type Id = cxx::type_id!("rustaxa::BridgeConsensusApplication");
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
        include!("rustaxa-bridge/src/production_ffi.rs.h");

        type BridgeProductionNetwork = crate::production_ffi::BridgeProductionNetwork;

        type BridgeConsensusApplication =
            crate::dag_transaction_service::BridgeConsensusApplication;
        type DagHash = crate::ffi::rustaxa_ffi::DagHash;
        type HostValidatorVoteCount = crate::ffi::rustaxa_ffi::HostValidatorVoteCount;
        type PublicTransactionSubmissionReport =
            crate::ffi::rustaxa_ffi::PublicTransactionSubmissionReport;
        #[namespace = "taraxa"]
        type ConsensusProcessPort;
        #[namespace = "taraxa"]
        type ConsensusSignerPort;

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
        #[cxx_name = "consensusObserve"]
        fn consensus_observe(
            self: &ConsensusProcessPort,
            request: &HostConsensusObservationRequest,
        ) -> Result<HostConsensusObservationReport>;

    }

    extern "Rust" {
        /// Runs one native consensus scheduler generation with an active Rust host.
        pub fn consensus_application_run_with_rust_network(
            application: &BridgeConsensusApplication,
            process: &ConsensusProcessPort,
            signer: &ConsensusSignerPort,
            network: &BridgeProductionNetwork,
        ) -> Result<ConsensusRunExit>;
    }
}
