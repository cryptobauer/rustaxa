//! The sole existing-chain factory and its closed operation clients.
#[cfg(all(test, feature = "production_integration_test"))]
mod fixture_tests;
#[cfg(all(test, feature = "production_integration_test"))]
mod integration_tests;
#[cfg(all(test, feature = "production_integration_test"))]
mod publication_tests;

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
use anyhow::{Result, bail, ensure};
use rustaxa_consensus::consensus_application_runtime::{OwnedDagGasReport, OwnedDagGasRequest};
use rustaxa_consensus::*;
use rustaxa_consensus::{
    BoundConsensusApplication, ConsensusExecutionPort, ConsensusObserverPort, ConsensusProcessPort,
    ConsensusRunExit, ConsensusTransportPort, PillarAnchorStateReport, PillarAnchorStateRequest,
    PublicTransactionSubmissionReport,
};
use rustaxa_storage::capture_concrete_failure;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Instant;
#[cfg(all(test, feature = "production_integration_test"))]
use tiny_keccak::{Hasher, Keccak};

pub struct ProductionBootstrapConfig {
    pub selected: Arc<rustaxa_config::SelectedProductionConfig>,
    pub concrete_path: PathBuf,
}

#[derive(Clone)]
pub struct ProductionApplication {
    inner: Arc<ProductionOwnerInner>,
}

type SubmissionObserver = dyn Fn([u8; 32]) + Send + Sync;

struct ProductionOwnerInner {
    application: BoundConsensusApplication,
    publication: ProductionOwnerPublicationAuthority,
    vrf: vrf::ProductionVrfKeys,
    public_submission: RwLock<Option<Arc<SubmissionObserver>>>,
}

enum ProductionExecutionState<'a> {
    Scheduler(&'a ProductionApplication),
    Network(&'a ProductionApplication),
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
        owner
            .inner
            .application
            .with_proposal_transition_preparation(
                &owner.inner.publication,
                block_rlp,
                owner_generation,
                crate::production_transition::check_candidate_transactions,
            )
    }

    fn publish_scheduled_certificate(
        &self,
        selection: rustaxa_consensus::consensus_application_runtime::ScheduledCertificate<'_>,
    ) -> Result<bool> {
        let Self::Scheduler(owner) = self else {
            bail!("PRODUCTION_EXECUTION_PLAN_UNAVAILABLE: certified preparation before writes");
        };
        let prepared = owner
            .inner
            .application
            .with_scheduled_certificate_preparation(&selection, |context, concrete, native| {
                crate::production_transition::execute(context, concrete, native)
                    .map_err(|error| {
                        if error.is::<crate::production_transition::ProductionTransitionHardError>() {
                            rustaxa_consensus::consensus_application_runtime::ScheduledCertificateRejected(error.to_string()).into()
                        } else {
                            error
                        }
                    })?
                    .into_verified()
            })?;
        let Some(prepared) = prepared else {
            return Ok(false);
        };
        match owner.publish_verified_transition(prepared) {
            Ok(_) => Ok(true),
            Err(error) if error.is::<ScheduledCertificateStale>() => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn publish_synced_certificate(
        &self,
        selection: &rustaxa_consensus::consensus_application_runtime::ScheduledSyncedCertificate,
    ) -> Result<bool> {
        let Self::Scheduler(owner) = self else {
            bail!("PRODUCTION_EXECUTION_PLAN_UNAVAILABLE: synced certificate");
        };
        let prepared = owner
            .inner
            .application
            .with_synced_certificate_preparation(selection, |context, concrete, native| {
                crate::production_transition::execute(context, concrete, native)
                    .map_err(|error| {
                        if error.is::<crate::production_transition::ProductionTransitionHardError>() {
                            rustaxa_consensus::consensus_application_runtime::SyncedCertificateRejected(error.to_string()).into()
                        } else {
                            error
                        }
                    })?
                    .into_verified()
            })?;
        let Some(prepared) = prepared else {
            return Ok(false);
        };
        match owner.publish_verified_transition(prepared) {
            Ok(_) => Ok(true),
            Err(error) if error.is::<ScheduledCertificateStale>() => Ok(false),
            Err(error) => Err(error),
        }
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

fn log_publication<T>(period: u64, publish: impl FnOnce() -> Result<T>) -> Result<T> {
    let started = Instant::now();
    let (result, storage_operation) = capture_concrete_failure(publish);
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match &result {
        Ok(_) => {
            tracing::debug!(target: "rustaxa::storage", event = "storage_operation_completed",
            operation = "publish_commit", period, elapsed_ms, "Published storage commit")
        }
        Err(error) if !error.is::<ScheduledCertificateStale>() => {
            tracing::error!(target: "rustaxa::storage", event = "storage_operation_failed",
                operation = "publish_commit", period, elapsed_ms, storage_operation,
                error_class = operator_error_class(error).unwrap_or("other"),
                "Cannot publish storage commit");
        }
        Err(_) => {}
    }
    result
}

impl ProductionApplication {
    /// Publishes a checked transition and returns its committed identity.
    /// A scheduler-selected successor can continue on this owner. An interrupted
    /// publication or a transition without a live successor requires reopen.
    pub fn publish_verified_transition(
        &self,
        prepared: crate::PreparedVerifiedProductionTransition,
    ) -> Result<rustaxa_types::concrete_state::ConcreteStateIdentity> {
        log_publication(prepared.next_identity().period.as_u64(), || {
            prepared.publish(&self.inner.application, &self.inner.publication, 0)
        })
    }

    #[cfg(all(test, feature = "production_integration_test"))]
    pub fn integration_publish_at(
        &self,
        prepared: crate::PreparedVerifiedProductionTransition,
        stop: u8,
    ) -> Result<rustaxa_types::concrete_state::ConcreteStateIdentity> {
        prepared.publish(&self.inner.application, &self.inner.publication, stop)
    }
    /// Executes an exact candidate's ordered transactions under one current
    /// owner read scope. The result has no effect or publication authority.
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
        self.inner.application.with_transition_preparation(
            block_rlp,
            |context, concrete, native| {
                crate::production_transition::execute(context, concrete, native)
            },
        )
    }
    /// Computes with an admitted current certificate. The result cannot publish.
    #[cfg(all(test, feature = "production_integration_test"))]
    pub fn prepare_certified_transition(
        &self,
        block_rlp: &[u8],
        certified_round: u64,
    ) -> Result<crate::PreparedProductionTransition> {
        self.inner
            .application
            .with_certified_transition_preparation(
                block_rlp,
                certified_round,
                |context, concrete, native| {
                    crate::production_transition::execute(context, concrete, native)
                },
            )
    }

    /// Prepares a verified transition for publication by the same owner.
    /// Publication rechecks the certificate and the current predecessor.
    #[cfg(all(test, feature = "production_integration_test"))]
    pub fn prepare_verified_certified_transition(
        &self,
        block_rlp: &[u8],
        certified_round: u64,
    ) -> Result<crate::PreparedVerifiedProductionTransition> {
        self.inner
            .application
            .with_verified_certified_transition_preparation(
                block_rlp,
                certified_round,
                |context, concrete, native| {
                    crate::production_transition::execute(context, concrete, native)?
                        .into_verified()
                },
            )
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

    /// Sets the observer for accepted local public submissions. The observer
    /// runs after native admission releases its mutation scope.
    pub fn observe_public_submission(&self, observer: impl Fn([u8; 32]) + Send + Sync + 'static) {
        *self
            .inner
            .public_submission
            .write()
            .expect("public submission observer") = Some(Arc::new(observer));
    }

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
            },
            transport,
            &ProductionExecutionState::Scheduler(self),
            observer,
        )
    }
}

pub struct ProductionNetworkClient {
    owner: ProductionApplication,
}
#[derive(Clone)]
pub struct ProductionQueryClient {
    owner: ProductionApplication,
}
pub struct ProductionAdminClient {
    owner: ProductionApplication,
}

impl ProductionAdminClient {
    pub fn prune_light_history(
        &self,
        request: rustaxa_storage::LightHistoryPruneRequest,
    ) -> Result<rustaxa_storage::LightHistoryPruneReport> {
        self.owner.inner.application.prune_light_history(request)
    }
}

#[cfg(test)]
mod tests;
