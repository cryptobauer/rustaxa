//! Host ports for the process, key custody, transport, observation, and execution boundaries.

use super::*;

/// Interruptible process/timer mechanics used by the blocking runner.
pub trait ConsensusProcessPort {
    /// Monotonic clock used only for scheduling and elapsed-time decisions.
    fn now_millis(&self) -> u64;
    /// Unix wall-clock seconds used for canonical PBFT block timestamps.
    fn unix_time_seconds(&self) -> u64;
    fn wait(&self, request: &ConsensusWaitRequest) -> Result<ConsensusWaitReport>;
    /// Returns a notification for one worker. It must only wake the process
    /// wait and must never acquire an application or executor lock.
    fn proof_waker(&self) -> Option<Box<dyn FnOnce() + Send>> {
        None
    }

    /// Hosts with a proof waker may report Elapsed as soon as this job is
    /// ready. Other hosts keep the timed frontier check.
    fn wait_for_proof(
        &self,
        request: &ConsensusWaitRequest,
        _ready: &AtomicBool,
    ) -> Result<ConsensusWaitReport> {
        self.wait(request)
    }

    fn stop_requested(&self, generation: u64) -> bool;

    /// Signals that the runner restored its startup state and can start ticking.
    fn startup_complete(&self) {}
}

/// Exact key-custody operations. Implementations retain all private keys.
pub trait ConsensusSigningPort {
    fn sign_digest(&self, request: &ConsensusSignRequest) -> Result<ConsensusSignReport>;
    fn prove_vrf(&self, request: &ConsensusVrfRequest) -> Result<ConsensusVrfReport>;
}

/// Peer transport operations on canonical payloads.
pub trait ConsensusTransportPort {
    fn gossip_vote(&self, request: &GossipVoteRequest) -> Result<ConsensusTransportReport>;
    fn gossip_vote_bundle(
        &self,
        request: &GossipVoteBundleRequest,
    ) -> Result<ConsensusTransportReport>;
    fn gossip_pillar_vote(
        &self,
        request: &GossipPillarVoteRequest,
    ) -> Result<ConsensusTransportReport>;
    /// Sends the native finalization request to an eligible peer.
    fn request_pillar_votes(
        &self,
        _request: &RequestPillarVotes,
    ) -> Result<ConsensusTransportReport> {
        bail!("CONSENSUS_PILLAR_VOTES_TRANSPORT_UNAVAILABLE")
    }
    fn transport_status(&self) -> ConsensusTransportStatus;
    fn report_malicious_peer(
        &self,
        request: &ReportMaliciousPeerRequest,
    ) -> Result<ConsensusTransportReport>;

    /// Gossips one already-published native DAG block.
    fn gossip_dag_block(
        &self,
        _request: &GossipDagBlockRequest,
    ) -> Result<ConsensusTransportReport> {
        bail!("CONSENSUS_DAG_GOSSIP_PORT_UNAVAILABLE")
    }
}

/// Deliver consensus events to the host.
pub trait ConsensusObserverPort {
    fn observe(&self, request: &ConsensusObservationRequest) -> Result<ConsensusObservationReport>;
}

/// Local PBFT block and cert votes selected for publication in one owner generation.
pub struct ScheduledCertificate<'a> {
    pub period: u64,
    pub round: u64,
    pub block_rlp: &'a [u8],
    pub votes: &'a [crate::pbft_vote_payload::PbftVotePayloadRecord],
    pub owner_generation: u64,
}

/// A certified queue head admitted by the Rust runtime in the selected owner generation.
#[derive(Clone)]
pub struct ScheduledSyncedCertificate {
    pub(crate) queue: crate::period_data_queue::PeriodDataQueuePopPlan,
    pub(crate) round: u64,
    pub(crate) step: u64,
    pub(crate) votes: Vec<crate::pbft_vote_payload::PbftVotePayloadRecord>,
    pub(crate) owner_generation: u64,
}

/// Execution rejected the selected local candidate before publication.
#[derive(Debug)]
pub struct ScheduledCertificateRejected(pub String);

impl std::fmt::Display for ScheduledCertificateRejected {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(output, "rejected scheduled PBFT candidate: {}", self.0)
    }
}

impl std::error::Error for ScheduledCertificateRejected {}

/// Deterministic rejection of a queued candidate before publication starts.
#[derive(Debug)]
pub struct SyncedCertificateRejected(pub String);

impl std::fmt::Display for SyncedCertificateRejected {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(output, "rejected PBFT sync candidate: {}", self.0)
    }
}

impl std::error::Error for SyncedCertificateRejected {}

/// Execute candidates and publish certified periods for the runtime.
///
/// Implementations must distinguish an unavailable execution check from
/// a successful one. Candidate validation alone cannot publish state.
pub trait ConsensusExecutionPort {
    /// Checks a signed proposal within the owner generation that produced it.
    fn check_proposal_transactions(
        &self,
        _block_rlp: &[u8],
        _owner_generation: u64,
    ) -> Result<Option<ProposalExecutionCheck>> {
        bail!("PRODUCTION_PROPOSAL_EXECUTION_UNAVAILABLE")
    }

    /// Return true after publication. A stale or unavailable selection returns
    /// false. A deterministic execution rejection uses [`ScheduledCertificateRejected`].
    fn publish_scheduled_certificate(&self, _selection: ScheduledCertificate<'_>) -> Result<bool> {
        bail!("PRODUCTION_EXECUTION_PLAN_UNAVAILABLE: certified preparation before writes")
    }

    /// Publish the selected sync queue head. Return false for stale or unavailable
    /// work. The runner checks the queue head again before it acts on a rejection.
    fn publish_synced_certificate(&self, _selection: &ScheduledSyncedCertificate) -> Result<bool> {
        bail!("PRODUCTION_EXECUTION_PLAN_UNAVAILABLE: synced certificate")
    }

    /// Validate the complete certified transition, including rewards.
    fn validate_certified_pbft_transition(
        &self,
        _admission: &crate::pbft_execution_guard::PbftExecutionAdmission,
        _canonical_period_data: &[u8],
    ) -> Result<crate::pbft_execution_guard::CertifiedPbftTransitionValidation> {
        Ok(
            crate::pbft_execution_guard::CertifiedPbftTransitionValidation::Unavailable(
                crate::pbft_execution_validation::PbftExecutionUnavailable::ExecutorUnavailable,
            ),
        )
    }

    /// Check the candidate before a non-null vote. The default reports unavailable.
    fn validate_pbft_execution(
        &self,
        request: &crate::pbft_execution_validation::PbftExecutionRequest,
    ) -> Result<crate::pbft_execution_validation::PbftExecutionValidation> {
        use crate::pbft_execution_validation::{PbftExecutionUnavailable, PbftExecutionValidation};
        Ok(PbftExecutionValidation::Unavailable {
            request_digest: request.digest(),
            reason: PbftExecutionUnavailable::ExecutorUnavailable,
        })
    }

    fn load_final_chain_committed_state(
        &self,
        _request: &crate::FinalChainExternalEvmPreflightRequest,
    ) -> Result<crate::FinalChainExternalEvmPreflightReport> {
        bail!("CONSENSUS_FINAL_CHAIN_PREFLIGHT_PORT_UNAVAILABLE")
    }

    fn load_system_transaction_facts(
        &self,
        _request: &crate::FinalChainSystemTransactionFactsRequest,
    ) -> Result<crate::FinalChainSystemTransactionPlanFact> {
        bail!("CONSENSUS_SYSTEM_TRANSACTION_FACTS_PORT_UNAVAILABLE")
    }

    fn execute_final_chain_transactions(
        &self,
        _request: &crate::FinalChainEvmExecutionRequest,
    ) -> Result<crate::FinalChainEvmExecutionReport> {
        bail!("CONSENSUS_FINAL_CHAIN_EXECUTION_PORT_UNAVAILABLE")
    }

    fn distribute_final_chain_rewards(
        &self,
        _request: &crate::FinalChainEvmRewardsRequest,
    ) -> Result<crate::FinalChainEvmRewardsReport> {
        bail!("CONSENSUS_FINAL_CHAIN_REWARDS_PORT_UNAVAILABLE")
    }

    /// The default forwards the request without using the staged rewards plan.
    fn distribute_final_chain_rewards_with_native_plan(
        &self,
        request: &crate::FinalChainEvmRewardsRequest,
        _plan: &crate::final_chain_execution::FinalChainPreparedExternalEvmRewardsStatsPlan,
    ) -> Result<crate::FinalChainEvmRewardsReport> {
        self.distribute_final_chain_rewards(request)
    }

    /// Return projection inputs for staged execution when available.
    fn final_chain_native_projection_context(
        &self,
        _request_id: [u8; 32],
        _projection_hash: [u8; 32],
    ) -> Result<Option<crate::native_projection_context::FinalChainNativeProjectionContext>> {
        Ok(None)
    }

    /// Returns trusted lifecycle evidence independently from context claims.
    fn final_chain_native_lifecycle_authority(
        &self,
        _request_id: [u8; 32],
        _projection_hash: [u8; 32],
    ) -> Result<Option<crate::native_projection_context::FinalChainLifecycleAuthority>> {
        Ok(None)
    }

    fn final_chain_native_delayed_view(
        &self,
        _request_id: [u8; 32],
        _projection_hash: [u8; 32],
    ) -> Result<Option<std::rc::Rc<crate::native_session::frozen_eligibility::FrozenEligibility>>>
    {
        Ok(None)
    }

    fn commit_final_chain_state(
        &self,
        _request: &crate::FinalChainExternalEvmStateCommitIntent,
    ) -> Result<crate::FinalChainExternalEvmStateCommitResult> {
        bail!("CONSENSUS_FINAL_CHAIN_STATE_COMMIT_PORT_UNAVAILABLE")
    }

    fn discard_final_chain_state(
        &self,
        _request: &crate::FinalChainExternalEvmDiscardRequest,
    ) -> Result<crate::FinalChainExternalEvmDiscardReport> {
        bail!("CONSENSUS_FINAL_CHAIN_STATE_DISCARD_PORT_UNAVAILABLE")
    }

    /// Read the bridge root and epoch at the requested finalized period.
    fn load_pillar_anchor_state(
        &self,
        request: &PillarAnchorStateRequest,
    ) -> Result<PillarAnchorStateReport>;

    /// Estimate gas for packing or verification. Stale packing work returns `None`.
    fn estimate_owned_dag_transaction_gas(
        &self,
        _request: OwnedDagGasRequest<'_>,
    ) -> Result<Option<OwnedDagGasReport>> {
        bail!("PRODUCTION_DAG_GAS_PORT_UNAVAILABLE")
    }

    /// Estimates exact canonical transaction payloads for one proposer cursor.
    fn estimate_dag_transaction_gas(
        &self,
        _request: &DagGasEstimateRequest,
    ) -> Result<DagGasEstimateReport> {
        bail!("CONSENSUS_DAG_GAS_PORT_UNAVAILABLE")
    }
}

impl<T: ConsensusExecutionPort> crate::FinalChainExecutionLeaf for T {
    fn load_committed_state_descriptor(
        &self,
        request: &crate::FinalChainExternalEvmPreflightRequest,
    ) -> Result<crate::FinalChainExternalEvmPreflightReport> {
        self.load_final_chain_committed_state(request)
    }

    fn load_system_transaction_facts(
        &self,
        request: &crate::FinalChainSystemTransactionFactsRequest,
    ) -> Result<crate::FinalChainSystemTransactionPlanFact> {
        ConsensusExecutionPort::load_system_transaction_facts(self, request)
    }

    fn execute_transactions(
        &self,
        request: &crate::FinalChainEvmExecutionRequest,
    ) -> Result<crate::FinalChainEvmExecutionReport> {
        self.execute_final_chain_transactions(request)
    }

    fn distribute_rewards(
        &self,
        request: &crate::FinalChainEvmRewardsRequest,
    ) -> Result<crate::FinalChainEvmRewardsReport> {
        self.distribute_final_chain_rewards(request)
    }

    fn distribute_rewards_with_native_plan(
        &self,
        request: &crate::FinalChainEvmRewardsRequest,
        plan: &crate::final_chain_execution::FinalChainPreparedExternalEvmRewardsStatsPlan,
    ) -> Result<crate::FinalChainEvmRewardsReport> {
        self.distribute_final_chain_rewards_with_native_plan(request, plan)
    }

    fn native_projection_context(
        &self,
        request_id: [u8; 32],
        projection_hash: [u8; 32],
    ) -> Result<Option<crate::native_projection_context::FinalChainNativeProjectionContext>> {
        self.final_chain_native_projection_context(request_id, projection_hash)
    }

    fn native_lifecycle_authority(
        &self,
        request_id: [u8; 32],
        projection_hash: [u8; 32],
    ) -> Result<Option<crate::native_projection_context::FinalChainLifecycleAuthority>> {
        self.final_chain_native_lifecycle_authority(request_id, projection_hash)
    }

    fn native_delayed_view(
        &self,
        request_id: [u8; 32],
        projection_hash: [u8; 32],
    ) -> Result<Option<std::rc::Rc<crate::native_session::frozen_eligibility::FrozenEligibility>>>
    {
        self.final_chain_native_delayed_view(request_id, projection_hash)
    }

    fn commit_staged_state(
        &self,
        request: &crate::FinalChainExternalEvmStateCommitIntent,
    ) -> Result<crate::FinalChainExternalEvmStateCommitResult> {
        self.commit_final_chain_state(request)
    }

    fn discard_staged_state(
        &self,
        request: &crate::FinalChainExternalEvmDiscardRequest,
    ) -> Result<crate::FinalChainExternalEvmDiscardReport> {
        self.discard_final_chain_state(request)
    }
}
