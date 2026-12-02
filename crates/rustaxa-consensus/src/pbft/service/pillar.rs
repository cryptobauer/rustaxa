//! Owns pillar startup, voting, and finalization composition.

use super::*;

impl PbftService {
    /// Loads the local node's persisted pillar vote through manager-owned storage.
    ///
    /// Missing data follows the native storage contract; malformed rows and
    /// operational failures propagate without mutating manager state.
    pub fn own_pillar_block_vote(&self) -> Result<Vec<u8>> {
        let manager = self.manager_state();
        load_own_pillar_block_vote_storage(manager.storage.as_ref())
    }

    /// Persists and publishes canonical current-pillar data for one generation.
    ///
    /// `data_rlp` must decode canonically and `expected_anchor_generation` must
    /// match the live anchor. Persistence precedes publication; stale, malformed,
    /// overflow, readiness, and storage failures leave the snapshot unchanged.
    pub fn apply_pillar_current_block_data_for_generation(
        &self,
        data_rlp: Vec<u8>,
        expected_anchor_generation: u64,
    ) -> Result<()> {
        self.pillar()
            .apply_planned_current_block_data(data_rlp, expected_anchor_generation)
    }

    /// Persists one canonical own-pillar vote for startup recovery.
    ///
    /// Live readiness and a non-empty payload are required. Storage failures are
    /// returned without changing pillar vote aggregation state.
    pub fn apply_own_pillar_vote(&self, vote_rlp: Vec<u8>) -> Result<()> {
        self.pillar().apply_own_vote(vote_rlp)
    }

    /// Loads the durable inputs needed to reconstruct the pillar manager shell.
    ///
    /// This task accepts pending readiness. Missing rows become empty byte
    /// vectors; malformed state, period overflow, and storage failures propagate.
    pub fn load_pillar_startup_bootstrap(&self) -> Result<PillarChainStartupBootstrap> {
        self.pillar().load_startup_bootstrap()
    }

    /// Plans one current-anchor decision from the live native snapshot.
    ///
    /// `request` is already validated native input. The result carries the plan,
    /// sampled anchor, and generation; readiness or lock failures are returned.
    pub fn plan_pillar_current_anchor_decision(
        &self,
        request: PillarCurrentAnchorDecisionRequest,
    ) -> Result<PillarCurrentAnchorDecisionResult> {
        self.pillar().plan_current_anchor_decision(request)
    }

    /// Plans one pillar block using the authoritative FinalChain validator snapshot.
    ///
    /// The method samples the pillar generation, releases its lock for the
    /// FinalChain query at `request.pillar_block_period`, then re-locks and
    /// rejects generation drift. It returns the native creation plan plus ordered
    /// current counts and deltas; query, readiness, arithmetic, and stale errors
    /// propagate without publishing pillar state.
    pub fn plan_pillar_block_creation_with_final_chain(
        &self,
        final_chain: &FinalChain,
        request: PillarBlockCreationRequest,
    ) -> Result<PillarBlockCreationWithVoteCountsPlan> {
        let generation = self.pillar().sample_anchor_generation()?;
        let current_vote_counts = final_chain
            .dpos_validators_eligible_vote_counts(request.pillar_block_period.into())?
            .into_iter()
            .map(|value| PillarValidatorVoteCount {
                address: value.address.into(),
                vote_count: value.vote_count,
            })
            .collect();
        self.pillar()
            .plan_block_creation_for_generation(request, current_vote_counts, generation)
    }

    /// Plans pillar creation from exact validator facts supplied by the
    /// retained external-EVM owner.
    pub fn plan_pillar_block_creation_with_vote_counts(
        &self,
        request: PillarBlockCreationRequest,
        current_vote_counts: Vec<PillarValidatorVoteCount>,
    ) -> Result<PillarBlockCreationWithVoteCountsPlan> {
        self.pillar()
            .plan_block_creation(request, current_vote_counts)
    }

    /// Validates candidate pillar linkage against native finalized state.
    ///
    /// Missing state and deterministic mismatches are represented in the plan's
    /// status. Readiness, lock, and arithmetic failures are returned as errors.
    pub fn plan_pillar_block_linkage(
        &self,
        request: PillarBlockLinkageRequest,
    ) -> Result<PillarBlockLinkagePlan> {
        self.pillar().plan_block_linkage(request)
    }

    pub(crate) fn finalized_pillar_observation(
        &self,
        period: u64,
    ) -> Result<Option<crate::pbft::application_finalization::PbftApplicationPillarObservation>>
    {
        let storage = Arc::clone(&self.manager.lock().storage);
        crate::consensus_query_api::finalized_pillar_data(&storage, period)?
            .map(|data| {
                Ok(
                    crate::pbft::application_finalization::PbftApplicationPillarObservation {
                        block_hash: data.pillar_block.hash().into(),
                        block_data_rlp: data.encode_rlp()?,
                    },
                )
            })
            .transpose()
    }

    /// Returns canonical latest-finalized pillar bytes for public materialization.
    ///
    /// Missing finalized state returns an empty vector. Live readiness and lock
    /// failures are errors; returned bytes are cloned from the validated snapshot.
    pub fn latest_finalized_pillar_block_rlp(&self) -> Result<Vec<u8>> {
        self.pillar().latest_finalized_block_rlp()
    }

    /// Returns the authoritative current pillar block for compatibility
    /// materialization; missing state is an empty payload.
    pub fn current_pillar_block_rlp(&self) -> Result<Vec<u8>> {
        self.pillar().current_block_rlp()
    }

    /// Validates one canonical pillar vote against live FinalChain eligibility.
    ///
    /// Preparation and cleanup remain generation-bound, and no pillar lock is
    /// held during the FinalChain query. Deterministic rejection is returned as a
    /// typed plan; decoding, lock, or FinalChain infrastructure failures are errors.
    pub fn validate_single_pillar_vote_with_final_chain(
        &self,
        final_chain: &FinalChain,
        vote_rlp: Vec<u8>,
        context: PillarVoteSingleAdmissionContext,
    ) -> Result<PillarVoteSingleAdmissionValidationPlan> {
        self.pillar()
            .pbft_service_pillar_validate_single_vote_with_final_chain(
                final_chain,
                vote_rlp,
                context,
            )
    }

    /// Applies one incoming pillar vote through FinalChain-weighted preparation.
    ///
    /// Checked ingress uses `context`; trusted local/restart ingress is selected
    /// explicitly. The method releases the pillar lock for weight/threshold reads
    /// and consumes only the matching preparation on relock. Rejections remain
    /// typed results, while decoding, lock, and infrastructure failures are errors.
    pub fn apply_single_pillar_vote_with_final_chain(
        &self,
        final_chain: &FinalChain,
        vote_rlp: Vec<u8>,
        context: PillarVoteSingleAdmissionContext,
        trusted_local_or_restore: bool,
    ) -> Result<PillarVoteSingleAdmissionWithFinalChainPlan> {
        self.pillar()
            .pbft_service_pillar_apply_single_vote_with_final_chain(
                final_chain,
                vote_rlp,
                context,
                trusted_local_or_restore,
            )
    }

    /// Prepares one pillar vote for exact validator facts supplied by the
    /// retained external-EVM owner.
    ///
    /// The returned vote hash and anchor generation identify a retained native
    /// preparation. No FinalChain snapshot is read by this operation.
    pub fn prepare_single_pillar_vote_external_facts(
        &self,
        vote_rlp: Vec<u8>,
        context: PillarVoteSingleAdmissionContext,
        trusted_local_or_restore: bool,
    ) -> Result<PillarVoteSingleAdmissionPreparePlan> {
        if trusted_local_or_restore {
            self.pillar()
                .pbft_service_pillar_prepare_trusted_single_vote_admission(vote_rlp)
        } else {
            self.pillar()
                .pbft_service_pillar_prepare_single_vote_admission(vote_rlp, context)
        }
    }

    /// Completes the compatibility validation phase using an exact external
    /// validator weight without admitting the vote.
    pub fn validate_prepared_single_pillar_vote_external_facts(
        &self,
        prepared: PillarVoteSingleAdmissionPreparePlan,
        validator_vote_count: u64,
    ) -> Result<PillarVoteSingleAdmissionValidationPlan> {
        self.pillar()
            .pbft_service_pillar_validate_prepared_single_vote_external_facts(
                prepared,
                validator_vote_count,
            )
    }

    /// Applies externally supplied validator facts to the exact retained
    /// pillar-vote preparation.
    pub fn apply_prepared_single_pillar_vote_external_facts(
        &self,
        input: PillarVoteSingleAdmissionApplyInput,
    ) -> Result<PillarVoteSingleAdmissionApplyPlan> {
        self.pillar()
            .pbft_service_pillar_apply_prepared_single_vote_admission(input)
    }

    /// Resolves a pillar strict-majority threshold from FinalChain totals.
    ///
    /// `period` selects the DPoS snapshot. Future or unavailable snapshots are
    /// represented by `available == false`; pillar readiness/lock failure is an error.
    pub fn pillar_consensus_threshold_with_final_chain(
        &self,
        final_chain: &FinalChain,
        period: u64,
    ) -> Result<PillarConsensusThresholdLookup> {
        self.pillar()
            .pbft_service_pillar_consensus_threshold_with_final_chain(final_chain, period)
    }

    /// Evaluates one canonical pillar vote's relevance against live anchor state.
    ///
    /// The typed result preserves deterministic status and relevance. Readiness,
    /// lock, or malformed-input failures follow the native pillar task contract.
    pub fn plan_pillar_vote_relevance(
        &self,
        vote_rlp: Vec<u8>,
        context: PillarVoteRuntimeRelevanceContext,
    ) -> Result<PillarVoteRelevancePlan> {
        self.pillar()
            .pbft_service_pillar_plan_vote_relevance(vote_rlp, context)
    }

    /// Applies one synced pillar-vote bundle using FinalChain voting weights.
    ///
    /// Canonical inspection is generation-bound, the pillar lock is released for
    /// ordered total/validator queries, and apply revalidates the generation.
    /// Deterministic missing/zero-weight outcomes are typed; infrastructure errors
    /// never mutate aggregation state.
    pub fn apply_pillar_vote_bundle_with_final_chain(
        &self,
        final_chain: &FinalChain,
        vote_rlps: Vec<PillarVoteRlpPayload>,
        required_votes_period: u64,
    ) -> Result<PillarVoteBundleWithFinalChainPlan> {
        self.pillar()
            .pbft_service_pillar_apply_rlp_bundle_with_final_chain(
                final_chain,
                vote_rlps,
                required_votes_period,
            )
    }

    /// Returns verified pillar-vote payloads from live or persisted native state.
    ///
    /// `period`, `block_hash`, and `above_threshold` select the exact ordered
    /// payload set. Missing data is represented by the lookup; readiness, decode,
    /// storage, or lock failures are returned.
    pub fn pillar_verified_vote_payloads(
        &self,
        period: u64,
        block_hash: &[u8; 32],
        above_threshold: bool,
    ) -> Result<PillarVotesPayloadLookup> {
        self.pillar()
            .pbft_service_pillar_get_verified_vote_payloads(period, block_hash, above_threshold)
    }

    /// Prepares one pillar block for PBFT finalization under a one-shot token.
    ///
    /// The result contains deterministic request/emit effects, selected votes,
    /// canonical bytes, anchor generation, and token. No persistence occurs;
    /// readiness, decode, storage-fallback, and lock failures are returned.
    pub fn prepare_pillar_block_finalization(
        &self,
        request: PillarBlockFinalizationRequest,
    ) -> Result<PillarBlockFinalizationPrepareResult> {
        self.pillar()
            .pbft_service_pillar_prepare_finalized_block_for_pbft(request)
    }

    /// Acknowledges one prepared pillar finalization after external persistence.
    ///
    /// The request must match both anchor generation and one-shot preparation
    /// token. Success publishes finalized state and cleanup. Stale generations,
    /// missing/reused tokens, and lock failures are errors; persistence failures
    /// preserve the preparation so the same token can be retried.
    pub fn acknowledge_pillar_block_finalization(
        &self,
        request: PillarBlockFinalizationAcknowledgeRequest,
    ) -> Result<PillarBlockFinalizationAcknowledgeResult> {
        self.pillar()
            .pbft_service_pillar_ack_finalize_block_for_pbft(request)
    }
}
