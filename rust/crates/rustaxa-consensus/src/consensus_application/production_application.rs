//! Closed existing-chain assembly. This module grants no corrected execution authority.
#[cfg(feature = "production_integration_test")]
pub(crate) mod integration_fixture;
use super::*;
mod certified_publication;
mod dag_gas;
pub use dag_gas::DagGasState;
mod proposal_egress;
mod transition_preparation;
use crate::consensus_query_api::*;
use crate::final_chain::{NativePredecessorCapture, NativePredecessorLimits};
use crate::network_api::*;
use crate::pbft_chain::{load_persisted_pbft_chain_head_identity, restore_pbft_chain_from_storage};
use crate::pbft_execution_validation::PbftExecutionSchedule;
use crate::verified_votes::PbftVoteType;
use crate::{
    DagNonFinalizedIndex, DagRuntimeStatus, PbftSyncIngressStep, SlashingSubmitterIdentity,
    TransactionPoolStatus,
};
pub use certified_publication::ProductionOwnerPublicationAuthority;
pub(crate) use proposal_egress::ProposalEgressPacket;
use rustaxa_storage::application_control::{
    ApplicationConcreteState, ApplicationMutationScope, ApplicationOwner, ApplicationReadScope,
    PBFT_CERTIFIED_INTENT_KEY,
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

const READ_WAIT: Duration = Duration::from_secs(1);
const NATIVE_SOURCE_LIMIT: usize = 64 * 1024 * 1024;

mod network;
mod query;
mod restore;

use restore::{exact_status, read_committed_identity};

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
        let caller = std::panic::Location::caller();
        let guard = self.owner.try_read(READ_WAIT).map_err(|error| {
            let message = format!("application read at {caller}: {error}");
            anyhow::Error::new(error).context(message)
        })?;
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
        let guard = self.owner.begin_mutation()?;
        ensure!(
            self.active.load(std::sync::atomic::Ordering::Acquire),
            "PRODUCTION_OWNER_REOPEN_REQUIRED"
        );
        Ok(guard)
    }
}

/// The core has no service getter and cannot issue a production client.
pub struct BoundConsensusApplication {
    core: ConsensusApplication,
    source: Arc<ApplicationScopeSource>,
    predecessor: std::sync::Mutex<certified_publication::PublicationPredecessor>,
    query: crate::ConsensusQueryApi,
    production_configuration: ProductionConfiguration,
    transition_policy: transition_preparation::TransitionPolicy,
}

/// A borrowed read action. It cannot publish state or authorize a vote.
pub struct ApplicationExecutionView<'a> {
    application: &'a BoundConsensusApplication,
    action: &'a BoundApplicationAction<'a>,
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

impl ApplicationExecutionView<'_> {
    pub fn production_configuration(&self) -> &ProductionConfiguration {
        &self.application.production_configuration
    }

    pub fn execution_configuration(&self) -> &crate::ExecutionConfiguration {
        // Qualification requires this value before the bound core is published.
        self.application
            .core
            .execution_configuration
            .as_ref()
            .expect("qualified configuration")
    }

    pub fn committed_identity(&self) -> Result<ConcreteStateIdentity> {
        self.action.validate(self.application)?;
        read_committed_identity(&self.application.core.storage)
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
    pub fn with_execution_view<R>(
        &self,
        operation: impl for<'scope> FnOnce(ApplicationExecutionView<'scope>) -> Result<R>,
    ) -> Result<R> {
        let action = self.source.read()?;
        action.validate(self)?;
        operation(ApplicationExecutionView {
            application: self,
            action: &action,
        })
    }

    #[doc(hidden)]
    pub fn check_concrete_observation(
        &self,
        observation: &ConcreteLifecycleObservation,
    ) -> Result<()> {
        let _action = self.source.read()?;
        ensure!(
            self.is_current_concrete_observation(observation)?,
            "PRODUCTION_CONCRETE_OBSERVATION_CHANGED"
        );
        ensure!(
            read_committed_identity(&self.core.storage)? == observation.committed,
            "PRODUCTION_PRIMARY_COMMITTED_IDENTITY_CHANGED"
        );
        Ok(())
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
        request: PublicTransactionSubmissionRequest,
    ) -> Result<PublicTransactionSubmissionReport> {
        let _action = self.source.mutation()?;
        self.core
            .submit_public_transaction_from_native_state(request)
    }

    #[doc(hidden)]
    pub fn prune_light_history(
        &self,
        request: rustaxa_storage::LightHistoryPruneRequest,
    ) -> Result<rustaxa_storage::LightHistoryPruneReport> {
        let _action = self.source.mutation()?;
        self.core.prune_light_history(request)
    }

    #[doc(hidden)]
    pub fn consensus_vote_status(&self) -> Result<super::ConsensusVoteStatus> {
        let _action = self.source.read()?;
        self.core.consensus_vote_status()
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
                source.owner.ensure_not_waiting()?;
                Ok(ApplicationOperationScope::Read(source.read()?))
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
    pub(crate) fn with_finalized_state_in_mutation<R>(
        &self,
        scope: &ApplicationMutationScope<'_>,
        period: Option<u64>,
        read: impl FnOnce(
            &rustaxa_storage::ConcreteCheckpointReaders,
            ConcreteStateIdentity,
        ) -> Result<R>,
    ) -> Result<Option<R>> {
        let Some((committed, requested)) = self.finalized_state_identities(period)? else {
            return Ok(None);
        };
        self.concrete_state
            .with_mutation_checkpoint(scope, committed, requested, |checkpoint| {
                read(checkpoint, requested)
            })
            .map(Some)
    }

    fn finalized_state_identities(
        &self,
        period: Option<u64>,
    ) -> Result<Option<(ConcreteStateIdentity, ConcreteStateIdentity)>> {
        let committed = read_committed_identity(&self.storage)?;
        let committed_period = committed.period.as_u64();
        let requested = match period {
            Some(period) if period > committed_period => return Ok(None),
            Some(period) if period < committed_period => {
                let bytes = self
                    .storage
                    .final_chain()
                    .block_header_raw(period)?
                    .context("PRODUCTION_QUERY_FINAL_CHAIN_HEADER_MISSING")?;
                let header =
                    StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&bytes))?;
                ConcreteStateIdentity {
                    period: FinalChainBlockNumber::new(period),
                    state_root: header.state_root.0,
                }
            }
            _ => committed,
        };
        Ok(Some((committed, requested)))
    }

    pub(crate) fn account_records(
        &self,
        expected_period: FinalChainBlockNumber,
        addresses: &[[u8; 20]],
    ) -> Result<Vec<Option<rustaxa_types::concrete_state::ConcreteAccountRecord>>> {
        let operation = self.mutation()?;
        let expected = read_committed_identity(&self.storage)?;
        ensure!(
            expected.period == expected_period,
            "PRODUCTION_ACCOUNT_HEAD_MISMATCH"
        );
        let records = self
            .concrete_state
            .accounts(&operation, expected, addresses)?;
        ensure!(
            records.len() == addresses.len(),
            "PRODUCTION_ACCOUNT_READ_COUNT_MISMATCH"
        );
        Ok(records)
    }
}

pub(crate) fn bounded_account_integer(bytes: &[u8]) -> Result<U256> {
    ensure!(
        bytes.len() <= 32,
        "PRODUCTION_ACCOUNT_ADMISSION_WIDTH_UNAVAILABLE"
    );
    Ok(U256::from_big_endian(bytes))
}

impl ApplicationScopeSource {
    pub(crate) fn wait_callback(
        &self,
    ) -> Result<rustaxa_storage::application_control::ApplicationWaitCallbackScope<'_>> {
        Ok(self.owner.try_wait_callback()?)
    }
}

/// Immutable admission values from the selected network. They are not network approval.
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
    fn from_selected(source: &rustaxa_native_config::SelectedProductionConfig) -> Self {
        Self {
            transaction_max_gas: source.transaction_max_gas().into(),
            transaction_min_gas_price: U256::from(source.transaction_min_gas_price()),
        }
    }
}

/// Complete production constructor identity. Historical execution bytes stay unchanged.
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
    pub(crate) fn check_admission_request(
        &self,
        request: &PublicTransactionSubmissionRequest,
        committed: FinalChainBlockNumber,
    ) -> Result<()> {
        ensure!(
            request.expected_chain_id == self.schedule.chain_id()
                && request.last_block_number == committed.as_u64()
                && request.maximum_gas_limit == self.admission.transaction_max_gas.as_u64()
                && request.minimum_gas_price == self.admission.transaction_min_gas_price
                && request.cornus_active == (committed.as_u64() >= self.cornus_period),
            "PRODUCTION_TRANSACTION_ADMISSION_POLICY_MISMATCH"
        );
        Ok(())
    }
}

#[cfg(test)]
mod wait_tests;

#[cfg(test)]
mod configuration_tests;
