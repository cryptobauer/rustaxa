//! Bind consensus operations to the production application and its stores.
//!
//! Preparation borrows predecessor state for an unpublished transition.
//! Certified publication requires separate authority from the execution owner.
//! Restore checks the stored chain before exposing live services.
#[cfg(feature = "production_integration_test")]
pub(crate) mod integration_fixture;
#[cfg(feature = "packet_pipeline_bench")]
use super::benchmark_tx::{TxStage, finish_stage, start_stage};
use super::*;
mod account_state;
pub(crate) use account_state::{TransactionPacketAccounts, bounded_account_integer};
mod certified_publication;
mod dag_gas;
pub use dag_gas::{DagGasState, DashboardReplayInput};
mod proposal_egress;
mod transition_preparation;
use crate::consensus_query_api::*;
use crate::final_chain::{NativePredecessorCapture, NativePredecessorLimits};
use crate::network_api::*;
use crate::pbft_chain::{load_persisted_pbft_chain_head_identity, restore_pbft_chain_from_storage};
use crate::pbft_execution_validation::PbftExecutionSchedule;
use crate::{
    DagNonFinalizedIndex, DagRuntimeStatus, PbftSyncIngressStep, SlashingSubmitterIdentity,
    TransactionPoolStatus,
};
pub use certified_publication::ProductionOwnerPublicationAuthority;
pub(crate) use proposal_egress::{NextProposalEgress, ProposalEgressBatch, ProposalEgressPacket};
use rustaxa_pbft_voting::PbftVoteType;
use rustaxa_storage::application_control::{
    ApplicationAccountProofs, ApplicationConcreteState, ApplicationMutationScope, ApplicationOwner,
    ApplicationReadScope, PBFT_CERTIFIED_INTENT_KEY,
};
use rustaxa_storage::{Column, ConcreteLifecycleObservation};
use rustaxa_types::DposValidatorStake;
use rustaxa_types::concrete_state::ConcreteStateIdentity;
use rustaxa_types::{FinalChainBlockNumber, evm_correction::CorrectionStage};
use std::time::Duration;
pub use transition_preparation::{
    ApplicationTransitionContext, CheckedProposalExecution, ProductionCertificateProofError,
    ProductionPreparationUnavailable, ProposalExecutionCheck, ScheduledCertificateStale,
    VerifiedCertificateEvidence,
};

use rustaxa_types::validator_signals::rpc::GateClass;

const READ_WAIT: Duration = Duration::from_secs(1);
const NATIVE_SOURCE_LIMIT: usize = 64 * 1024 * 1024;

mod legacy_eligibility;
mod light_history;
mod network;
mod query;
mod restore;
mod restore_handoff;
mod restore_sources;

use restore_sources::exact_status;
pub(super) use restore_sources::read_committed_identity;

/// One permanent construction identity shared by the private application graph.
pub(crate) struct ApplicationScopeSource {
    owner: Arc<ApplicationOwner>,
    identity: Arc<()>,
    schedule: PbftExecutionSchedule,
    storage: Arc<Storage>,
    concrete_state: Arc<ApplicationConcreteState>,
    admission: ProductionAdmissionPolicy,
    cornus_period: u64,
    active: std::sync::atomic::AtomicBool,
}

#[derive(Clone)]
pub(crate) enum ApplicationComposition {
    Historical,
    Production(Arc<ApplicationScopeSource>),
}

impl ApplicationComposition {
    pub(crate) fn is_bound_to(&self, source: &Arc<ApplicationScopeSource>) -> bool {
        match self {
            Self::Historical => false,
            Self::Production(actual) => Arc::ptr_eq(actual, source),
        }
    }

    pub(crate) fn require_historical(&self) -> Result<()> {
        ensure!(
            matches!(self, Self::Historical),
            "PRODUCTION_UNBOUND_RUNTIME_ENTRY_REFUSED"
        );
        Ok(())
    }
}

pub(crate) struct BoundApplicationAction<'a> {
    source: &'a ApplicationScopeSource,
    guard: ApplicationReadScope<'a>,
    generation: u64,
}

impl ApplicationScopeSource {
    fn new(
        owner: Arc<ApplicationOwner>,
        schedule: PbftExecutionSchedule,
        storage: Arc<Storage>,
        concrete_state: Arc<ApplicationConcreteState>,
        admission: ProductionAdmissionPolicy,
        cornus_period: u64,
    ) -> Self {
        Self {
            owner,
            identity: Arc::new(()),
            schedule,
            storage,
            concrete_state,
            admission,
            cornus_period,
            active: std::sync::atomic::AtomicBool::new(true),
        }
    }

    #[track_caller]
    pub(crate) fn read(&self) -> Result<BoundApplicationAction<'_>> {
        self.read_class(GateClass::Other)
    }

    #[track_caller]
    fn read_class(&self, class: GateClass) -> Result<BoundApplicationAction<'_>> {
        let caller = std::panic::Location::caller();
        let guard = self
            .owner
            .try_read_class(READ_WAIT, class)
            .map_err(|error| {
                let message = format!("application read at {caller}: {error}");
                anyhow::Error::new(error).context(message)
            })?;
        self.bind_read(guard)
    }

    fn bind_read<'a>(
        &'a self,
        guard: ApplicationReadScope<'a>,
    ) -> Result<BoundApplicationAction<'a>> {
        ensure!(
            self.active.load(std::sync::atomic::Ordering::Acquire),
            "PRODUCTION_OWNER_REOPEN_REQUIRED"
        );
        let generation = guard.generation();
        Ok(BoundApplicationAction {
            source: self,
            guard,
            generation,
        })
    }

    pub(crate) fn mutation(&self) -> Result<ApplicationMutationScope<'_>> {
        self.mutation_class(GateClass::Other)
    }

    fn mutation_class(&self, class: GateClass) -> Result<ApplicationMutationScope<'_>> {
        #[cfg(feature = "packet_pipeline_bench")]
        let guard = super::benchmark_gate::measure(|| self.owner.begin_mutation_class(class))?;
        #[cfg(not(feature = "packet_pipeline_bench"))]
        let guard = self.owner.begin_mutation_class(class)?;
        ensure!(
            self.active.load(std::sync::atomic::Ordering::Acquire),
            "PRODUCTION_OWNER_REOPEN_REQUIRED"
        );
        Ok(guard)
    }
}

/// Live consensus services bound to a storage owner and its current generation.
/// Publication also requires the authority issued when the owner was restored.
pub struct BoundConsensusApplication {
    admitted_transactions: crate::transaction::admission::AdmittedTransactions,
    previous_transactions: crate::pbft_execution_validation::PreviousTransactions,
    core: ConsensusApplication,
    source: Arc<ApplicationScopeSource>,
    predecessor: std::sync::Mutex<certified_publication::PublicationPredecessor>,
    query: crate::ConsensusQueryApi,
    preparation_open: std::sync::atomic::AtomicBool,
    preparing_thread: std::sync::RwLock<Option<std::thread::ThreadId>>,
    production_configuration: ProductionConfiguration,
    transition_policy: transition_preparation::TransitionPolicy,
}

impl BoundApplicationAction<'_> {
    fn validate(&self, application: &BoundConsensusApplication) -> Result<()> {
        ensure!(
            Arc::ptr_eq(&self.source.identity, &application.source.identity)
                && self.guard.is_current()
                && self.guard.generation() == self.generation,
            "PRODUCTION_APPLICATION_READ_BINDING_CHANGED"
        );
        Ok(())
    }
}

impl BoundConsensusApplication {
    #[cfg(feature = "production_integration_test")]
    pub fn integration_runtime_tick(&self) -> Result<u64> {
        let _read = self.source.read()?;
        self.core
            .pbft
            .runtime_session_next()
            .map(|step| step.tick_id)
            .context("PRODUCTION_TEST_RUNTIME_CURSOR_MISSING")
    }

    #[cfg(feature = "production_integration_test")]
    pub fn integration_replace_runtime_tick(&self) -> Result<()> {
        let _operation = self.source.mutation()?;
        self.core.pbft.replace_owned_runtime_session_for_test()
    }

    #[doc(hidden)]
    pub fn is_bound_to(&self, owner: &ApplicationOwner) -> bool {
        std::ptr::eq(self.source.owner.as_ref(), owner) && owner.is_for(&self.core.storage)
    }

    #[doc(hidden)]
    /// Reads the requested finalized checkpoint under one application read scope.
    /// A future period has no result. Missing or incompatible retained data fails.
    pub fn with_finalized_state<R>(
        &self,
        period: Option<u64>,
        read: impl FnOnce(
            &rustaxa_storage::ConcreteCheckpointReaders,
            ConcreteStateIdentity,
        ) -> Result<R>,
    ) -> Result<Option<R>> {
        let action = self.source.read()?;
        self.with_finalized_state_in_action(&action, period, read)
    }

    fn with_finalized_state_in_action<R>(
        &self,
        action: &BoundApplicationAction<'_>,
        period: Option<u64>,
        read: impl FnOnce(
            &rustaxa_storage::ConcreteCheckpointReaders,
            ConcreteStateIdentity,
        ) -> Result<R>,
    ) -> Result<Option<R>> {
        action.validate(self)?;
        let Some((committed, requested)) = self.source.finalized_state_identities(period)? else {
            return Ok(None);
        };
        self.source
            .concrete_state
            .with_checkpoint(&action.guard, committed, requested, |checkpoint| {
                read(checkpoint, requested)
            })
            .map(Some)
    }

    pub fn submit_public_transaction_from_native_state(
        &self,
        transaction_rlp: Vec<u8>,
    ) -> Result<PublicTransactionSubmissionReport> {
        let (submission, proof) =
            super::transaction_ingress::PublicSubmission::decode_for_execution(transaction_rlp);
        let _action = self.source.mutation_class(GateClass::Submit)?;
        let report = self.core.ingress.admit_public_submission(submission)?;
        if report.accepted
            && let Some(proof) = proof
        {
            self.admitted_transactions.remember(proof);
        }
        Ok(report)
    }

    #[doc(hidden)]
    pub fn consensus_vote_status(&self) -> Result<super::ConsensusVoteStatus> {
        let _action = self.source.read()?;
        self.core.consensus_vote_status()
    }

    /// Returns whether this owner verifies imported contract state from Taraxa tries.
    pub fn uses_imported_concrete_state(&self) -> bool {
        self.core.final_chain.uses_imported_concrete_state()
    }

    /// Enables local PBFT vote counts before the runner starts.
    #[doc(hidden)]
    pub fn enable_validator_vote_metrics(&self) {
        self.core.pbft.enable_validator_vote_metrics();
    }

    /// Returns the process-local counts without querying storage.
    #[doc(hidden)]
    pub fn validator_vote_counts(&self) -> crate::ValidatorVoteCounts {
        self.core.pbft.validator_vote_counts()
    }

    #[doc(hidden)]
    pub fn validator_round_status(&self) -> Result<crate::ValidatorRoundStatus> {
        let _action = self.source.read()?;
        self.core.pbft.validator_round_status()
    }

    #[doc(hidden)]
    pub fn validator_vote_outcomes(&self) -> crate::ValidatorVoteOutcomes {
        self.core.pbft.validator_vote_outcomes()
    }

    /// Reports the latest process-local vote and local PBFT block publication count.
    #[doc(hidden)]
    pub fn validator_participation(&self) -> crate::ValidatorParticipationStatus {
        self.core.pbft.validator_participation()
    }

    /// Enables DAG proposal outcome counts before the runner starts.
    #[doc(hidden)]
    pub fn enable_dag_proposal_metrics(&self) {
        self.core.dag_transaction.enable_dag_proposal_metrics();
    }

    /// Reads DAG gauges without scanning the vertices or non-finalized levels.
    #[doc(hidden)]
    pub fn query_dag_metrics(&self) -> Result<crate::DagMetricsSnapshot> {
        let _action = self.source.read()?;
        self.core.dag_transaction.dag_metrics()
    }

    #[doc(hidden)]
    pub fn consensus_live_status(&self) -> Result<ConsensusLiveStatus> {
        let _action = self.source.read()?;
        self.core.consensus_live_status()
    }

    #[doc(hidden)]
    pub fn run<P, S, T, E, O>(
        &self,
        process: &P,
        signer: &S,
        transport: &T,
        evm: &E,
        observer: &O,
    ) -> Result<ConsensusRunExit>
    where
        P: ConsensusProcessPort,
        S: ConsensusSigningPort,
        T: ConsensusTransportPort,
        E: ConsensusExecutionPort,
        O: crate::ConsensusObserverPort,
    {
        self.core.runtime.run_bound(
            crate::ConsensusRuntimeServices {
                pbft: &self.core.pbft,
                dag: &self.core.dag_transaction,
                final_chain: &self.core.final_chain,
            },
            &self.source,
            process,
            signer,
            transport,
            evm,
            observer,
        )
    }
}

pub(crate) enum ApplicationOperationScope<'a> {
    Historical,
    Read(BoundApplicationAction<'a>),
    Mutation(&'a ApplicationScopeSource, ApplicationMutationScope<'a>),
}

impl ApplicationOperationScope<'_> {
    pub(crate) fn generation(&self) -> Option<u64> {
        match self {
            Self::Historical => None,
            Self::Read(action) => Some(action.generation),
            Self::Mutation(_, scope) => Some(scope.generation()),
        }
    }

    pub(crate) fn follows(&self, previous: Option<u64>) -> bool {
        match (previous, self.generation()) {
            (None, None) => true,
            (Some(previous), Some(current)) => previous.checked_add(1) == Some(current),
            _ => false,
        }
    }
}

impl ApplicationComposition {
    pub(crate) fn has_live_production_successor(&self) -> bool {
        matches!(self, Self::Production(source) if source.active.load(std::sync::atomic::Ordering::Acquire))
    }

    pub(crate) fn mutation(&self) -> Result<ApplicationOperationScope<'_>> {
        match self {
            Self::Historical => Ok(ApplicationOperationScope::Historical),
            Self::Production(source) => Ok(ApplicationOperationScope::Mutation(
                source,
                source.mutation()?,
            )),
        }
    }

    #[track_caller]
    pub(crate) fn callback(&self) -> Result<ApplicationOperationScope<'_>> {
        match self {
            Self::Historical => Ok(ApplicationOperationScope::Historical),
            Self::Production(source) => {
                let guard = source.owner.runtime_read()?;
                Ok(ApplicationOperationScope::Read(source.bind_read(guard)?))
            }
        }
    }

    pub(crate) fn require_execution_plan(&self, boundary: &'static str) -> Result<()> {
        match self {
            Self::Historical => Ok(()),
            Self::Production(_) => bail!("PRODUCTION_EXECUTION_PLAN_UNAVAILABLE: {boundary}"),
        }
    }
}

impl ApplicationScopeSource {
    pub(crate) fn wait_callback(
        &self,
    ) -> Result<rustaxa_storage::application_control::ApplicationWaitCallbackScope<'_>> {
        Ok(self.owner.try_wait_callback()?)
    }
}

/// Local transaction gas and price limits from the selected configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProductionAdmissionPolicy {
    transaction_max_gas: rustaxa_types::FinalChainGas,
    transaction_min_gas_price: U256,
}

impl ProductionAdmissionPolicy {
    pub fn transaction_max_gas(&self) -> rustaxa_types::FinalChainGas {
        self.transaction_max_gas
    }
    pub fn transaction_min_gas_price(&self) -> U256 {
        self.transaction_min_gas_price
    }
    fn from_selected(source: &rustaxa_config::SelectedProductionConfig) -> Self {
        Self {
            transaction_max_gas: source.transaction_max_gas().into(),
            transaction_min_gas_price: U256::from(source.transaction_min_gas_price()),
        }
    }
}

/// Canonical execution configuration and admission limits with their combined digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProductionConfiguration {
    canonical: Vec<u8>,
    digest: [u8; 32],
}

impl ProductionConfiguration {
    fn new(historical: &crate::ExecutionConfiguration, policy: &ProductionAdmissionPolicy) -> Self {
        use tiny_keccak::{Hasher, Keccak};
        let mut record = RlpStream::new_list(5);
        record
            .append(&b"rustaxa/production-configuration".as_slice())
            .append(&1_u8)
            .append(&historical.canonical_bytes())
            .append(&policy.transaction_max_gas.as_u64())
            .append(&policy.transaction_min_gas_price);
        let canonical = record.out().to_vec();
        let mut digest = [0; 32];
        let mut hash = Keccak::v256();
        hash.update(&canonical);
        hash.finalize(&mut digest);
        Self { canonical, digest }
    }
    pub fn canonical_bytes(&self) -> &[u8] {
        &self.canonical
    }
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }
}

impl ApplicationScopeSource {
    /// Captures the selected chain and admission limits when ingress is constructed.
    pub(super) fn transaction_policy(&self) -> transaction_ingress::TransactionAdmissionPolicy {
        transaction_ingress::TransactionAdmissionPolicy {
            chain_id: self.schedule.chain_id(),
            maximum_gas: self.admission.transaction_max_gas.as_u64(),
            minimum_price: self.admission.transaction_min_gas_price,
            cornus_period: self.cornus_period,
        }
    }
}

#[cfg(test)]
mod wait_tests;

#[cfg(test)]
mod configuration_tests;
