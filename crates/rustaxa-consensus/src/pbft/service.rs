//! Native PBFT application-service composition and lifecycle ownership.
//!
//! [`PbftService`] restores and publishes the complete PBFT sibling graph from
//! one shared storage handle. Each sibling retains its own synchronization
//! domain; this root owns composition and bootstrap readiness only and never
//! adds a root-wide lock.

use crate::FinalChain;
use crate::dag::{DagBlockPeriodStorageLookup, dag_block_period_from_storage};
use crate::dag_transaction_service::DagTransactionService;
use crate::network_api::{
    ConsensusNetworkService, NETWORK_INGRESS_STATUS_ACCEPTED,
    NETWORK_INGRESS_STATUS_PBFT_SYNC_COMPLETE, NETWORK_INGRESS_STATUS_PBFT_SYNC_DUPLICATE_BLOCK,
    NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS,
};
use crate::pbft::chain::{
    PbftBlockValidation, PbftChainHead, PbftChainService, pbft_block_exists_in_storage,
};
use crate::pbft::finalization::{
    PbftDynamicLambdaFact, PbftDynamicLambdaPlan, PbftFinalizationIntentFact,
    PbftFinalizationPeriodLambdaLookup, PbftFinalizationPlan, PbftFinalizationRuntimeAction,
    PbftFinalizationStatus, PbftFinalizedPeriodApplyResult,
    load_pbft_finalization_last_period_lambda, plan_pbft_dynamic_lambda,
    plan_pbft_finalization_intent,
};
use crate::pbft::manager::{
    PbftCandidateDagPreparationStatus, PbftFinalizationExecutorBoundary,
    PbftFinalizationExecutorStartRequest, PbftFinalizationOwnedActionDrain,
    PbftManagerAdvancePeriodPlan, PbftManagerGuard, PbftManagerLifecycleTransitionRequest,
    PbftManagerProposalAction, PbftManagerProposalDagBlockFact, PbftManagerProposalDagOrderReport,
    PbftManagerProposalInitialFact, PbftManagerProposalSessionStep, PbftManagerRuntimeActionReport,
    PbftManagerRuntimeSessionStep, PbftManagerRuntimeSnapshot, PbftManagerRuntimeTickFact,
    PbftManagerService, PbftManagerSleepPlan, PbftManagerStartupReplayPeriod,
    PbftManagerStateActionEffectReport, PbftManagerStateActionFact,
    PbftManagerStateActionSessionStep, PbftManagerStorageStartupFact, PbftManagerTransitionStatus,
    PbftManagerTransitionStorageStatus, abort_pbft_manager_runtime_session,
    apply_executed_block_reset_storage, apply_next_voted_status_storage,
    apply_pbft_manager_cursor_field_storage, apply_pbft_manager_transition_storage,
    base_owned_finalization_live_report, create_pbft_manager_proposal_session,
    create_pbft_manager_runtime_session, create_pbft_manager_state_action_effect_session,
    load_pbft_manager_startup_replay_period, next_pbft_manager_proposal_session,
    next_pbft_manager_runtime_action, next_pbft_manager_state_action_effect_session,
    plan_pbft_manager_runtime_sleep_until_next_step, prepare_pbft_manager_runtime_from_storage,
    report_pbft_manager_proposal_dag_order, report_pbft_manager_runtime_action,
    report_pbft_manager_state_action_effect_session, save_cert_voted_block_in_round_storage,
    stale_pbft_manager_proposal_session_step,
};
/// Identity of one owned runtime cursor, including replacements with equal tick facts.
#[derive(Clone)]
pub(crate) struct OwnedRuntimeSession(std::sync::Arc<()>);

#[cfg(test)]
use crate::pbft::period_cleanup::{PbftPeriodStateCleanupResult, cleanup_period_state_with_commit};
use crate::pbft::period_cleanup::{
    PbftPeriodStateCleanupStatus, cleanup_period_state_with_commit_and_publish,
};
use crate::pbft::period_data_queue::{
    DecodedPbftSyncPacketPrecheck, EncodedPeriodDataQueuePushRequest, PeriodDataQueuePopPlan,
    PeriodDataQueuePushOutcome, PeriodDataQueuePushRequest, PeriodDataQueueSnapshot,
    PeriodDataQueueTransactionIdentity, decode_pbft_sync_packet_precheck,
};
use crate::pbft::proposed_blocks::{ProposedBlockEntry, ProposedBlocksService};
use crate::pbft::readiness::PbftServiceReadiness;
use crate::pbft::sync::{
    PbftSyncCertVoteBundleFact, PbftSyncCertVoteBundleStatus, PbftSyncCertVoteBundleValidation,
    PbftSyncCertVoteFact, PbftSyncQueueDrainReport, PbftSyncQueueDrainReportResult,
    PbftSyncQueueDrainStep, create_pbft_sync_queue_drain_session, next_pbft_sync_queue_drain_step,
    report_pbft_sync_queue_drain_step, validate_pbft_sync_cert_vote_bundle,
};
use crate::pbft::vote_progress::PbftVoteProgressContext;
use crate::pbft_thresholds::{
    PbftTwoTPlusOneThresholdFact, PbftTwoTPlusOneThresholdPlan, PbftTwoTPlusOneThresholdStatus,
};
use crate::pbft_vote_event::PbftVoteEventFactFlags;
use crate::pbft_vote_generation::{
    PbftFinalChainDposAddressVoteFact, PbftFinalChainDposTotalVoteCountFacts,
    PbftFinalChainDposTotalVoteCountRequest, PbftFinalChainDposWalletAggregateVoteCountFacts,
    PbftFinalChainDposWalletAggregateVoteCountRequest,
    PbftFinalChainDposWalletEligibilityBatchFacts, PbftFinalChainDposWalletEligibilityBatchRequest,
    PbftFinalChainDposWalletEligibilityFacts, PbftFinalChainDposWalletEligibilityRequest,
    PbftFinalChainFact, PbftGeneratedVote, PbftVoteGenerationInput, PbftVoteSigningRequest,
    PbftVoteVrfRequest, PbftVoteWeightFacts, generate_pbft_vote_with_weight,
    prepare_pbft_vote_signing,
};
use crate::pbft_vote_payload::{
    build_slashing_pbft_vote_payload, build_weighted_pbft_vote_payload,
};
use crate::pbft_vote_runtime::{
    PbftNextVotesBundleEgressPayloads, PbftNextVotesBundleEgressPlan,
    PbftOptimizedVoteBundleBuildRequest, PbftOptimizedVoteBundleBuildResult,
    PbftRewardVotePayloadSelection, PbftVerifiedVoteProgressPersistenceWrite,
    PbftVerifiedVotesService, PbftVoteAdmissionPersistenceStatus,
    PbftVoteAdmissionTransactionResult, PbftVoteRuntimeReplayOutcome, RewardVoteCursorSnapshot,
    RewardVotePayloadSnapshot, RewardVoteResetApplyRequest, VerifiedStepVotePayloadEntry,
    VerifiedVotesStateSnapshot, VerifiedVotesTwoTPlusOneVotePayloads,
    VerifiedVotesTwoTPlusOneVotedBlock,
};
use crate::pbft_vote_storage::{
    PbftVotePersistenceResult, PbftVoteStorageRecord, persist_local_vote_admission,
    persist_pbft_vote_progress,
};
use crate::pbft_vote_validation::{
    InspectedPbftVote, PbftCanonicalVoteInspectionStatus, PbftCanonicalVoteValidation,
    PbftProposerSortitionRequest, PbftProposerSortitionResult, PbftVoteAdmissionValidationRequest,
    PbftVoteValidationExternalFacts,
    generate_and_validate_proposer_sortition_with_prepared_request, inspect_canonical_pbft_vote,
    prepare_and_validate_pbft_proposer_sortition_request,
};
use crate::pillar_chain::{
    PillarBlockLinkagePlan, PillarCurrentAnchorDecisionRequest, PillarValidatorVoteCount,
    load_own_pillar_block_vote_storage,
};
use crate::pillar_chain_service::{
    PillarBlockCreationRequest, PillarBlockCreationWithVoteCountsPlan, PillarBlockLinkageRequest,
    PillarChainService, PillarChainStartupBootstrap, PillarCurrentAnchorDecisionResult,
};
use crate::pillar_vote_service::{
    PillarBlockFinalizationAcknowledgeRequest, PillarBlockFinalizationAcknowledgeResult,
    PillarBlockFinalizationPrepareResult, PillarBlockFinalizationRequest,
    PillarConsensusThresholdLookup, PillarVoteBundleWithFinalChainPlan, PillarVoteRelevancePlan,
    PillarVoteRlpPayload, PillarVoteRuntimeRelevanceContext, PillarVoteSingleAdmissionApplyInput,
    PillarVoteSingleAdmissionApplyPlan, PillarVoteSingleAdmissionContext,
    PillarVoteSingleAdmissionPreparePlan, PillarVoteSingleAdmissionValidationPlan,
    PillarVoteSingleAdmissionWithFinalChainPlan, PillarVotesPayloadLookup,
};
use crate::slashing::{
    DoubleVotingProofInput, DoubleVotingProofSubmissionPlan, SlashingProofService,
    SlashingSubmitterFact, SlashingSubmitterIdentity, SlashingTransactionEffect,
};
use crate::transaction_manager::TransactionManagerInsertTransactionStatus;
use crate::transaction_queue::TransactionQueueEntry;
use crate::transaction_service::{
    TransactionServiceFinalChainAdmissionFact, TransactionServiceValidatedAdmissionFact,
};
use crate::verified_votes::{DetermineNewRoundOutcome, TwoTPlusOneVotedBlockType};
use anyhow::{Context, Result, anyhow, bail, ensure};
use ethereum_types::{H160, H256, U256};
use rand::RngExt;
use rlp::{Rlp, RlpStream};
use rustaxa_pbft_voting::PbftVoteType;
use rustaxa_pbft_voting::validation::StrictVrfVerificationCache;
use rustaxa_storage::{Storage, StorageWriteBatch};
use rustaxa_types::LegacyTransactionEnvelope;
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::pbft::{PbftBlockLink, PbftBlockMetadata};
use std::sync::{Arc, Mutex, OnceLock};
use tiny_keccak::{Hasher, Keccak};

const SLASHING_PROOF_CACHE_MAX_SIZE: usize = 1000;
const SLASHING_PROOF_CACHE_DELETE_STEP: usize = 100;

mod block_validation;
mod candidate_dag;
mod chain;
mod configuration;
mod diagnostics;
mod dpos;
mod finalization_plan;
mod finalization_runtime;
mod lifecycle;
mod owner_publication;
mod period_advance;
mod pillar;
mod policy;
mod proposal_admission;
mod proposal_selection;
mod runtime_session;
mod slashing;
mod sync_admission;
mod sync_cert_bundle;
mod sync_cert_reports;
mod sync_ingress;
mod sync_queue;
mod sync_reward_votes;
mod synced_period;
pub use diagnostics::{
    ValidatorNextRoundStatus, ValidatorRoundStatus, ValidatorVoteOutcomes, VoteQuorumStatus,
};
pub(crate) use diagnostics::{VoteHandoffSource, VoteSelectionOutcome};
mod vote_admission;
use vote_admission::LocalVoteCounters;
pub use vote_admission::{ValidatorParticipationStatus, ValidatorVoteCounts};
mod vote_queries;
mod vote_signing;
mod vote_validation;

pub use block_validation::PbftBlockValidationCandidate;
#[cfg(test)]
use candidate_dag::pbft_candidate_dag_order_hash;
pub use configuration::{PbftProcessSyncedPolicy, PbftServiceConfig};
pub use finalization_plan::{PbftFinalizationDynamicLambdaDecision, PbftFinalizationIntent};
pub use lifecycle::{
    PbftLifecycleAction, PbftLifecycleActionOutcome, PbftLifecycleActionStatus,
    PbftManagerLifecycleTransitionOutcome, PbftManagerRuntimeStorageApplyOutcome,
    PbftRoundAdvanceActionOutcome,
};
#[cfg(test)]
use proposal_admission::decode_pbft_proposed_block_extra_data;
pub(crate) use proposal_admission::proposed_block_validation_candidate;
pub use proposal_admission::{
    PbftProposedBlockAdmissionRequest, PbftProposedBlockAdmissionResult,
    PbftProposedBlockAdmissionStatus,
};
pub use proposal_selection::{
    PbftLocalProposalCandidate, PbftLocalProposalSelectionRequest, PbftLocalProposalSelectionResult,
};
#[cfg(test)]
use slashing::resolve_slashing_submitter_facts_with;
pub use slashing::{PbftVoteAdmissionFacts, PbftVoteAdmissionWithSlashingResult};
use slashing::{final_chain_nonce_as_u256, resolve_slashing_submitter_facts};
use sync_cert_bundle::sync_cert_bundle_error_code;
pub use sync_cert_bundle::{PbftSyncCertBundleAction, PbftSyncCertBundleStep};
pub use sync_ingress::{PbftSyncIngressAction, PbftSyncIngressStep};
use synced_period::classify_sync_reward_failure;
pub use synced_period::{PbftProcessSyncedBlocksOutcome, PbftProcessSyncedLeaves};

/// Lock-coherent application status used by network and query gating.
///
/// The manager cursor, PBFT-chain head, sync queue, and derived syncing period are
/// sampled under one native serialization guard. The snapshot intentionally
/// excludes DPoS and other external facts so consumers cannot treat it as a
/// service locator or a complete consensus-state projection.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftApplicationStatusSnapshot {
    /// Current native PBFT period.
    pub period: u64,
    /// Current native PBFT round.
    pub round: u64,
    /// Current native PBFT step.
    pub step: u64,
    /// Number of finalized PBFT periods in the native chain.
    pub finalized_chain_size: u64,
    /// Maximum of the queued sync period and native PBFT-chain size.
    pub syncing_period: u64,
    /// Number of period-data entries retained by the native sync queue.
    pub sync_queue_size: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PbftSyncIngressSource {
    pub payload_id: u64,
    pub peer_id: [u8; 64],
    pub generation: u64,
}

struct PbftSyncIngressSession {
    packet: DecodedPbftSyncPacketPrecheck,
    source: PbftSyncIngressSource,
    next_vote: usize,
    slashing_submitters: Vec<SlashingSubmitterIdentity>,
    pending_slashing: Option<SlashingTransactionEffect>,
}

struct PbftSyncCertBundleSession {
    session_id: u64,
    block_period: u64,
    block_hash: H256,
    canonical_vote_rlps: Vec<Vec<u8>>,
    validations: Vec<PbftCanonicalVoteValidation>,
    prepared_weighted_vote_rlps: Vec<Option<Vec<u8>>>,
    threshold: Option<u64>,
    manager_period: u64,
    manager_round: u64,
    next_vote: usize,
    next_effect_id: u64,
    pending_slashing: Option<(u64, SlashingTransactionEffect)>,
    weighted_vote_rlps: Vec<Vec<u8>>,
    weighted_facts: Vec<PbftSyncCertVoteFact>,
    total_weight: u64,
}

#[derive(Clone)]
struct PbftSyncCertBundleReportAck {
    session_id: u64,
    effect_id: u64,
    proof_hash: H256,
    transaction_inserted: bool,
    step: Option<PbftSyncCertBundleStep>,
}

struct PbftSyncCertBundleRuntime {
    next_session_id: u64,
    active: Option<PbftSyncCertBundleSession>,
    last_report: Option<PbftSyncCertBundleReportAck>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub(crate) struct CertVotedBlockInRound {
    pub round: u64,
    pub block_rlp: Vec<u8>,
    pub link: PbftBlockLink,
}

pub(crate) struct OwnerFinalizationBatch {
    pub(crate) reward: rustaxa_storage::StoredFinalizedRewardVoteCursor,
    pub(crate) successor: Option<OwnerPbftSuccessor>,
    pub(crate) pillar_reference: Option<PillarBlockFinalizationPrepareResult>,
    pub(crate) pillar_anchor: Option<crate::pbft::application_finalization::OwnerPillarAnchor>,
    pub(crate) sortition: Option<crate::sortition::SortitionParamsManager>,
}

pub(crate) struct OwnerPbftSuccessor {
    prior: PbftChainHead,
    anchor: H256,
    next: PbftChainHead,
    head_payload: Vec<u8>,
    prior_manager: crate::pbft::manager::PbftManagerRuntimeSnapshot,
    manager: crate::pbft::manager::PbftManagerRuntime,
    reset: crate::pbft::manager::PbftManagerTransitionPlan,
    removed_proposals: Vec<crate::pbft::proposed_blocks::ProposedBlockPeriodHashes>,
}

/// Fully admitted queue entry passed directly to native finalization.
#[derive(Clone, Debug)]
pub(crate) struct PbftAcceptedSyncedPeriod {
    pub period_data_rlp: Vec<u8>,
    pub current_cert_vote_rlps: Vec<Vec<u8>>,
}

/// CXX-free native owner of the complete PBFT application-service graph.
///
/// Restoration validates storage-independent slashing configuration first,
/// constructs every storage-backed sibling from the same `Arc<Storage>`, and
/// returns only after all siblings have succeeded, preventing publication of a
/// partially initialized root. The chain is restored before manager startup
/// facts are derived. Bootstrap readiness starts pending and is published
/// monotonically through [`Self::complete_bootstrap`].
pub struct PbftService {
    strict_ingress: bool,
    strict_network_vrf_cache: Option<StrictVrfVerificationCache>,
    execution_guard: Option<Arc<crate::pbft::execution_guard::PbftExecutionGuard>>,
    manager: PbftManagerService,
    chain: PbftChainService,
    proposed_blocks: ProposedBlocksService,
    verified_votes: PbftVerifiedVotesService,
    local_vote_counters: OnceLock<LocalVoteCounters>,
    slashing: SlashingProofService,
    readiness: PbftServiceReadiness,
    pillar: PillarChainService,
    network: ConsensusNetworkService,
    sync_ingress: Mutex<Option<PbftSyncIngressSession>>,
    sync_cert_bundle: Mutex<PbftSyncCertBundleRuntime>,
    committee_size: u64,
    number_of_proposers: u64,
    dag_blocks_size: u64,
    ghost_path_move_back: u64,
    node_version: (u16, u16, u16, u16),
    node_version_suffix: Vec<u8>,
    slashing_enabled: bool,
    process_synced_policy: PbftProcessSyncedPolicy,
    cacti_block: u64,
    cacti_lambda_max_ms: u32,
    cacti_lambda_default_ms: u32,
    ficus_activation_period: u64,
    pillar_blocks_interval: u64,
    default_pbft_gas_limit: u64,
    cornus_activation_period: u64,
    cornus_pbft_gas_limit: u64,
}

impl PbftService {
    /// Locks the native manager serialization domain.
    pub(crate) fn manager_state(&self) -> PbftManagerGuard<'_> {
        self.manager.lock()
    }

    /// Returns the native PBFT-chain sibling.
    pub(crate) fn chain(&self) -> &PbftChainService {
        &self.chain
    }

    /// Returns the native proposed-block sibling.
    pub(crate) fn proposed_blocks(&self) -> &ProposedBlocksService {
        &self.proposed_blocks
    }

    /// Returns the native verified-vote sibling.
    pub(crate) fn verified_votes(&self) -> &PbftVerifiedVotesService {
        &self.verified_votes
    }

    /// Returns a clone of the PBFT-root-owned consensus network service.
    ///
    /// The clone shares the one native effect queue and the same restored
    /// pillar and verified-vote siblings as this root. It is safe to retain at
    /// the external transport boundary; sibling queries never execute while
    /// the network queue mutex is held. No independent network composition or
    /// configuration is created by this accessor.
    pub(crate) fn network_service(&self) -> ConsensusNetworkService {
        self.network.clone()
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use tests::config as test_config;
