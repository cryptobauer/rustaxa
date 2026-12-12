//! Opens or restores the paired stores and coordinates consensus, execution and publication.

#[cfg(all(test, feature = "production_integration_test"))]
mod fixture_tests;
#[cfg(all(test, feature = "production_integration_test"))]
mod integration_tests;
#[cfg(all(test, feature = "production_integration_test"))]
mod publication_tests;

mod metrics;
pub use metrics::ExecutionMetricsSnapshot;
use metrics::{ExecutionMetrics, PublicationOutcome};
mod network;
mod node_keys;
pub use node_keys::ProductionNodeKeys;
mod query;
/// Native socket host bound to the production application's protocol owners.
pub mod socket_host;
mod startup;
#[cfg(test)]
mod storage_logging_tests;
#[cfg(test)]
mod test_capture;
mod vrf;
use crate::production_transition::{ProductionTransitionHardError, execute as execute_period};
use anyhow::{Result, bail, ensure};
use rustaxa_consensus::consensus_application_runtime::{
    OwnedDagGasReport, OwnedDagGasRequest, ScheduledCertificate, ScheduledCertificateRejected,
    ScheduledSyncedCertificate, SyncedCertificateRejected,
};
use rustaxa_consensus::*;
use rustaxa_consensus::{
    BoundConsensusApplication, ConsensusExecutionPort, ConsensusObserverPort, ConsensusProcessPort,
    ConsensusRunExit, ConsensusTransportPort, PillarAnchorStateReport, PillarAnchorStateRequest,
    PublicTransactionSubmissionReport,
};
use rustaxa_storage::capture_concrete_failure;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
#[cfg(all(test, feature = "production_integration_test"))]
use tiny_keccak::{Hasher, Keccak};
pub use vrf::SigningFailureCounts;

/// The selected node configuration and the path to its concrete state store.
/// Fresh initialization requires `state_db` beside the primary `db` directory.
pub struct ProductionBootstrapConfig {
    pub selected: Arc<rustaxa_config::SelectedProductionConfig>,
    pub concrete_path: PathBuf,
}

/// Shared execution owner. Clones and clients use the same application and
/// publication state. Reopen the stores to recover an interrupted publication.
#[derive(Clone)]
pub struct ProductionApplication {
    inner: Arc<ProductionOwnerInner>,
}

type SubmissionObserver = dyn Fn([u8; 32]) + Send + Sync;

struct ProductionOwnerInner {
    application: BoundConsensusApplication,
    publication: ProductionOwnerPublicationAuthority,
    vrf: vrf::ProductionVrfKeys,
    signing_metrics: vrf::SigningMetrics,
    public_submission: RwLock<Option<Arc<SubmissionObserver>>>,
    metrics: Option<Box<ExecutionMetrics>>,
}

enum ProductionExecutionState<'a> {
    Scheduler(&'a ProductionApplication),
    Network(&'a ProductionApplication),
}

use rustaxa_types::validator_signals::consensus::{PreparationOutcome, PreparationSample};

fn preparation_failure(error: &anyhow::Error) -> PreparationOutcome {
    use rustaxa_consensus::ProductionPreparationUnavailable;
    match error.downcast_ref::<ProductionPreparationUnavailable>() {
        Some(reason) => match reason.0.as_str() {
            "committed state changed" | "native source changed" => {
                PreparationOutcome::PredecessorChanged
            }
            "ordered input source changed" | "certified reward source changed" => {
                PreparationOutcome::InputsChanged
            }
            _ => PreparationOutcome::Unavailable,
        },
        None => PreparationOutcome::Failed,
    }
}

fn publish_preparation(
    owner: &ProductionApplication,
    prepared: Result<Option<crate::PreparedVerifiedProductionTransition>>,
    mut sample: PreparationSample,
) -> Result<bool> {
    sample.complete();
    let prepared = match prepared {
        Ok(Some(prepared)) => prepared,
        Ok(None) => {
            sample.finish(PreparationOutcome::Unavailable);
            return Ok(false);
        }
        Err(error) => {
            sample.finish(preparation_failure(&error));
            return Err(error);
        }
    };
    let result = owner.publish_verified_transition(prepared);
    let outcome = match &result {
        Ok(_) => PreparationOutcome::Applied,
        Err(error) if error.is::<ScheduledCertificateStale>() => {
            PreparationOutcome::StalePublication
        }
        Err(_) => PreparationOutcome::Failed,
    };
    sample.finish(outcome);
    match result {
        Ok(_) => Ok(true),
        Err(error) if error.is::<ScheduledCertificateStale>() => Ok(false),
        Err(error) => Err(error),
    }
}

impl ConsensusExecutionPort for ProductionExecutionState<'_> {
    fn estimate_owned_dag_transaction_gas(
        &self,
        request: OwnedDagGasRequest<'_>,
    ) -> Result<Option<OwnedDagGasReport>> {
        let (Self::Scheduler(owner) | Self::Network(owner)) = self;
        owner.inner.application.with_owned_dag_gas_state(
            &owner.inner.publication,
            request,
            crate::production_dag_gas::estimate,
        )
    }

    fn check_proposal_transactions(
        &self,
        block_rlp: &[u8],
        owner_generation: u64,
    ) -> Result<Option<rustaxa_consensus::ProposalExecutionCheck>> {
        let Self::Scheduler(owner) = self else {
            bail!("PRODUCTION_PROPOSAL_EXECUTION_UNAVAILABLE");
        };
        let checked = owner
            .inner
            .application
            .with_proposal_transition_preparation(
                &owner.inner.publication,
                block_rlp,
                owner_generation,
                crate::production_transition::check_candidate_transactions,
            );
        match checked {
            Err(error) if owner.inner.application.uses_imported_concrete_state() => {
                tracing::warn!(target: "rustaxa::consensus", event = "imported_candidate_execution_unavailable",
                    owner_generation, candidate = ?rustaxa_types::keccak256(block_rlp),
                    %error, "Skipped local vote because the candidate could not be verified");
                Ok(Some(rustaxa_consensus::ProposalExecutionCheck::Unavailable(
                    rustaxa_consensus::pbft_execution_validation::PbftExecutionUnavailable::ExecutorUnavailable,
                )))
            }
            result => result,
        }
    }

    fn publish_scheduled_certificate(&self, selection: ScheduledCertificate<'_>) -> Result<bool> {
        let Self::Scheduler(owner) = self else {
            bail!("PRODUCTION_EXECUTION_PLAN_UNAVAILABLE: certified preparation before writes");
        };
        let mut sample = PreparationSample::start();
        let prepared = owner.with_period_timing(|elapsed| {
            owner
                .inner
                .application
                .with_scheduled_certificate_preparation(&selection, |context, concrete, native| {
                    sample.enter(context.request().snapshot().transactions().len());
                    execute_period(context, concrete, native, elapsed)
                        .map_err(|error| {
                            if error.is::<ProductionTransitionHardError>() {
                                ScheduledCertificateRejected(error.to_string()).into()
                            } else {
                                error
                            }
                        })?
                        .into_verified()
                })
        });
        publish_preparation(owner, prepared, sample)
    }

    fn publish_synced_certificate(&self, selection: &ScheduledSyncedCertificate) -> Result<bool> {
        let Self::Scheduler(owner) = self else {
            bail!("PRODUCTION_EXECUTION_PLAN_UNAVAILABLE: synced certificate");
        };
        let mut sample = PreparationSample::start();
        let prepared = owner.with_period_timing(|elapsed| {
            owner.inner.application.with_synced_certificate_preparation(
                selection,
                |context, concrete, native| {
                    sample.enter(context.request().snapshot().transactions().len());
                    execute_period(context, concrete, native, elapsed)
                        .map_err(|error| {
                            if error.is::<ProductionTransitionHardError>() {
                                SyncedCertificateRejected(error.to_string()).into()
                            } else {
                                error
                            }
                        })?
                        .into_verified()
                },
            )
        });
        publish_preparation(owner, prepared, sample)
    }

    fn load_pillar_anchor_state(
        &self,
        request: &PillarAnchorStateRequest,
    ) -> Result<PillarAnchorStateReport> {
        let Self::Scheduler(owner) = self else {
            bail!("PRODUCTION_PILLAR_SCHEDULER_REQUIRED");
        };
        let period = request.period.into();
        let (bridge_root, bridge_epoch) =
            owner
                .inner
                .application
                .with_finalized_execution_state(period, |state| {
                    ensure!(
                        state.period() == period,
                        "PRODUCTION_PILLAR_ANCHOR_ABOVE_HEAD"
                    );
                    crate::production_dag_gas::pillar_bridge_values(state)
                })?;
        Ok(PillarAnchorStateReport {
            effect_id: request.effect_id,
            succeeded: true,
            block_header_rlp: Vec::new(),
            state_root: [0; 32],
            bridge_root,
            bridge_epoch,
            validator_vote_counts: Vec::new(),
            signer_vote_counts: Vec::new(),
            total_eligible_vote_count: 0,
            error_code: String::new(),
        })
    }

    fn final_chain_native_projection_context(
        &self,
        _request_id: [u8; 32],
        _projection_hash: [u8; 32],
    ) -> Result<
        Option<rustaxa_consensus::native_projection_context::FinalChainNativeProjectionContext>,
    > {
        bail!("PRODUCTION_NATIVE_PROJECTION_UNAVAILABLE")
    }

    fn final_chain_native_lifecycle_authority(
        &self,
        _request_id: [u8; 32],
        _projection_hash: [u8; 32],
    ) -> Result<Option<rustaxa_consensus::native_projection_context::FinalChainLifecycleAuthority>>
    {
        bail!("PRODUCTION_NATIVE_LIFECYCLE_AUTHORITY_UNAVAILABLE")
    }
}

/// Returns an error class safe for operator logs.
pub fn operator_error_class(error: &anyhow::Error) -> Option<&'static str> {
    rustaxa_storage::storage_error_class(error).or_else(|| {
        error
            .chain()
            .any(|cause| cause.is::<crate::production_dag_gas::FinalizedSimulationError>())
            .then_some("evm_simulation")
    })
}

fn log_publication<T>(
    period: u64,
    metrics: Option<&ExecutionMetrics>,
    publish: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let started = Instant::now();
    let (result, storage_operation) = capture_concrete_failure(publish);
    let elapsed = started.elapsed();
    let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    let outcome = match &result {
        Ok(_) => {
            tracing::debug!(target: "rustaxa::storage", event = "storage_operation_completed",
                operation = "publish_commit", period, elapsed_ms, "Published storage commit");
            PublicationOutcome::Committed
        }
        Err(error) if !error.is::<ScheduledCertificateStale>() => {
            tracing::error!(target: "rustaxa::storage", event = "storage_operation_failed",
                operation = "publish_commit", period, elapsed_ms, storage_operation,
                error_class = operator_error_class(error).unwrap_or("other"),
                "Cannot publish storage commit");
            PublicationOutcome::Failed
        }
        Err(_) => PublicationOutcome::Stale,
    };
    if let Some(metrics) = metrics {
        metrics.observe_publication(outcome, elapsed);
    }
    result
}

impl ProductionApplication {
    fn with_period_timing<T>(
        &self,
        prepare: impl FnOnce(Option<&mut Option<Duration>>) -> Result<T>,
    ) -> Result<T> {
        let Some(metrics) = self.inner.metrics.as_deref() else {
            return prepare(None);
        };
        let mut elapsed = None;
        let result = prepare(Some(&mut elapsed));
        if let Some(elapsed) = elapsed {
            metrics.observe_execution(elapsed);
        }
        result
    }

    /// Publishes a checked transition and returns its committed identity.
    /// A scheduler-selected successor can continue on this owner. An interrupted
    /// publication or a transition without a live successor requires reopen.
    pub fn publish_verified_transition(
        &self,
        prepared: crate::PreparedVerifiedProductionTransition,
    ) -> Result<rustaxa_types::concrete_state::ConcreteStateIdentity> {
        self.publish_transition_at(prepared, 0)
    }

    fn publish_transition_at(
        &self,
        prepared: crate::PreparedVerifiedProductionTransition,
        stop: u8,
    ) -> Result<rustaxa_types::concrete_state::ConcreteStateIdentity> {
        log_publication(
            prepared.next_identity().period.as_u64(),
            self.inner.metrics.as_deref(),
            || prepared.publish(&self.inner.application, &self.inner.publication, stop),
        )
    }
    /// Verifies an exact candidate under one current owner read scope.
    /// Imported candidates also execute rewards and seal the next state root.
    /// Only a reached malformed proof produces a deterministic invalid result.
    #[cfg(all(test, feature = "production_integration_test"))]
    pub fn check_candidate_transactions(
        &self,
        block_rlp: &[u8],
    ) -> Result<rustaxa_consensus::pbft_execution_validation::PbftExecutionValidation> {
        self.inner.application.with_transition_preparation(
            block_rlp,
            crate::production_transition::check_candidate_transactions,
        )
    }

    /// Computes a private transition. This entry cannot publish or authorize a vote.
    #[cfg(all(test, feature = "production_integration_test"))]
    pub fn prepare_transition(
        &self,
        block_rlp: &[u8],
    ) -> Result<crate::PreparedProductionTransition> {
        self.with_period_timing(|elapsed| {
            self.inner
                .application
                .with_transition_preparation(block_rlp, |context, concrete, native| {
                    execute_period(context, concrete, native, elapsed)
                })
        })
    }
    /// Computes with an admitted current certificate. The result cannot publish.
    #[cfg(all(test, feature = "production_integration_test"))]
    pub fn prepare_certified_transition(
        &self,
        block_rlp: &[u8],
        certified_round: u64,
    ) -> Result<crate::PreparedProductionTransition> {
        self.with_period_timing(|elapsed| {
            self.inner
                .application
                .with_certified_transition_preparation(
                    block_rlp,
                    certified_round,
                    |context, concrete, native| execute_period(context, concrete, native, elapsed),
                )
        })
    }

    /// Prepares a verified transition for publication by the same owner.
    /// Publication rechecks the certificate and the current predecessor.
    #[cfg(all(test, feature = "production_integration_test"))]
    pub fn prepare_verified_certified_transition(
        &self,
        block_rlp: &[u8],
        certified_round: u64,
    ) -> Result<crate::PreparedVerifiedProductionTransition> {
        self.with_period_timing(|elapsed| {
            self.inner
                .application
                .with_verified_certified_transition_preparation(
                    block_rlp,
                    certified_round,
                    |context, concrete, native| {
                        execute_period(context, concrete, native, elapsed)?.into_verified()
                    },
                )
        })
    }

    pub fn network_client(&self) -> ProductionNetworkClient {
        ProductionNetworkClient {
            owner: self.clone(),
        }
    }
    pub fn query_client(&self) -> ProductionQueryClient {
        ProductionQueryClient {
            owner: self.clone(),
        }
    }
    pub fn admin_client(&self) -> ProductionAdminClient {
        ProductionAdminClient {
            owner: self.clone(),
        }
    }

    /// Replaces the observer for local submissions. The callback runs after
    /// admission releases its mutation scope, when the report sets `transaction_observed`.
    pub fn observe_public_submission(&self, observer: impl Fn([u8; 32]) + Send + Sync + 'static) {
        *self
            .inner
            .public_submission
            .write()
            .expect("public submission observer") = Some(Arc::new(observer));
    }

    /// Submits an encoded transaction against native state. Check the report for
    /// the admission result. An observed transaction can still await finalization.
    pub fn submit_public_transaction_from_native_state(
        &self,
        transaction_rlp: Vec<u8>,
    ) -> Result<PublicTransactionSubmissionReport> {
        let report = self
            .inner
            .application
            .submit_public_transaction_from_native_state(transaction_rlp)?;
        if report.transaction_observed {
            let observer = self
                .inner
                .public_submission
                .read()
                .expect("public submission observer")
                .clone();
            if let Some(observer) = observer {
                observer(report.transaction_hash.into());
            }
        }
        Ok(report)
    }

    /// Runs one scheduler generation. The host signs digests and this owner
    /// generates VRF proofs. Process, transport and callback errors propagate.
    pub fn run<P, S, T, O>(
        &self,
        process: &P,
        sign_digest: S,
        transport: &T,
        observer: &O,
    ) -> Result<ConsensusRunExit>
    where
        P: ConsensusProcessPort,
        S: Fn(&ConsensusSignRequest) -> Result<ConsensusSignReport>,
        T: ConsensusTransportPort,
        O: ConsensusObserverPort,
    {
        self.inner.application.run(
            process,
            &vrf::ProductionSigner {
                sign_digest,
                keys: &self.inner.vrf,
                metrics: &self.inner.signing_metrics,
            },
            transport,
            &ProductionExecutionState::Scheduler(self),
            observer,
        )
    }
}

/// Access to peer and protocol operations on the shared application.
pub struct ProductionNetworkClient {
    owner: ProductionApplication,
}
/// Reads live application state. Cloning the client does not pin a finalized height.
#[derive(Clone)]
pub struct ProductionQueryClient {
    owner: ProductionApplication,
}
/// Administrative operations on the same stores that serve application queries.
pub struct ProductionAdminClient {
    owner: ProductionApplication,
}

impl ProductionAdminClient {
    /// Applies the supplied period and DAG level cutoffs to primary store history.
    pub fn prune_light_history(
        &self,
        request: rustaxa_storage::LightHistoryPruneRequest,
    ) -> Result<rustaxa_storage::LightHistoryPruneReport> {
        self.owner.inner.application.prune_light_history(request)
    }
}

#[cfg(test)]
mod tests;
