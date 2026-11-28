//! Test bridge for historical storage and StateAPI recovery. The fixture archive is linked only to test executables.
use crate::dag_transaction_service::{create_consensus_application, BridgeConsensusApplication};

#[cxx::bridge(namespace = "rustaxa")]
pub mod declarations {
    /// Read-only state-db descriptor preflight before pending execution begins.
    struct HostFinalChainPreflightRequest {
        request_id: [u8; 32],
        next_period: u64,
        expected_prior_period: u64,
        expected_prior_state_root: [u8; 32],
        concrete_chain_identity: [u8; 32],
    }
    struct HostFinalChainPreflightReport {
        request_id: [u8; 32],
        state_api_epoch: u64,
        committed_period: u64,
        committed_state_root: [u8; 32],
        concrete_provenance_rlp: Vec<u8>,
        pending_concrete_marker_rlp: Vec<u8>,
        succeeded: bool,
        error_code: String,
    }
    struct StorageConformanceObservation {
        key: String,
        value: String,
    }

    unsafe extern "C++" {
        include!("rustaxa-bridge/src/application_host_ffi.rs.h");
        include!("historical_state.hpp");
        type BridgeConsensusApplication =
            crate::dag_transaction_service::BridgeConsensusApplication;
        type ConsensusApplicationBootstrapConfig =
            rustaxa_native_config::ConsensusApplicationBootstrapConfig;

        #[namespace = "taraxa"]
        type HistoricalState;
        fn committed(
            self: &HistoricalState,
            request: &HostFinalChainPreflightRequest,
        ) -> Result<HostFinalChainPreflightReport>;
        fn discard(
            self: &HistoricalState,
            marker: &[u8],
            epoch: u64,
        ) -> Result<HostFinalChainPreflightReport>;
    }
    extern "Rust" {
        fn create_consensus_application(
            config: ConsensusApplicationBootstrapConfig,
            maximum_transaction_gas: u64,
        ) -> Result<Box<BridgeConsensusApplication>>;
        fn consensus_application_run_storage_conformance_v1(
            application: &BridgeConsensusApplication,
        ) -> Result<Vec<StorageConformanceObservation>>;
        fn recover_historical_state(
            application: &BridgeConsensusApplication,
            state: &HistoricalState,
        ) -> Result<()>;
    }
}

impl rustaxa_consensus::final_chain_execution::FinalChainRecoveryLeaf
    for declarations::HistoricalState
{
    fn read_committed(
        &self,
        request: &rustaxa_consensus::FinalChainExternalEvmPreflightRequest,
    ) -> anyhow::Result<rustaxa_consensus::FinalChainExternalEvmPreflightReport> {
        let report = self.committed(&declarations::HostFinalChainPreflightRequest {
            request_id: request.request_id,
            next_period: request.next_period.as_u64(),
            expected_prior_period: request.expected_prior.period.as_u64(),
            expected_prior_state_root: request.expected_prior.state_root,
            concrete_chain_identity: request.concrete_chain_identity,
        })?;
        Ok(rustaxa_consensus::FinalChainExternalEvmPreflightReport {
            request_id: report.request_id,
            state_api_epoch: report.state_api_epoch,
            committed: rustaxa_consensus::FinalChainExternalEvmCommittedStateDescriptor {
                period: report.committed_period.into(),
                state_root: report.committed_state_root,
            },
            concrete_provenance_rlp: report.concrete_provenance_rlp,
            pending_concrete_marker_rlp: report.pending_concrete_marker_rlp,
            succeeded: report.succeeded,
            error_code: report.error_code,
        })
    }

    fn discard_transition(
        &self,
        request: &rustaxa_consensus::FinalChainExternalEvmDiscardRequest,
    ) -> anyhow::Result<rustaxa_consensus::FinalChainExternalEvmDiscardReport> {
        let report = self.discard(
            &request.concrete_marker_rlp,
            request.expected_state_api_epoch,
        )?;
        Ok(rustaxa_consensus::FinalChainExternalEvmDiscardReport {
            request_id: request.request_id,
            previous_state_api_epoch: request.expected_state_api_epoch,
            state_api_epoch: report.state_api_epoch,
            period: request.period,
            concrete_marker_rlp: request.concrete_marker_rlp.clone(),
            marker_hash: request.marker_hash,
            prior_state: request.prior_state,
            committed_state: rustaxa_consensus::FinalChainExternalEvmCommittedStateDescriptor {
                period: report.committed_period.into(),
                state_root: report.committed_state_root,
            },
            succeeded: report.succeeded,
            error_code: report.error_code,
        })
    }
}

/// Recovers the fixture before tests can access the paired stores. Propagates a rejected publication.
fn recover_historical_state(
    application: &BridgeConsensusApplication,
    state: &declarations::HistoricalState,
) -> anyhow::Result<()> {
    let report =
        rustaxa_consensus::initialize_and_recover_final_chain_application_state_at_joint_startup(
            application.0.historical()?.final_chain_for_bridge(),
            state,
        )?;
    anyhow::ensure!(
        matches!(report.status, 0 | 2),
        "ConsensusApplication startup rejected native external EVM publication recovery: {}",
        report.error_code
    );
    Ok(())
}

/// Returns the ordered observations for the v1 storage differential on a disposable root.
fn consensus_application_run_storage_conformance_v1(
    runtime: &BridgeConsensusApplication,
) -> anyhow::Result<Vec<declarations::StorageConformanceObservation>> {
    Ok(runtime
        .0
        .historical()?
        .run_storage_conformance_v1()?
        .into_iter()
        .map(|row| declarations::StorageConformanceObservation {
            key: row.key,
            value: row.value,
        })
        .collect())
}
