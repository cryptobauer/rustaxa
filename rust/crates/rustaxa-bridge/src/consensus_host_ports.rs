//! Thin CXX adapters for the blocking native consensus application runner.
//! This sole host caller converts exact carriers without retaining CXX references or secret keys.

use crate::application_host_bridge::application_host_ffi::*;
use crate::dag_transaction_service::BridgeConsensusApplication;
use crate::ffi::rustaxa_ffi::HostConsensusLiveStatus;
use crate::production_ffi::BridgeProductionNetwork;
use anyhow::{bail, Result};
use rustaxa_consensus::{
    ConsensusEffectId, ConsensusProcessPort as NativeProcessPort, ConsensusRunReason,
    ConsensusSignReport, ConsensusSignRequest, ConsensusWaitOutcome, ConsensusWaitReport,
    ConsensusWaitRequest,
};

struct ProcessPortAdapter<'a>(&'a ConsensusProcessPort, &'a BridgeProductionNetwork);

impl rustaxa_consensus::ConsensusObserverPort for ProcessPortAdapter<'_> {
    fn observe(
        &self,
        request: &rustaxa_consensus::ConsensusObservationRequest,
    ) -> Result<rustaxa_consensus::ConsensusObservationReport> {
        let report = self.0.consensus_observe(&HostConsensusObservationRequest {
            effect_id: to_ffi_effect_id(request.effect_id),
            kind: request.kind,
            period: request.period,
            hash: request.hash,
            canonical_rlp: request.canonical_rlp.clone(),
        })?;
        if report.succeeded {
            self.1.observe_commit(
                request.kind,
                request.period,
                request.hash,
                &request.canonical_rlp,
            );
        }
        Ok(rustaxa_consensus::ConsensusObservationReport {
            effect_id: to_native_effect_id(report.effect_id),
            succeeded: report.succeeded,
            error_code: report.error_code,
        })
    }
}

fn to_ffi_effect_id(id: ConsensusEffectId) -> HostEffectId {
    HostEffectId {
        generation: id.generation,
        sequence: id.sequence,
    }
}

fn to_native_effect_id(id: HostEffectId) -> ConsensusEffectId {
    ConsensusEffectId {
        generation: id.generation,
        sequence: id.sequence,
    }
}

impl NativeProcessPort for ProcessPortAdapter<'_> {
    fn now_millis(&self) -> u64 {
        self.0.consensus_now_millis()
    }

    fn unix_time_seconds(&self) -> u64 {
        self.0.consensus_unix_time_seconds()
    }

    fn wait(&self, request: &ConsensusWaitRequest) -> Result<ConsensusWaitReport> {
        let report = self.0.consensus_wait(&HostWaitRequest {
            effect_id: to_ffi_effect_id(request.effect_id),
            delay_ms: request.delay_ms,
        })?;
        let outcome = match report.outcome {
            0 => ConsensusWaitOutcome::Elapsed,
            1 => ConsensusWaitOutcome::Stopped,
            code => bail!("CONSENSUS_HOST_WAIT_INVALID_OUTCOME: {code}"),
        };
        Ok(ConsensusWaitReport {
            effect_id: to_native_effect_id(report.effect_id),
            outcome,
        })
    }

    fn stop_requested(&self, generation: u64) -> bool {
        self.0.consensus_stop_requested(generation)
    }
}

fn sign_digest(
    signer: &ConsensusSignerPort,
    request: &ConsensusSignRequest,
) -> Result<ConsensusSignReport> {
    let report = signer.consensus_sign_digest(&HostSignRequest {
        effect_id: to_ffi_effect_id(request.effect_id),
        wallet_index: request.wallet_index,
        digest: request.digest,
    })?;
    Ok(ConsensusSignReport {
        effect_id: to_native_effect_id(report.effect_id),
        succeeded: report.succeeded,
        signature: report.signature,
        error_code: report.error_code,
    })
}

/// Runs the real consensus scheduler with native transport and the process lifecycle ports.
pub fn consensus_application_run_with_rust_network(
    application: &BridgeConsensusApplication,
    process: &ConsensusProcessPort,
    signer: &ConsensusSignerPort,
    network: &BridgeProductionNetwork,
) -> Result<ConsensusRunExit> {
    let process = ProcessPortAdapter(process, network);
    let exit = application.0.production()?.run(
        &process,
        |request| sign_digest(signer, request),
        network.host(),
        &process,
    )?;
    Ok(run_exit(exit))
}

fn run_exit(exit: rustaxa_consensus::ConsensusRunExit) -> ConsensusRunExit {
    let reason = match exit.reason {
        ConsensusRunReason::Stopped => 0,
        ConsensusRunReason::Completed => 1,
    };
    ConsensusRunExit {
        generation: exit.generation,
        reason,
        error_code: String::new(),
    }
}

/// Returns the application-root hot PBFT status without an executor snapshot.
pub fn consensus_application_live_status(
    application: &BridgeConsensusApplication,
) -> Result<HostConsensusLiveStatus> {
    use crate::dag_transaction_service::ApplicationBackend;
    let (status, vote_status) = match &application.0 {
        #[cfg(feature = "production_integration_test")]
        ApplicationBackend::Historical(owner) => (
            owner.consensus_live_status()?,
            owner.consensus_vote_status()?,
        ),
        ApplicationBackend::Production(owner) => {
            let query = owner.query_client();
            (
                query.consensus_live_status()?,
                query.consensus_vote_status()?,
            )
        }
    };
    Ok(HostConsensusLiveStatus {
        period: status.period,
        round: status.round,
        step: status.step,
        finalized_chain_size: status.finalized_chain_size,
        syncing_period: status.syncing_period,
        sync_queue_size: status.sync_queue_size,
        has_current_node_votes: vote_status.current_node_votes.is_some(),
        current_node_votes: vote_status.current_node_votes.unwrap_or_default(),
        has_total_eligible_votes: vote_status.total_eligible_votes.is_some(),
        total_eligible_votes: vote_status.total_eligible_votes.unwrap_or_default(),
    })
}
