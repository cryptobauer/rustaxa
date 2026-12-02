//! Voter uniqueness, vote aggregation, and atomic insertion.

use super::*;

enum VoterSlot {
    Primary,
    Secondary,
    Duplicate,
    Conflict(H256),
}

impl VoterSlot {
    fn select(existing: Option<&UniqueVoterVotes>, vote: &VerifiedVote) -> Self {
        let Some(existing) = existing else {
            return Self::Primary;
        };
        if existing.primary.vote_hash == vote.vote_hash
            || existing
                .secondary
                .is_some_and(|second| second.vote_hash == vote.vote_hash)
        {
            return Self::Duplicate;
        }
        if vote.vote_type == PbftVoteType::Next
            && !vote.step.is_multiple_of(2)
            && existing.secondary.is_none()
            && existing.primary.block_hash.is_zero() != vote.block_hash.is_zero()
        {
            return Self::Secondary;
        }
        Self::Conflict(existing.secondary.unwrap_or(existing.primary).vote_hash)
    }

    fn conflict(&self) -> Option<H256> {
        match self {
            Self::Conflict(hash) => Some(*hash),
            _ => None,
        }
    }

    fn insert(&self, step: &mut StepVotes, voter: H160, vote: UniqueVoteRef) {
        match self {
            Self::Primary => {
                step.unique_voters.insert(
                    voter,
                    UniqueVoterVotes {
                        primary: vote,
                        secondary: None,
                    },
                );
            }
            Self::Secondary => {
                step.unique_voters
                    .get_mut(&voter)
                    .expect("secondary slot requires a primary vote")
                    .secondary = Some(vote);
            }
            Self::Duplicate | Self::Conflict(_) => {}
        }
    }
}

impl From<&VerifiedVote> for UniqueVoteRef {
    fn from(vote: &VerifiedVote) -> Self {
        Self {
            vote_hash: vote.vote_hash,
            block_hash: vote.block_hash,
        }
    }
}

impl From<&VerifiedVote> for crate::pbft_vote_progress::PbftVoteIdentity {
    fn from(vote: &VerifiedVote) -> Self {
        Self {
            vote_hash: vote.vote_hash,
            block_hash: vote.block_hash,
            period: vote.period,
            round: vote.round,
            step: vote.step,
            voter: vote.voter,
        }
    }
}

impl VerifiedVotes {
    /// Checks the voter's slot in this period, round, and step.
    pub fn check_unique_voter(&self, vote: &VerifiedVote) -> UniqueVoterCheckOutcome {
        let existing = self
            .get_round(vote.period, vote.round)
            .and_then(|round| round.step_votes.get(&vote.step))
            .and_then(|step| step.unique_voters.get(&vote.voter));
        let conflict = VoterSlot::select(existing, vote).conflict();
        UniqueVoterCheckOutcome {
            is_unique: conflict.is_none(),
            conflicting_vote_hash: conflict,
        }
    }

    /// Records an accepted vote in its voter slot and reports conflicts.
    pub fn insert_unique_voter(&mut self, vote: &VerifiedVote) -> UniqueVoterInsertOutcome {
        let step = self.ensure_step_mut(vote.period, vote.round, vote.step);
        let slot = VoterSlot::select(step.unique_voters.get(&vote.voter), vote);
        slot.insert(step, vote.voter, vote.into());
        UniqueVoterInsertOutcome {
            accepted: slot.conflict().is_none(),
            conflicting_vote_hash: slot.conflict(),
            used_secondary_slot: matches!(slot, VoterSlot::Secondary),
            duplicate_vote_hash: matches!(slot, VoterSlot::Duplicate),
        }
    }

    /// Inserts vote into voted-value aggregation keyed by `(period, round, step,
    /// block_hash, vote_hash)`.
    pub fn insert_voted_value(&mut self, vote: VerifiedVote) -> Result<VotedValueInsertOutcome> {
        let step_votes = self.ensure_step_mut(vote.period, vote.round, vote.step);
        step_votes.insert_voted_value(vote)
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
    /// voter state keeps its pre-call contents.
    pub fn insert_vote_atomic(&mut self, vote: VerifiedVote) -> Result<AtomicVoteInsertOutcome> {
        let step = self.ensure_step_mut(vote.period, vote.round, vote.step);
        let slot = VoterSlot::select(step.unique_voters.get(&vote.voter), &vote);
        if let VoterSlot::Conflict(hash) = slot {
            return Ok(AtomicVoteInsertOutcome {
                inserted: false,
                total_weight: 0,
                votes_count: 0,
                conflicting_vote_hash: Some(hash),
                used_secondary_slot: false,
                duplicate_vote_hash: false,
            });
        }
        let voter = vote.voter;
        let vote_ref = (&vote).into();
        let outcome = step.insert_voted_value(vote)?;
        slot.insert(step, voter, vote_ref);
        Ok(AtomicVoteInsertOutcome {
            inserted: outcome.inserted,
            total_weight: outcome.total_weight,
            votes_count: outcome.votes_count,
            conflicting_vote_hash: None,
            used_secondary_slot: matches!(slot, VoterSlot::Secondary),
            duplicate_vote_hash: matches!(slot, VoterSlot::Duplicate),
        })
    }

    /// Adds one verified vote and, when requested, applies deterministic
    /// threshold effects for that vote.
    ///
    /// This is the smallest full primitive for deterministic VoteManager
    /// transitions: uniqueness and voted-value insertion happen atomically, and
    /// callers may request threshold processing in the same call. A zero
    /// threshold rejects a new vote without changing the index. Existing
    /// votes and conflicts keep their normal results.
    pub fn add_verified_vote(
        &mut self,
        vote: VerifiedVote,
        two_t_plus_one_threshold: Option<u64>,
    ) -> Result<AddVerifiedVoteOutcome> {
        // A duplicate or conflict takes precedence over an invalid threshold.
        let checkpoint =
            (two_t_plus_one_threshold == Some(0)).then(|| self.checkpoint_vote((&vote).into()));
        let outcome = self.insert_vote_atomic(vote.clone())?;

        let threshold_decision = match (outcome.inserted, two_t_plus_one_threshold) {
            (true, Some(threshold)) => {
                if let Some(checkpoint) = checkpoint {
                    self.restore_vote(checkpoint);
                }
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
}

impl StepVotes {
    fn insert_voted_value(&mut self, vote: VerifiedVote) -> Result<VotedValueInsertOutcome> {
        let votes_with_weight = self.votes.entry(vote.block_hash).or_default();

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
        if !vote.block_hash.is_zero() {
            self.max_value_weight = self.max_value_weight.max(votes_with_weight.weight);
        }
        votes_with_weight.votes.insert(vote.vote_hash, vote);

        Ok(VotedValueInsertOutcome {
            inserted: true,
            total_weight: votes_with_weight.weight,
            votes_count: votes_with_weight.votes.len(),
        })
    }
}
