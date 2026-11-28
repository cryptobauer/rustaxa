//! Voter uniqueness, vote aggregation, and atomic insertion rollback.

use super::*;

impl VerifiedVotes {
    /// Checks uniqueness against current stored unique-voter map for the same
    /// `(period, round, step, voter)`.
    pub fn check_unique_voter(&self, vote: &VerifiedVote) -> UniqueVoterCheckOutcome {
        let Some(round_votes) = self.get_round(vote.period, vote.round) else {
            return UniqueVoterCheckOutcome {
                is_unique: true,
                conflicting_vote_hash: None,
            };
        };

        let Some(step_votes) = round_votes.step_votes.get(&vote.step) else {
            return UniqueVoterCheckOutcome {
                is_unique: true,
                conflicting_vote_hash: None,
            };
        };

        let Some(voter_votes) = step_votes.unique_voters.get(&vote.voter) else {
            return UniqueVoterCheckOutcome {
                is_unique: true,
                conflicting_vote_hash: None,
            };
        };

        if voter_votes.primary.vote_hash == vote.vote_hash
            || voter_votes
                .secondary
                .map(|second| second.vote_hash == vote.vote_hash)
                .unwrap_or(false)
        {
            return UniqueVoterCheckOutcome {
                is_unique: true,
                conflicting_vote_hash: None,
            };
        }

        if Self::can_insert_secondary_next_vote(voter_votes, vote) {
            return UniqueVoterCheckOutcome {
                is_unique: true,
                conflicting_vote_hash: None,
            };
        }

        UniqueVoterCheckOutcome {
            is_unique: false,
            conflicting_vote_hash: Some(
                voter_votes
                    .secondary
                    .map(|v| v.vote_hash)
                    .unwrap_or(voter_votes.primary.vote_hash),
            ),
        }
    }

    /// Inserts vote into unique-voter tracking and returns acceptance outcome.
    pub fn insert_unique_voter(&mut self, vote: &VerifiedVote) -> UniqueVoterInsertOutcome {
        let step_votes = self.ensure_step_mut(vote.period, vote.round, vote.step);
        let vote_ref = UniqueVoteRef {
            vote_hash: vote.vote_hash,
            block_hash: vote.block_hash,
        };

        let Some(voter_votes) = step_votes.unique_voters.get_mut(&vote.voter) else {
            step_votes.unique_voters.insert(
                vote.voter,
                UniqueVoterVotes {
                    primary: vote_ref,
                    secondary: None,
                },
            );
            return UniqueVoterInsertOutcome {
                accepted: true,
                conflicting_vote_hash: None,
                used_secondary_slot: false,
                duplicate_vote_hash: false,
            };
        };

        if voter_votes.primary.vote_hash == vote.vote_hash
            || voter_votes
                .secondary
                .map(|second| second.vote_hash == vote.vote_hash)
                .unwrap_or(false)
        {
            return UniqueVoterInsertOutcome {
                accepted: true,
                conflicting_vote_hash: None,
                used_secondary_slot: false,
                duplicate_vote_hash: true,
            };
        }

        if Self::can_insert_secondary_next_vote(voter_votes, vote) {
            voter_votes.secondary = Some(vote_ref);
            return UniqueVoterInsertOutcome {
                accepted: true,
                conflicting_vote_hash: None,
                used_secondary_slot: true,
                duplicate_vote_hash: false,
            };
        }

        UniqueVoterInsertOutcome {
            accepted: false,
            conflicting_vote_hash: Some(
                voter_votes
                    .secondary
                    .map(|v| v.vote_hash)
                    .unwrap_or(voter_votes.primary.vote_hash),
            ),
            used_secondary_slot: false,
            duplicate_vote_hash: false,
        }
    }

    /// Inserts vote into voted-value aggregation keyed by `(period, round, step,
    /// block_hash, vote_hash)`.
    pub fn insert_voted_value(&mut self, vote: VerifiedVote) -> Result<VotedValueInsertOutcome> {
        let step_votes = self.ensure_step_mut(vote.period, vote.round, vote.step);
        let votes_with_weight = step_votes.votes.entry(vote.block_hash).or_default();

        if votes_with_weight.votes.contains_key(&vote.vote_hash) {
            return Ok(VotedValueInsertOutcome {
                inserted: false,
                total_weight: votes_with_weight.weight,
                votes_count: votes_with_weight.votes.len(),
            });
        }

        votes_with_weight.weight = votes_with_weight
            .weight
            .checked_add(vote.weight)
            .ok_or_else(|| {
                anyhow!(
                    "vote weight overflow for period {}, round {}, step {}, block {:#x}",
                    vote.period,
                    vote.round,
                    vote.step,
                    vote.block_hash
                )
            })?;
        votes_with_weight.votes.insert(vote.vote_hash, vote);

        Ok(VotedValueInsertOutcome {
            inserted: true,
            total_weight: votes_with_weight.weight,
            votes_count: votes_with_weight.votes.len(),
        })
    }

    /// Atomically inserts one verified vote into unique-voter tracking and
    /// voted-value aggregation.
    ///
    /// The odd-step `Next` dual-vote special case is preserved exactly as in
    /// `insert_unique_voter`. When uniqueness fails, this returns
    /// `conflicting_vote_hash` for slashing decisions and leaves voted-value
    /// aggregation unchanged.
    ///
    /// If voted-value insertion errors (for example, weight overflow), unique
    /// voter state is rolled back to its pre-call contents.
    pub fn insert_vote_atomic(&mut self, vote: VerifiedVote) -> Result<AtomicVoteInsertOutcome> {
        let rollback = self.snapshot_unique_voter_rollback_state(
            vote.period,
            vote.round,
            vote.step,
            vote.voter,
        );
        let unique_outcome = self.insert_unique_voter(&vote);
        if !unique_outcome.accepted {
            return Ok(AtomicVoteInsertOutcome {
                inserted: false,
                total_weight: 0,
                votes_count: 0,
                conflicting_vote_hash: unique_outcome.conflicting_vote_hash,
                used_secondary_slot: false,
                duplicate_vote_hash: false,
            });
        }

        match self.insert_voted_value(vote) {
            Ok(voted_outcome) => Ok(AtomicVoteInsertOutcome {
                inserted: voted_outcome.inserted,
                total_weight: voted_outcome.total_weight,
                votes_count: voted_outcome.votes_count,
                conflicting_vote_hash: None,
                used_secondary_slot: unique_outcome.used_secondary_slot,
                duplicate_vote_hash: unique_outcome.duplicate_vote_hash,
            }),
            Err(err) => {
                self.restore_unique_voter_state(
                    rollback.0, rollback.1, rollback.2, rollback.3, rollback.4,
                );
                Err(err)
            }
        }
    }

    /// Adds one verified vote and, when requested, applies deterministic
    /// threshold effects for that vote.
    ///
    /// This is the smallest full primitive for deterministic VoteManager
    /// transitions: uniqueness and voted-value insertion happen atomically, and
    /// callers may request threshold processing in the same call.
    pub fn add_verified_vote(
        &mut self,
        vote: VerifiedVote,
        two_t_plus_one_threshold: Option<u64>,
    ) -> Result<AddVerifiedVoteOutcome> {
        let outcome = self.insert_vote_atomic(vote.clone())?;

        let threshold_decision = match (outcome.inserted, two_t_plus_one_threshold) {
            (true, Some(threshold)) => {
                Some(self.apply_threshold_decision(&vote, outcome.total_weight, threshold)?)
            }
            _ => None,
        };

        Ok(AddVerifiedVoteOutcome {
            inserted: outcome.inserted,
            total_weight: outcome.total_weight,
            votes_count: outcome.votes_count,
            conflicting_vote_hash: outcome.conflicting_vote_hash,
            used_secondary_slot: outcome.used_secondary_slot,
            duplicate_vote_hash: outcome.duplicate_vote_hash,
            threshold_decision,
        })
    }

    fn ensure_step_mut(&mut self, period: u64, round: u64, step: u64) -> &mut StepVotes {
        self.votes
            .entry(period)
            .or_default()
            .entry(round)
            .or_default()
            .step_votes
            .entry(step)
            .or_default()
    }

    fn can_insert_secondary_next_vote(existing: &UniqueVoterVotes, vote: &VerifiedVote) -> bool {
        if vote.vote_type != PbftVoteType::Next
            || vote.step.is_multiple_of(2)
            || existing.secondary.is_some()
        {
            return false;
        }

        let existing_is_null = existing.primary.block_hash == H256::zero();
        let incoming_is_null = vote.block_hash == H256::zero();
        existing_is_null != incoming_is_null
    }

    fn snapshot_unique_voter_rollback_state(
        &self,
        period: u64,
        round: u64,
        step: u64,
        voter: H160,
    ) -> (u64, u64, u64, H160, UniqueVoterRollbackState) {
        let had_period = self.votes.contains_key(&period);
        let had_round = self
            .votes
            .get(&period)
            .map(|rounds| rounds.contains_key(&round))
            .unwrap_or(false);
        let had_step = self
            .votes
            .get(&period)
            .and_then(|rounds| rounds.get(&round))
            .map(|round_votes| round_votes.step_votes.contains_key(&step))
            .unwrap_or(false);
        let previous_vote = self
            .votes
            .get(&period)
            .and_then(|rounds| rounds.get(&round))
            .and_then(|round_votes| round_votes.step_votes.get(&step))
            .and_then(|step_votes| step_votes.unique_voters.get(&voter))
            .cloned();

        (
            period,
            round,
            step,
            voter,
            UniqueVoterRollbackState {
                had_period,
                had_round,
                had_step,
                previous_vote,
            },
        )
    }

    #[allow(clippy::collapsible_if)]
    fn restore_unique_voter_state(
        &mut self,
        period: u64,
        round: u64,
        step: u64,
        voter: H160,
        rollback: UniqueVoterRollbackState,
    ) {
        if let Some(previous_vote) = rollback.previous_vote {
            self.ensure_step_mut(period, round, step)
                .unique_voters
                .insert(voter, previous_vote);
            return;
        }

        if let Some(step_votes) = self
            .votes
            .get_mut(&period)
            .and_then(|rounds| rounds.get_mut(&round))
            .and_then(|round_votes| round_votes.step_votes.get_mut(&step))
        {
            step_votes.unique_voters.remove(&voter);
        }

        if !rollback.had_step {
            if let Some(round_votes) = self
                .votes
                .get_mut(&period)
                .and_then(|rounds| rounds.get_mut(&round))
            {
                let remove_step = round_votes
                    .step_votes
                    .get(&step)
                    .map(|step_votes| {
                        step_votes.votes.is_empty() && step_votes.unique_voters.is_empty()
                    })
                    .unwrap_or(false);
                if remove_step {
                    round_votes.step_votes.remove(&step);
                }
            }
        }

        if !rollback.had_round {
            if let Some(rounds) = self.votes.get_mut(&period) {
                let remove_round = rounds
                    .get(&round)
                    .map(|round_votes| {
                        round_votes.step_votes.is_empty()
                            && round_votes.two_t_plus_one_voted_blocks.is_empty()
                            && round_votes.network_t_plus_one_step == 0
                    })
                    .unwrap_or(false);
                if remove_round {
                    rounds.remove(&round);
                }
            }
        }

        if !rollback.had_period {
            let remove_period = self
                .votes
                .get(&period)
                .map(|rounds| rounds.is_empty())
                .unwrap_or(false);
            if remove_period {
                self.votes.remove(&period);
            }
        }
    }
}
