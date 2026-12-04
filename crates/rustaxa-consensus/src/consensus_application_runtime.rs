//! Native blocking lifecycle and host-leaf boundary for PBFT consensus.
//!
//! This module owns restart generations, effect identities, daemon scheduling,
//! and validation of host reports. Host ports expose only OS process mechanics,
//! key custody, physical transport, and concrete external-EVM execution. They
//! never receive a manager action or mutable consensus object.

mod callbacks;
mod dag_proposer;
mod effects;
mod finalization;
mod observation;
mod pillar;
mod ports;
mod runner;
mod slashing;
mod state_votes;
mod vote_broadcast;

pub(crate) use effects::OwnedDagGasOrigin;
pub use effects::{
    ConsensusEffectId, ConsensusObservationReport, ConsensusObservationRequest,
    ConsensusSignReport, ConsensusSignRequest, ConsensusTransportReport, ConsensusTransportStatus,
    ConsensusVrfReport, ConsensusVrfRequest, ConsensusWaitOutcome, ConsensusWaitReport,
    ConsensusWaitRequest, DagGasEstimateInput, DagGasEstimateReport, DagGasEstimateRequest,
    DagGasEstimateResult, EvmFinalizationReport, EvmFinalizationRequest, GossipDagBlockRequest,
    GossipPillarVoteRequest, GossipVoteBundleRequest, GossipVoteRequest, OwnedDagGasEstimate,
    OwnedDagGasReport, OwnedDagGasRequest, PillarAnchorStateReport, PillarAnchorStateRequest,
    PillarAnchorValidatorVoteCount, ReportMaliciousPeerRequest, RequestPillarVotes,
    SigningIdentity,
};
pub use ports::{
    ConsensusExecutionPort, ConsensusObserverPort, ConsensusProcessPort, ConsensusSigningPort,
    ConsensusTransportPort, ScheduledCertificate, ScheduledCertificateRejected,
    ScheduledSyncedCertificate, SyncedCertificateRejected,
};

#[cfg(test)]
use runner::ConsensusTimingOrigins;
use slashing::RuntimeSyncedLeaves;

/// Borrowed service owners used during one consensus run.
/// This value only groups existing borrows; readiness, generation and effect
/// checks remain in the runtime methods, with no new defaults or authority.
pub struct ConsensusRuntimeServices<'a> {
    /// PBFT protocol and finalization service.
    pub pbft: &'a PbftService,
    /// DAG transaction service used by the same application.
    pub dag: &'a DagTransactionService,
    /// Existing FinalChain owner used by this run.
    pub final_chain: &'a FinalChain,
}

struct FinalizationPorts<'a, S, T, E, O> {
    signer: &'a S,
    transport: &'a T,
    evm: &'a E,
    observer: &'a O,
}

struct SlashingPorts<'a, P, S, T> {
    process: &'a P,
    signer: &'a S,
    transport: &'a T,
}

struct PreparedProposalVote {
    block_rlp: Vec<u8>,
    vote: PbftGeneratedVote,
    task: ConsensusStateVoteTask,
    execution: Option<CheckedProposalExecution>,
}

enum OwnedVoteTransport {
    Completed(u64),
    Stale,
    Incomplete,
}

use crate::FinalChain;
use crate::consensus_application::DagProposerConfig;
use crate::consensus_application::production_application::{
    ApplicationComposition, ApplicationOperationScope, ApplicationScopeSource,
    CheckedProposalExecution, NextProposalEgress, ProposalEgressBatch, ProposalEgressPacket,
    ProposalExecutionCheck,
};
use crate::consensus_application_startup::{
    apply_startup_persisted_pillar_vote, apply_startup_pillar_anchor_state,
    apply_startup_pillar_vote, complete_consensus_startup, hydrate_recently_finalized_transactions,
    prepare_consensus_startup,
};
use crate::consensus_state_actions::{
    ConsensusStateActionRequest, ConsensusStateVoteCommit, ConsensusStateVoteTask,
    compose_bound_state_vote, compose_consensus_state_action,
};
use crate::consensus_value_proposal::{
    ConsensusValueProposalAction, complete_value_proposal_signing, compose_value_proposal,
};
use crate::dag_service::{
    DagProposerAddBlockReport, DagProposerSessionAction, DagProposerSessionBeginInput,
    DagProposerSigningReport, DagProposerVdfProofReport, DagProposerVrfReport,
};
use crate::dag_transaction_service::{
    DagAddBlockAccountNonceFact, DagAddBlockCompletion, DagAddBlockPrepareRequest,
    DagAddBlockTransactionPayload, DagProposerPackPrepareRequest, DagTransactionService,
};
use crate::maybe_broadcast_votes::{
    ConsensusVoteTransportRequest, MaybeBroadcastVotesActionId, MaybeBroadcastVotesBatch,
    MaybeBroadcastVotesCommit, MaybeBroadcastVotesInput, VoteBroadcastAcknowledgement,
    VoteBroadcastCounters, select_maybe_broadcast_votes,
    validate_maybe_broadcast_votes_acknowledgements,
};
use crate::pbft_application_finalization::{
    PbftApplicationAccountFact, PbftApplicationAccountFactsReport, PbftApplicationEvmReport,
    PbftApplicationFinalizationRequest, PbftApplicationFinalizationStep,
    PbftApplicationPillarAnchorReport, PbftApplicationPillarObservation,
    prepare_certified_pbft_application_finalization, prepare_pbft_application_finalization,
    report_pbft_application_finalization_account_facts, report_pbft_application_finalization_evm,
    report_pbft_application_finalization_pillar_anchor,
    report_pbft_application_finalization_pillar_gossip,
    report_pbft_application_finalization_pillar_signature,
};
use crate::pbft_manager::{
    PbftManagerRuntimeAction, PbftManagerRuntimeActionReport, PbftManagerRuntimeActionResultCode,
    PbftManagerRuntimeStateCode, PbftManagerRuntimeStatus, PbftManagerRuntimeTickFact,
};
use crate::pbft_service::{
    PbftLifecycleActionStatus, PbftLocalProposalCandidate, PbftLocalProposalSelectionRequest,
    PbftProcessSyncedLeaves, PbftRoundAdvanceActionOutcome, PbftService,
};
use crate::pbft_vote_generation::{
    PbftGeneratedVote, PbftVoteGenerationPublicInput, PbftVoteVrfRequest,
    complete_pbft_vote_signing, prepare_pbft_vote_vrf,
};
use crate::pbft_vote_validation::{
    PbftPublicProposerSortitionInput, inspect_canonical_pbft_vote, prepare_public_proposer_vrf,
};
use crate::transaction_packing_service::TransactionPackingEstimate;
use crate::vdf_executor::{NativeVdfExecutor, NativeVdfPollResult, NativeVdfRequest};
use crate::verified_votes::TwoTPlusOneVotedBlockType;
use anyhow::{Context, Result, bail, ensure};
use rlp::Rlp;
use rustaxa_pbft_voting::PbftVoteType;
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const CONSENSUS_OBSERVATION_KIND_PILLAR_BLOCK: u8 = 3;
const CONSENSUS_OBSERVATION_KIND_FINALIZED_BLOCK: u8 = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RuntimeWaitOutcome {
    Elapsed(Option<u64>),
    Stopped,
    StaleWork,
}

impl From<ConsensusWaitOutcome> for RuntimeWaitOutcome {
    fn from(value: ConsensusWaitOutcome) -> Self {
        match value {
            ConsensusWaitOutcome::Elapsed => Self::Elapsed(None),
            ConsensusWaitOutcome::Stopped => Self::Stopped,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StartupPersistedPillarVoteFacts {
    Retry,
    Ready {
        validator_vote_count: u64,
        total_eligible_vote_count: u64,
    },
}

fn startup_persisted_pillar_vote_facts(
    report: &PillarAnchorStateReport,
) -> Result<StartupPersistedPillarVoteFacts> {
    if !report.succeeded {
        return Ok(StartupPersistedPillarVoteFacts::Retry);
    }
    ensure!(
        report.signer_vote_counts.len() == 1,
        "CONSENSUS_STARTUP_PERSISTED_PILLAR_VOTE_FACT_COUNT_MISMATCH"
    );
    Ok(StartupPersistedPillarVoteFacts::Ready {
        validator_vote_count: report.signer_vote_counts[0],
        total_eligible_vote_count: report.total_eligible_vote_count,
    })
}

/// Classifies one persisted-vote anchor attempt without weakening effect
/// correlation. Concrete-EVM or native-state unavailability is retryable
/// during startup, while a stale effect report is an application invariant
/// violation and must fail the run instead of entering an infinite retry.
fn startup_persisted_pillar_vote_report(
    report: Result<PillarAnchorStateReport>,
) -> Result<StartupPersistedPillarVoteFacts> {
    match report {
        Ok(report) => startup_persisted_pillar_vote_facts(&report),
        Err(error)
            if error.chain().any(|cause| {
                matches!(
                    cause.to_string().as_str(),
                    "CONSENSUS_RUNTIME_STALE_EFFECT_REPORT"
                        | "CONSENSUS_RUNTIME_STALE_EFFECT_GENERATION"
                )
            }) =>
        {
            Err(error)
        }
        Err(_) => Ok(StartupPersistedPillarVoteFacts::Retry),
    }
}

/// Terminal outcome from one blocking native run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConsensusRunReason {
    Stopped,
    Completed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsensusRunExit {
    pub generation: u64,
    pub reason: ConsensusRunReason,
}

/// Restartable native PBFT daemon lifecycle and host-effect identity owner.
pub struct ConsensusApplicationRuntime {
    composition: ApplicationComposition,
    generation: AtomicU64,
    sequence: AtomicU64,
    operation_sequence: AtomicU64,
    running: AtomicBool,
    signing_identities: Vec<SigningIdentity>,
    polling_interval_ms: u64,
    dag_proposers: Vec<DagProposerSessionBeginInput>,
    dag_proposer_config: DagProposerConfig,
    bridge_contract_address: [u8; 20],
    max_levels_per_period: u64,
    vdf_executor: NativeVdfExecutor,
}

fn next_runtime_id(counter: &AtomicU64, exhausted: &'static str) -> Result<u64> {
    counter
        .try_update(Ordering::AcqRel, Ordering::Acquire, |id| id.checked_add(1))
        .map(|previous| previous + 1)
        .map_err(|_| anyhow::anyhow!(exhausted))
}

impl ConsensusApplicationRuntime {
    #[cfg(test)]
    pub(crate) fn exercise_bound_wait<P: ConsensusProcessPort>(
        &self,
        process: &P,
    ) -> Result<RuntimeWaitOutcome> {
        self.exercise_bound_wait_with_gap(process, || Ok(()))
    }

    #[cfg(test)]
    pub(crate) fn exercise_bound_wait_with_gap<P: ConsensusProcessPort>(
        &self,
        process: &P,
        gap: impl FnOnce() -> Result<()>,
    ) -> Result<RuntimeWaitOutcome> {
        let generation = self.begin_run()?;
        struct Reset<'a>(&'a ConsensusApplicationRuntime);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                if let Ok(_operation) = self.0.composition.mutation() {
                    self.0.running.store(false, Ordering::Release);
                }
            }
        }
        let _reset = Reset(self);
        let prepared_generation = self.composition.mutation()?.generation();
        gap()?;
        self.wait_for(generation, 1, process, prepared_generation)
    }

    pub(crate) fn in_composition(mut self, composition: ApplicationComposition) -> Self {
        self.composition = composition;
        self
    }

    pub(crate) fn is_bound_to_scope(
        &self,
        source: &std::sync::Arc<ApplicationScopeSource>,
    ) -> bool {
        self.composition.is_bound_to(source)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "The bound runtime checks the owner before using the five independent host ports."
    )]
    pub(crate) fn run_bound<P, S, T, E, O>(
        &self,
        services: ConsensusRuntimeServices<'_>,
        scope: &std::sync::Arc<ApplicationScopeSource>,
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
        O: ConsensusObserverPort,
    {
        ensure!(
            self.composition.is_bound_to(scope),
            "PRODUCTION_RUNTIME_SCOPE_MISMATCH"
        );
        self.run_inner(services, process, signer, transport, evm, observer)
    }

    /// Constructs a runtime without DAG proposers, used by focused PBFT tests.
    pub fn new(signing_identities: Vec<SigningIdentity>, polling_interval_ms: u64) -> Result<Self> {
        Self::new_with_proposers(
            signing_identities,
            polling_interval_ms,
            Vec::new(),
            DagProposerConfig {
                total_transaction_shards: 1,
                proposal_dag_gas_limit: u64::MAX,
                default_dag_gas_limit: u64::MAX,
                default_pbft_gas_limit: u64::MAX,
                cornus_activation_period: u64::MAX,
                cornus_dag_gas_limit: u64::MAX,
                cornus_pbft_gas_limit: u64::MAX,
            },
        )
    }

    /// Constructs the complete runtime including key-custody-free DAG schedulers.
    pub fn new_with_proposers(
        signing_identities: Vec<SigningIdentity>,
        polling_interval_ms: u64,
        dag_proposers: Vec<DagProposerSessionBeginInput>,
        dag_proposer_config: DagProposerConfig,
    ) -> Result<Self> {
        Self::new_with_proposers_and_execution(
            signing_identities,
            polling_interval_ms,
            dag_proposers,
            dag_proposer_config,
            [0; 20],
            0,
        )
    }

    /// Constructs the production runtime with exact FinalChain execution policy.
    pub fn new_with_proposers_and_execution(
        signing_identities: Vec<SigningIdentity>,
        polling_interval_ms: u64,
        dag_proposers: Vec<DagProposerSessionBeginInput>,
        dag_proposer_config: DagProposerConfig,
        bridge_contract_address: [u8; 20],
        max_levels_per_period: u64,
    ) -> Result<Self> {
        ensure!(
            polling_interval_ms > 0,
            "CONSENSUS_RUNTIME_ZERO_POLLING_INTERVAL"
        );
        for (position, identity) in signing_identities.iter().enumerate() {
            ensure!(
                identity.wallet_index == position as u64,
                "CONSENSUS_RUNTIME_SIGNING_INDEX_NOT_DENSE"
            );
        }
        ensure!(
            dag_proposers.len() <= signing_identities.len(),
            "CONSENSUS_RUNTIME_DAG_PROPOSER_IDENTITY_MISSING"
        );
        for (position, proposer) in dag_proposers.iter().enumerate() {
            let identity = &signing_identities[position];
            ensure!(
                proposer.proposer_address == identity.address
                    && proposer.wallet_vrf_public_key == identity.vrf_public_key,
                "CONSENSUS_RUNTIME_DAG_PROPOSER_IDENTITY_MISMATCH"
            );
        }
        Ok(Self {
            composition: ApplicationComposition::Historical,
            generation: AtomicU64::new(0),
            sequence: AtomicU64::new(0),
            operation_sequence: AtomicU64::new(0),
            running: AtomicBool::new(false),
            signing_identities,
            polling_interval_ms,
            dag_proposers,
            dag_proposer_config,
            bridge_contract_address,
            max_levels_per_period,
            vdf_executor: NativeVdfExecutor::new(),
        })
    }

    /// Issues an identity for an operation-shaped leaf executed outside the
    /// blocking daemon loop.
    ///
    /// Generation zero is reserved for these calls and is never issued by a
    /// daemon run. The independent monotonic sequence prevents a concurrent RPC
    /// or network admission report from being mistaken for another operation.
    pub(crate) fn next_operation_effect(&self) -> Result<ConsensusEffectId> {
        let _operation = self.composition.mutation()?;
        let sequence = next_runtime_id(
            &self.operation_sequence,
            "CONSENSUS_OPERATION_EFFECT_SEQUENCE_EXHAUSTED",
        )?;
        Ok(ConsensusEffectId {
            generation: 0,
            sequence,
        })
    }

    /// Rejects a stale or reordered operation-shaped host report.
    pub(crate) fn validate_operation_report(
        &self,
        expected: ConsensusEffectId,
        actual: ConsensusEffectId,
    ) -> Result<()> {
        let _operation = self.composition.mutation()?;
        ensure!(
            expected == actual && actual.generation == 0,
            "CONSENSUS_OPERATION_STALE_EFFECT_REPORT"
        );
        Ok(())
    }

    pub fn signing_identities(&self) -> &[SigningIdentity] {
        &self.signing_identities
    }

    pub(crate) fn dag_gas_limit(&self, proposal_period: u64) -> u64 {
        self.dag_proposer_config.gas_limits(proposal_period).0
    }

    pub(crate) fn pbft_gas_limit(&self, proposal_period: u64) -> u64 {
        self.dag_proposer_config.gas_limits(proposal_period).1
    }

    fn begin_run(&self) -> Result<u64> {
        let _operation = self.composition.mutation()?;
        ensure!(
            !self.running.swap(true, Ordering::AcqRel),
            "CONSENSUS_RUNTIME_ALREADY_RUNNING"
        );
        let generation =
            next_runtime_id(&self.generation, "CONSENSUS_RUNTIME_GENERATION_EXHAUSTED")
                .inspect_err(|_| self.running.store(false, Ordering::Release))?;
        self.sequence.store(0, Ordering::Release);
        Ok(generation)
    }

    fn next_effect(&self, generation: u64) -> Result<ConsensusEffectId> {
        let _operation = self.composition.mutation()?;
        self.next_effect_in_scope(generation)
    }

    fn next_effect_in_scope(&self, generation: u64) -> Result<ConsensusEffectId> {
        ensure!(
            self.running.load(Ordering::Acquire),
            "CONSENSUS_RUNTIME_NOT_RUNNING"
        );
        ensure!(
            self.generation.load(Ordering::Acquire) == generation,
            "CONSENSUS_RUNTIME_STALE_GENERATION"
        );
        let sequence = next_runtime_id(
            &self.sequence,
            "CONSENSUS_RUNTIME_EFFECT_SEQUENCE_EXHAUSTED",
        )?;
        Ok(ConsensusEffectId {
            generation,
            sequence,
        })
    }

    fn validate_report(
        &self,
        expected: ConsensusEffectId,
        actual: ConsensusEffectId,
    ) -> Result<()> {
        let _operation = self.composition.mutation()?;
        self.validate_report_in_scope(expected, actual)
    }

    fn validate_report_in_scope(
        &self,
        expected: ConsensusEffectId,
        actual: ConsensusEffectId,
    ) -> Result<()> {
        ensure!(expected == actual, "CONSENSUS_RUNTIME_STALE_EFFECT_REPORT");
        ensure!(
            actual.generation == self.generation.load(Ordering::Acquire),
            "CONSENSUS_RUNTIME_STALE_EFFECT_GENERATION"
        );
        Ok(())
    }

    /// Runs the native daemon on the calling thread until stop or failure.
    ///
    /// The loop consumes the existing native manager tick session. Timing,
    /// round advancement, lifecycle transitions, and vote-broadcast selection,
    /// acknowledgement, and counter publication are native. Remaining state
    /// action and finalization variants are listed explicitly and fail closed
    /// until their composed service operations are available.
    pub fn run<P, S, T, E, O>(
        &self,
        services: ConsensusRuntimeServices<'_>,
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
        O: ConsensusObserverPort,
    {
        self.composition.require_historical()?;
        self.run_inner(services, process, signer, transport, evm, observer)
    }
}

#[cfg(test)]
mod tests;
