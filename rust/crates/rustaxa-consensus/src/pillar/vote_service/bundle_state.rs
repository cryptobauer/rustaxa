//! Validates and atomically admits weighted pillar vote members in order.

use super::*;

/// Inspects one batch of canonical pillar-vote bytes for Rust-only planner tests.
///
/// Inputs:
/// - `votes`: ordered canonical vote RLP payloads from the sync bundle.
///
/// Outputs:
/// - Returns the recovered vote identity for every valid payload.
/// - Returns a stable bundle status and first bad vote hash for empty,
///   malformed, or invalid-signature input.
///
/// Invariants and edge behavior:
/// - The returned `inspections` order matches the input order.
/// - This function does not read FinalChain state and does not mutate the
///   pillar-vote index.
pub(super) fn inspect_pillar_vote_bundle_rlps(
    votes: Vec<PillarVoteRlpPayload>,
) -> Result<PillarVoteBundleInspectionPlan> {
    if votes.is_empty() {
        return Ok(PillarVoteBundleInspectionPlan {
            status: PILLAR_VOTE_BUNDLE_STATUS_EMPTY,
            inspections: Vec::new(),
            first_bad_vote_hash: [0; 32],
        });
    }

    let mut inspections = Vec::with_capacity(votes.len());
    for vote in votes {
        let inspection = match inspect_pillar_vote_from_rlp(&vote.vote_rlp) {
            Ok(inspection) => inspection,
            Err(_) => {
                return Ok(PillarVoteBundleInspectionPlan {
                    status: PILLAR_VOTE_BUNDLE_STATUS_PREVALIDATION_FAILED,
                    inspections: Vec::new(),
                    first_bad_vote_hash: [0; 32],
                });
            }
        };
        let output = PillarVoteInspection::from(inspection);
        if !output.signature_valid {
            return Ok(PillarVoteBundleInspectionPlan {
                status: PILLAR_VOTE_BUNDLE_STATUS_PREVALIDATION_FAILED,
                inspections: Vec::new(),
                first_bad_vote_hash: output.vote_hash,
            });
        }
        inspections.push(output);
    }

    Ok(PillarVoteBundleInspectionPlan {
        status: PILLAR_VOTE_BUNDLE_STATUS_VALID,
        inspections,
        first_bad_vote_hash: [0; 32],
    })
}

fn plan_weighted_rlp_bundle(
    votes: Vec<PillarVoteWeightedRlpPayload>,
    expected_period: u64,
    expected_block_hash: &[u8; 32],
    threshold: u64,
) -> Result<WeightedRlpBundlePlanWork> {
    if votes.is_empty() {
        return Ok(WeightedRlpBundlePlanWork {
            plan: WeightedRlpBundlePlan {
                status: PILLAR_VOTE_BUNDLE_STATUS_EMPTY,
                accepted_vote_hashes: Vec::new(),
                block_weight: 0,
                selected_weight: 0,
                first_bad_vote_hash: [0; 32],
            },
            votes_by_hash: HashMap::new(),
        });
    }

    let mut facts = Vec::with_capacity(votes.len());
    let mut votes_by_hash = HashMap::with_capacity(votes.len());

    for vote in votes {
        let decoded_vote = match PillarVote::decode_rlp(&vote.vote_rlp) {
            Ok(vote) => vote,
            Err(_) => {
                return Ok(WeightedRlpBundlePlanWork {
                    plan: WeightedRlpBundlePlan {
                        status: PILLAR_VOTE_BUNDLE_STATUS_PREVALIDATION_FAILED,
                        accepted_vote_hashes: Vec::new(),
                        block_weight: 0,
                        selected_weight: 0,
                        first_bad_vote_hash: [0; 32],
                    },
                    votes_by_hash: HashMap::new(),
                });
            }
        };
        let inspection = match inspect_pillar_vote_from_rlp(&vote.vote_rlp) {
            Ok(inspection) => inspection,
            Err(_) => {
                return Ok(WeightedRlpBundlePlanWork {
                    plan: WeightedRlpBundlePlan {
                        status: PILLAR_VOTE_BUNDLE_STATUS_PREVALIDATION_FAILED,
                        accepted_vote_hashes: Vec::new(),
                        block_weight: 0,
                        selected_weight: 0,
                        first_bad_vote_hash: [0; 32],
                    },
                    votes_by_hash: HashMap::new(),
                });
            }
        };
        let vote_hash = inspection.vote_hash;
        if !inspection.signature_valid {
            return Ok(WeightedRlpBundlePlanWork {
                plan: WeightedRlpBundlePlan {
                    status: PILLAR_VOTE_BUNDLE_STATUS_PREVALIDATION_FAILED,
                    accepted_vote_hashes: Vec::new(),
                    block_weight: 0,
                    selected_weight: 0,
                    first_bad_vote_hash: vote_hash.into(),
                },
                votes_by_hash: HashMap::new(),
            });
        }
        if vote.weight == 0 {
            return Ok(WeightedRlpBundlePlanWork {
                plan: WeightedRlpBundlePlan {
                    status: PILLAR_VOTE_BUNDLE_STATUS_ZERO_WEIGHT,
                    accepted_vote_hashes: Vec::new(),
                    block_weight: 0,
                    selected_weight: 0,
                    first_bad_vote_hash: vote_hash.into(),
                },
                votes_by_hash: HashMap::new(),
            });
        }

        votes_by_hash.insert(
            vote_hash,
            VerifiedPillarVote::from_parts(decoded_vote, vote_hash, inspection.voter, vote.weight)?,
        );
        facts.push(ConsensusPillarVoteFact {
            vote_hash,
            period: inspection.period,
            block_hash: inspection.block_hash,
            voter: inspection.voter,
            weight: vote.weight,
            prevalidated: true,
        });
    }

    let planner =
        PillarVoteBundlePlanner::new(expected_period, H256::from(*expected_block_hash), threshold);
    let plan = planner.plan(&facts);
    let accepted_vote_hashes = plan
        .accepted_votes
        .iter()
        .map(|vote| vote.vote_hash)
        .collect();

    Ok(WeightedRlpBundlePlanWork {
        plan: WeightedRlpBundlePlan {
            status: plan.status.as_u8(),
            accepted_vote_hashes,
            block_weight: plan.block_weight,
            selected_weight: plan.selected_weight,
            first_bad_vote_hash: plan.first_bad_vote_hash.into(),
        },
        votes_by_hash,
    })
}

fn prepare_weighted_rlp_bundle(
    current_anchor: Option<crate::pillar::chain::PillarCurrentAnchor>,
    anchor_generation: u64,
    vote_rlps: Vec<PillarVoteRlpPayload>,
    required_votes_period: u64,
) -> Result<PillarVoteWeightedBundlePreparePlan> {
    let mut plan = PillarVoteWeightedBundlePreparePlan {
        status: PILLAR_VOTE_BUNDLE_STATUS_VALID,
        can_query_dpos: false,
        inspections: Vec::new(),
        first_bad_vote_hash: [0; 32],
        expected_block_hash: [0; 32],
        anchor_generation,
        has_current_anchor: false,
        current_period: 0,
        current_hash: [0; 32],
    };
    if vote_rlps.is_empty() {
        plan.status = PILLAR_VOTE_BUNDLE_STATUS_EMPTY;
        return Ok(plan);
    }
    let Some(anchor) = current_anchor else {
        plan.status = 2;
        return Ok(plan);
    };
    plan.has_current_anchor = true;
    plan.current_period = anchor.period;
    plan.current_hash = anchor.hash.into();
    plan.expected_block_hash = anchor.hash.into();
    if anchor.period.checked_add(1) != Some(required_votes_period) {
        plan.status = 3;
        return Ok(plan);
    }
    let inspection = inspect_pillar_vote_bundle_rlps(vote_rlps)?;
    plan.status = inspection.status;
    plan.first_bad_vote_hash = inspection.first_bad_vote_hash;
    plan.inspections = inspection.inspections;
    plan.can_query_dpos = plan.status == PILLAR_VOTE_BUNDLE_STATUS_VALID;
    Ok(plan)
}

fn bundle_apply_rejection(status: u8) -> PillarVoteBundleApplyPlan {
    PillarVoteBundleApplyPlan {
        status,
        block_weight: 0,
        selected_weight: 0,
        first_bad_vote_hash: [0; 32],
        insert_failed: false,
        insert_failed_vote_hash: [0; 32],
        applied_votes: 0,
    }
}

pub(super) fn apply_weighted_rlp_bundle(
    pillar_votes: &mut PillarVotes,
    votes: Vec<PillarVoteWeightedRlpPayload>,
    expected_period: u64,
    expected_block_hash: &[u8; 32],
    threshold: u64,
) -> Result<PillarVoteBundleApplyPlan> {
    let work = plan_weighted_rlp_bundle(votes, expected_period, expected_block_hash, threshold)?;
    if work.plan.status != PILLAR_VOTE_BUNDLE_STATUS_VALID {
        return Ok(PillarVoteBundleApplyPlan {
            status: work.plan.status,
            block_weight: work.plan.block_weight,
            selected_weight: work.plan.selected_weight,
            first_bad_vote_hash: work.plan.first_bad_vote_hash,
            insert_failed: false,
            insert_failed_vote_hash: [0; 32],
            applied_votes: 0,
        });
    }

    pillar_votes.initialize_period_data(expected_period, threshold);
    let mut applied_votes = 0u64;
    for accepted_vote_hash in &work.plan.accepted_vote_hashes {
        let vote_hash = *accepted_vote_hash;
        let Some(vote) = work.votes_by_hash.get(&vote_hash).cloned() else {
            return Ok(PillarVoteBundleApplyPlan {
                status: work.plan.status,
                block_weight: work.plan.block_weight,
                selected_weight: work.plan.selected_weight,
                first_bad_vote_hash: work.plan.first_bad_vote_hash,
                insert_failed: true,
                insert_failed_vote_hash: accepted_vote_hash.0,
                applied_votes,
            });
        };

        match pillar_votes.add_verified_vote(vote) {
            Ok(outcome) if outcome.accepted || outcome.duplicate => {
                applied_votes = applied_votes.saturating_add(1);
            }
            Ok(_) | Err(_) => {
                return Ok(PillarVoteBundleApplyPlan {
                    status: work.plan.status,
                    block_weight: work.plan.block_weight,
                    selected_weight: work.plan.selected_weight,
                    first_bad_vote_hash: work.plan.first_bad_vote_hash,
                    insert_failed: true,
                    insert_failed_vote_hash: accepted_vote_hash.0,
                    applied_votes,
                });
            }
        }
    }

    Ok(PillarVoteBundleApplyPlan {
        status: work.plan.status,
        block_weight: work.plan.block_weight,
        selected_weight: work.plan.selected_weight,
        first_bad_vote_hash: work.plan.first_bad_vote_hash,
        insert_failed: false,
        insert_failed_vote_hash: [0; 32],
        applied_votes,
    })
}

pub(super) fn signed_rlp_to_verified_vote(
    vote_rlp: Vec<u8>,
    weight: u64,
) -> Result<Option<(VerifiedPillarVote, u64)>> {
    let vote = PillarVote::decode_rlp(&vote_rlp)?;
    let inspection = inspect_pillar_vote_from_rlp(&vote_rlp)?;
    if !inspection.signature_valid {
        return Ok(None);
    }
    ensure!(
        vote.period == inspection.period,
        "pillar vote decoded period does not match recovered inspection"
    );
    ensure!(
        vote.block_hash == inspection.block_hash,
        "pillar vote decoded block hash does not match recovered inspection"
    );
    ensure!(
        vote.hash(true) == inspection.vote_hash,
        "pillar vote decoded hash does not match recovered inspection"
    );

    let period = inspection.period;
    Ok(Some((
        VerifiedPillarVote::from_parts(vote, inspection.vote_hash, inspection.voter, weight)?,
        period,
    )))
}

impl PillarChainState {
    /// Prepares one synced vote bundle before the service borrows FinalChain.
    ///
    /// Rust inspects all canonical vote bytes and binds the returned expected
    /// hash to the current anchor generation. The composed service supplies
    /// DPoS weights after this method reports `can_query_dpos`; this low-level
    /// planner is not a CXX contract.
    pub(super) fn pbft_service_pillar_prepare_weighted_rlp_bundle(
        &self,
        vote_rlps: Vec<PillarVoteRlpPayload>,
        required_votes_period: u64,
    ) -> Result<PillarVoteWeightedBundlePreparePlan> {
        let snapshot = self
            .current_anchor
            .read()
            .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
        prepare_weighted_rlp_bundle(
            snapshot.anchor,
            snapshot.generation,
            vote_rlps,
            required_votes_period,
        )
    }

    /// Applies one generation-bound weighted RLP bundle to the vote index.
    ///
    /// The current anchor generation, required period, and expected hash are
    /// revalidated before any period initialization or vote insertion.
    pub(super) fn pbft_service_pillar_apply_weighted_rlp_bundle(
        &mut self,
        input: PillarVoteWeightedBundleApplyInput,
    ) -> Result<PillarVoteBundleApplyPlan> {
        let state = self;
        let snapshot = state
            .current_anchor
            .read()
            .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
        let Some(anchor) = snapshot.anchor else {
            return Ok(bundle_apply_rejection(
                PILLAR_VOTE_BUNDLE_STATUS_STALE_ANCHOR,
            ));
        };
        if snapshot.generation != input.anchor_generation
            || anchor.period.checked_add(1) != Some(input.required_votes_period)
        {
            return Ok(bundle_apply_rejection(
                PILLAR_VOTE_BUNDLE_STATUS_STALE_ANCHOR,
            ));
        }
        let expected_block_hash: [u8; 32] = anchor.hash.into();
        // Keep the read guard through every mutation for the same generation
        // binding guaranteed by single-vote admission.
        apply_weighted_rlp_bundle(
            &mut state.votes,
            input.votes,
            input.required_votes_period,
            &expected_block_hash,
            input.threshold,
        )
    }
}
