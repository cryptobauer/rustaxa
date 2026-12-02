//! Host ports for the process, key custody, transport, observation, and execution boundaries.

use super::*;

/// Interruptible process/timer mechanics used by the blocking runner.
pub trait ConsensusProcessPort {
    /// Monotonic clock used only for scheduling and elapsed-time decisions.
    fn now_millis(&self) -> u64;
    /// Unix wall-clock seconds used for canonical PBFT block timestamps.
    fn unix_time_seconds(&self) -> u64;
    fn wait(&self, request: &ConsensusWaitRequest) -> Result<ConsensusWaitReport>;
    fn stop_requested(&self, generation: u64) -> bool;

    /// Signals that the runner restored its startup state and can start ticking.
    fn startup_complete(&self) {}
}

/// Exact key-custody operations. Implementations retain all private keys.
pub trait ConsensusSigningPort {
    fn sign_digest(&self, request: &ConsensusSignRequest) -> Result<ConsensusSignReport>;
    fn prove_vrf(&self, request: &ConsensusVrfRequest) -> Result<ConsensusVrfReport>;
}

/// Named physical transport leaves over canonical payload bytes.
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

/// Public event/WebSocket publication leaf.
pub trait ConsensusObserverPort {
    fn observe(&self, request: &ConsensusObservationRequest) -> Result<ConsensusObservationReport>;
}

/// Concrete external-EVM leaves; sequencing and publication remain native.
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

/// A reached hard error in execution of the scheduled certified candidate.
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

/// Concrete execution leaves. Production publication remains owner-bound.
pub trait ConsensusExecutionPort {
    /// Checks a signed proposal within the owner generation that produced it.
    fn check_proposal_transactions(
        &self,
        _block_rlp: &[u8],
        _owner_generation: u64,
    ) -> Result<Option<ProposalExecutionCheck>> {
        bail!("PRODUCTION_PROPOSAL_EXECUTION_UNAVAILABLE")
    }

    fn publish_scheduled_certificate(&self, _selection: ScheduledCertificate<'_>) -> Result<bool> {
        bail!("PRODUCTION_EXECUTION_PLAN_UNAVAILABLE: certified preparation before writes")
    }

    fn publish_synced_certificate(&self, _selection: &ScheduledSyncedCertificate) -> Result<bool> {
        bail!("PRODUCTION_EXECUTION_PLAN_UNAVAILABLE: synced certificate")
    }

    /// No transaction report can authorize certificate-dependent rewards or
    /// primary storage. A real full transition and owner reservation are needed.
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

    /// Executes the exact candidate privately before non-null vote authority.
    /// An owner without the qualified Rust probe cannot approve a candidate.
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

    /// Applies the rewards boundary with an opaque application-owned native plan.
    /// Legacy implementations retain the existing request-only operation. A
    /// staged native adapter borrows the plan to finish its unpublished session;
    /// the application retains all runtime and storage publication authority.
    fn distribute_final_chain_rewards_with_native_plan(
        &self,
        request: &crate::FinalChainEvmRewardsRequest,
        _plan: &crate::final_chain_execution::FinalChainPreparedExternalEvmRewardsStatsPlan,
    ) -> Result<crate::FinalChainEvmRewardsReport> {
        self.distribute_final_chain_rewards(request)
    }

    /// Supplies the optional Rust invocation context after rewards preparation.
    /// The exact request/projection binding is validated before durable intent.
    /// Staged-native implementations must fail if context is unavailable; legacy
    /// leaves preserve their existing projection path by returning `None`.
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

    /// Loads the exact finalized state needed for restart pillar construction.
    fn load_pillar_anchor_state(
        &self,
        request: &PillarAnchorStateRequest,
    ) -> Result<PillarAnchorStateReport>;

    /// Estimates a batch issued by the production packing cursor. None means stale work.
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
