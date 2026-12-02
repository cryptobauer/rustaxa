//! Validates generation and binds one-time pillar vote preparation to the native state.

use super::*;

fn unknown_relevance_plan() -> PillarVoteRelevancePlan {
    PillarVoteRelevancePlan {
        status: 255,
        is_relevant: false,
    }
}

fn runtime_plan_vote_relevance(
    pillar_votes: &PillarVotes,
    current_anchor: Option<crate::pillar::chain::PillarCurrentAnchor>,
    vote_rlp: Vec<u8>,
    context: PillarVoteRuntimeRelevanceContext,
) -> Result<PillarVoteRelevancePlan> {
    let Ok(vote) = PillarVote::decode_rlp(&vote_rlp) else {
        return Ok(unknown_relevance_plan());
    };
    let vote_hash = vote.hash(true);
    let lookup = pillar_votes.get_verified_votes(vote.period, vote.block_hash, false);
    let vote_already_known = lookup
        .votes
        .iter()
        .any(|known| known.vote_hash == vote_hash);

    Ok(PillarVoteRelevancePlan::from(
        crate::pillar::votes::plan_pillar_vote_relevance(ConsensusPillarVoteRelevanceFact {
            vote_period: vote.period,
            vote_block_hash: vote.block_hash,
            current_pillar_block_period: current_anchor.map(|anchor| anchor.period),
            current_pillar_block_hash: current_anchor.map(|anchor| anchor.hash),
            first_pillar_block_period: context.first_pillar_block_period,
            pillar_blocks_interval: context.pillar_blocks_interval,
            vote_already_known,
        })?,
    ))
}

fn single_admission_plan(status: u8) -> PillarVoteSingleAdmissionPreparePlan {
    PillarVoteSingleAdmissionPreparePlan {
        status,
        can_query_dpos: false,
        needs_threshold: false,
        period: 0,
        block_hash: [0; 32],
        vote_hash: [0; 32],
        voter: [0; 20],
        anchor_generation: 0,
        has_current_anchor: false,
        current_period: 0,
        current_hash: [0; 32],
    }
}

fn preparation_plan(preparation: &SingleVotePreparation) -> PillarVoteSingleAdmissionPreparePlan {
    let inspection = inspect_pillar_vote_from_rlp(&preparation.vote_rlp)
        .expect("retained single-vote preparation was inspected before insertion");
    let (has_current_anchor, current_period, current_hash) = preparation
        .current_anchor
        .map(|anchor| (true, anchor.period, anchor.hash.into()))
        .unwrap_or((false, 0, [0; 32]));
    PillarVoteSingleAdmissionPreparePlan {
        status: PILLAR_VOTE_STATUS_VALID,
        can_query_dpos: true,
        needs_threshold: preparation.needs_threshold,
        period: preparation.period,
        block_hash: preparation.block_hash.into(),
        vote_hash: inspection.vote_hash.into(),
        voter: preparation.voter.into(),
        anchor_generation: preparation.anchor_generation,
        has_current_anchor,
        current_period,
        current_hash,
    }
}

pub(super) fn prepare_single_vote_admission(
    pillar_votes: &PillarVotes,
    current_anchor: Option<crate::pillar::chain::PillarCurrentAnchor>,
    anchor_generation: u64,
    vote_rlp: Vec<u8>,
    checked_context: Option<&PillarVoteSingleAdmissionContext>,
) -> Result<PillarVoteSingleAdmissionPreparePlan> {
    let decoded_vote = match PillarVote::decode_rlp(&vote_rlp) {
        Ok(vote) => vote,
        Err(_) => return Ok(single_admission_plan(PILLAR_VOTE_STATUS_INSPECTION_FAILURE)),
    };
    let inspection = match inspect_pillar_vote_from_rlp(&vote_rlp) {
        Ok(inspection) => inspection,
        Err(_) => return Ok(single_admission_plan(PILLAR_VOTE_STATUS_INSPECTION_FAILURE)),
    };
    let mut plan = single_admission_plan(PILLAR_VOTE_STATUS_VALID);
    plan.period = inspection.period;
    plan.block_hash = inspection.block_hash.into();
    plan.vote_hash = inspection.vote_hash.into();
    plan.voter = inspection.voter.into();
    plan.anchor_generation = anchor_generation;
    if let Some(anchor) = current_anchor {
        plan.has_current_anchor = true;
        plan.current_period = anchor.period;
        plan.current_hash = anchor.hash.into();
    }

    ensure!(
        decoded_vote.period == inspection.period,
        "pillar vote decoded period does not match recovered inspection"
    );
    ensure!(
        decoded_vote.block_hash == inspection.block_hash,
        "pillar vote decoded block hash does not match recovered inspection"
    );
    ensure!(
        decoded_vote.hash(true) == inspection.vote_hash,
        "pillar vote decoded hash does not match recovered inspection"
    );

    if !inspection.signature_valid {
        plan.status = PILLAR_VOTE_STATUS_SIGNATURE_INVALID;
        return Ok(plan);
    }

    if let Some(context) = checked_context {
        let duplicate_probe = VerifiedPillarVote::from_parts(
            decoded_vote.clone(),
            inspection.vote_hash,
            inspection.voter,
            1,
        )?;
        let relevance =
            crate::pillar::votes::plan_pillar_vote_relevance(ConsensusPillarVoteRelevanceFact {
                vote_period: inspection.period,
                vote_block_hash: inspection.block_hash,
                current_pillar_block_period: current_anchor.map(|anchor| anchor.period),
                current_pillar_block_hash: current_anchor.map(|anchor| anchor.hash),
                first_pillar_block_period: context.first_pillar_block_period,
                pillar_blocks_interval: context.pillar_blocks_interval,
                vote_already_known: pillar_votes.vote_exists(&duplicate_probe),
            })?;
        if !relevance.is_relevant {
            plan.status = relevance.status_code();
            return Ok(plan);
        }
    }

    if checked_context.is_some()
        && !pillar_votes.is_unique_vote_identity(ConsensusPillarVoteIdentity {
            period: inspection.period,
            vote_hash: inspection.vote_hash,
            voter: inspection.voter,
        })
    {
        plan.status = PILLAR_VOTE_STATUS_NOT_UNIQUE;
        return Ok(plan);
    }

    plan.needs_threshold = !pillar_votes.period_data_initialized(inspection.period);
    plan.can_query_dpos = true;
    Ok(plan)
}

pub(super) fn single_admission_apply_plan(status: u8) -> PillarVoteSingleAdmissionApplyPlan {
    PillarVoteSingleAdmissionApplyPlan {
        status,
        accepted: false,
        duplicate: false,
        conflict_found: false,
        conflicting_vote_hash: [0; 32],
        block_weight: 0,
    }
}

pub(super) fn apply_prepared_single_vote_admission(
    pillar_votes: &mut PillarVotes,
    vote_rlp: Vec<u8>,
    input: PillarVoteSingleAdmissionApplyInput,
) -> Result<PillarVoteSingleAdmissionApplyPlan> {
    if input.validator_vote_count == 0 {
        return Ok(single_admission_apply_plan(PILLAR_VOTE_STATUS_NOT_ELIGIBLE));
    }

    let (vote, period) = match signed_rlp_to_verified_vote(vote_rlp, input.validator_vote_count) {
        Ok(Some(vote)) => vote,
        Ok(None) => {
            return Ok(single_admission_apply_plan(
                PILLAR_VOTE_STATUS_SIGNATURE_INVALID,
            ));
        }
        Err(_) => {
            return Ok(single_admission_apply_plan(
                PILLAR_VOTE_STATUS_INSPECTION_FAILURE,
            ));
        }
    };

    if !pillar_votes.period_data_initialized(period) {
        if !input.has_total_eligible_vote_count {
            return Ok(single_admission_apply_plan(PILLAR_VOTE_STATUS_UNKNOWN));
        }
        pillar_votes.initialize_period_data(
            period,
            crate::pillar::chain::plan_pillar_consensus_threshold(input.total_eligible_vote_count),
        );
    }

    let outcome = pillar_votes.add_verified_vote(vote)?;
    Ok(PillarVoteSingleAdmissionApplyPlan {
        status: PILLAR_VOTE_STATUS_VALID,
        accepted: outcome.accepted,
        duplicate: outcome.duplicate,
        conflict_found: outcome.conflicting_vote_hash.is_some(),
        conflicting_vote_hash: outcome.conflicting_vote_hash.unwrap_or_default().into(),
        block_weight: outcome.block_weight,
    })
}

impl PillarChainState {
    /// Prepares one pillar vote for admission through the runtime-owned
    /// pillar-vote index.
    pub(super) fn pbft_service_pillar_prepare_single_vote_admission(
        &self,
        vote_rlp: Vec<u8>,
        context: PillarVoteSingleAdmissionContext,
    ) -> Result<PillarVoteSingleAdmissionPreparePlan> {
        let retained_vote_rlp = vote_rlp.clone();
        let snapshot = self
            .current_anchor
            .read()
            .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
        let plan = prepare_single_vote_admission(
            &self.votes,
            snapshot.anchor,
            snapshot.generation,
            vote_rlp,
            Some(&context),
        )?;
        if plan.can_query_dpos {
            self.retain_single_vote_preparation(
                H256::from(plan.vote_hash),
                SingleVotePreparation {
                    vote_rlp: retained_vote_rlp,
                    anchor_generation: snapshot.generation,
                    period: plan.period,
                    block_hash: H256::from(plan.block_hash),
                    voter: ethereum_types::H160::from(plan.voter),
                    needs_threshold: plan.needs_threshold,
                    current_anchor: snapshot.anchor,
                    first_pillar_block_period: context.first_pillar_block_period,
                    pillar_blocks_interval: context.pillar_blocks_interval,
                    trusted_local_or_restore: false,
                },
            )?;
        }
        Ok(plan)
    }

    /// Prepares a locally generated or restart-restored vote for trusted apply.
    ///
    /// This route still validates canonical bytes and signature, and binds the
    /// one-time preparation to the current anchor generation. It intentionally
    /// skips network relevance and identity uniqueness because those votes were
    /// created locally or already accepted before persistence. External network
    /// admission must use `pbft_service_pillar_prepare_single_vote_admission`.
    pub(super) fn pbft_service_pillar_prepare_trusted_single_vote_admission(
        &self,
        vote_rlp: Vec<u8>,
    ) -> Result<PillarVoteSingleAdmissionPreparePlan> {
        let retained_vote_rlp = vote_rlp.clone();
        let snapshot = self
            .current_anchor
            .read()
            .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
        if let Ok(inspection) = inspect_pillar_vote_from_rlp(&vote_rlp) {
            let registry = self
                .single_vote_preparations
                .lock()
                .map_err(|_| anyhow!("single pillar vote preparation lock poisoned"))?;
            if let Some(existing) = registry.entries.get(&inspection.vote_hash) {
                return Ok(preparation_plan(existing));
            }
        }
        let plan = prepare_single_vote_admission(
            &self.votes,
            snapshot.anchor,
            snapshot.generation,
            vote_rlp,
            None,
        )?;
        if plan.can_query_dpos {
            self.retain_single_vote_preparation(
                H256::from(plan.vote_hash),
                SingleVotePreparation {
                    vote_rlp: retained_vote_rlp,
                    anchor_generation: snapshot.generation,
                    period: plan.period,
                    block_hash: H256::from(plan.block_hash),
                    voter: ethereum_types::H160::from(plan.voter),
                    needs_threshold: plan.needs_threshold,
                    current_anchor: snapshot.anchor,
                    first_pillar_block_period: 0,
                    pillar_blocks_interval: 0,
                    trusted_local_or_restore: true,
                },
            )?;
        }
        Ok(plan)
    }

    /// Evaluates one canonical pillar vote against runtime-owned vote state.
    ///
    /// Inputs:
    /// - `vote_rlp` is the canonical C++ vote payload.
    /// - `context` carries immutable pillar scheduling configuration; current
    ///   anchor facts come from the runtime snapshot.
    ///
    /// Outputs:
    /// - Returns the same stable relevance status DTO used by the network facade.
    /// - Duplicate detection is derived from the runtime-owned Rust vote index.
    ///
    /// Invariants and edge behavior:
    /// - This method does not call FinalChain, request network data, emit events,
    ///   or materialize C++ `PillarVote` objects.
    /// - Malformed vote bytes map to the existing unknown relevance status.
    pub(super) fn pbft_service_pillar_plan_vote_relevance(
        &self,
        vote_rlp: Vec<u8>,
        context: PillarVoteRuntimeRelevanceContext,
    ) -> Result<PillarVoteRelevancePlan> {
        let snapshot = self
            .current_anchor
            .read()
            .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
        runtime_plan_vote_relevance(&self.votes, snapshot.anchor, vote_rlp, context)
    }

    /// Applies one prepared pillar vote to the runtime-owned pillar-vote index.
    ///
    /// The canonical vote hash consumes exactly one retained preparation. A
    /// checked external preparation reruns relevance and identity validation
    /// under the same anchor read lock used for mutation. Trusted local/restart
    /// preparations skip only those two already-established checks.
    pub(super) fn pbft_service_pillar_apply_prepared_single_vote_admission(
        &mut self,
        input: PillarVoteSingleAdmissionApplyInput,
    ) -> Result<PillarVoteSingleAdmissionApplyPlan> {
        let state = self;
        let snapshot = state
            .current_anchor
            .read()
            .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
        let vote_hash = H256::from(input.vote_hash);
        let preparation = state
            .single_vote_preparations
            .lock()
            .map_err(|_| anyhow!("single pillar vote preparation lock poisoned"))?
            .entries
            .remove(&vote_hash);
        let Some(preparation) = preparation else {
            return Ok(single_admission_apply_plan(
                PILLAR_VOTE_STATUS_MISSING_PREPARATION,
            ));
        };
        if snapshot.generation != preparation.anchor_generation {
            return Ok(single_admission_apply_plan(PILLAR_VOTE_STATUS_STALE_ANCHOR));
        }
        if !preparation.trusted_local_or_restore {
            let context = PillarVoteSingleAdmissionContext {
                first_pillar_block_period: preparation.first_pillar_block_period,
                pillar_blocks_interval: preparation.pillar_blocks_interval,
            };
            let revalidated = prepare_single_vote_admission(
                &state.votes,
                snapshot.anchor,
                snapshot.generation,
                preparation.vote_rlp.clone(),
                Some(&context),
            )?;
            if !revalidated.can_query_dpos || H256::from(revalidated.vote_hash) != vote_hash {
                return Ok(single_admission_apply_plan(revalidated.status));
            }
        }
        // Keep the read guard through mutation so a current-block writer cannot
        // publish a new generation between validation and insertion.
        apply_prepared_single_vote_admission(&mut state.votes, preparation.vote_rlp, input)
    }

    /// Retains one canonical preparation under the generation-bound 4096-entry cap.
    ///
    /// This low-level native seam exists for race and eviction characterization;
    /// production callers use the task-oriented prepare methods.
    pub fn retain_single_vote_preparation(
        &self,
        vote_hash: H256,
        preparation: SingleVotePreparation,
    ) -> Result<()> {
        let mut registry = self
            .single_vote_preparations
            .lock()
            .map_err(|_| anyhow!("single pillar vote preparation lock poisoned"))?;
        registry
            .entries
            .retain(|_, retained| retained.anchor_generation == preparation.anchor_generation);
        if !registry.entries.contains_key(&vote_hash)
            && registry.entries.len() >= MAX_SINGLE_VOTE_PREPARATIONS
        {
            registry.entries.pop_first();
        }
        registry.entries.insert(vote_hash, preparation);
        Ok(())
    }

    /// Removes only the preparation identified by both vote hash and anchor generation.
    pub(super) fn discard_single_vote_preparation(
        &self,
        vote_hash: H256,
        anchor_generation: u64,
    ) -> Result<()> {
        let mut registry = self
            .single_vote_preparations
            .lock()
            .map_err(|_| anyhow!("single pillar vote preparation lock poisoned"))?;
        if registry
            .entries
            .get(&vote_hash)
            .is_some_and(|entry| entry.anchor_generation == anchor_generation)
        {
            registry.entries.remove(&vote_hash);
        }
        Ok(())
    }
}
