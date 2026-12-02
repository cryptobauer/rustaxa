//! Network threshold markers, voted-block mappings, and next-round decisions.

use super::*;

impl VerifiedVotes {
    pub(crate) fn next_step_threshold(two_t_plus_one: u64) -> u64 {
        two_t_plus_one.div_ceil(2)
    }

    /// Sets network t+1 step marker for an existing round.
    ///
    /// Returns `true` when round existed and marker was updated.
    pub fn set_network_t_plus_one_step(&mut self, period: u64, round: u64, step: u64) -> bool {
        let Some(round_votes) = self
            .votes
            .get_mut(&period)
            .and_then(|rounds| rounds.get_mut(&round))
        else {
            return false;
        };
        round_votes.network_t_plus_one_step = step;
        true
    }

    /// Gets network t+1 step marker for round.
    pub fn network_t_plus_one_step(&self, period: u64, round: u64) -> Option<u64> {
        self.get_round(period, round)
            .map(|round_votes| round_votes.network_t_plus_one_step)
    }

    /// Applies deterministic t+1 / 2t+1 threshold decisions for one vote.
    ///
    /// Inputs:
    /// - `vote`: vote metadata that identifies (`period`, `round`, `step`,
    ///   type, voted block hash).
    /// - `total_weight`: aggregated voted-value weight for this vote's bucket.
    /// - `two_t_plus_one_threshold`: threshold that defines 2t+1.
    ///
    /// Behavior:
    /// - Computes `t_plus_one = ((2t+1 - 1) / 2) + 1`.
    /// - For `next` votes with `total_weight >= t_plus_one`, updates round
    ///   `network_t_plus_one_step` only when `vote.step` is strictly greater
    ///   than current marker and round exists.
    /// - For votes with `total_weight >= 2t+1`, derives marker kind from vote
    ///   type/hash and inserts 2t+1 mapping with first-writer-wins semantics.
    ///
    /// Returns a structured decision summary used by the C++ caller for side
    /// effects (logs/database writes) while Rust owns consensus marker state.
    pub fn apply_threshold_decision(
        &mut self,
        vote: &VerifiedVote,
        total_weight: u64,
        two_t_plus_one_threshold: u64,
    ) -> Result<ThresholdDecisionOutcome> {
        if two_t_plus_one_threshold == 0 {
            return Err(anyhow!(
                "2t+1 threshold cannot be zero for period {}, round {}, step {}",
                vote.period,
                vote.round,
                vote.step
            ));
        }

        let t_plus_one = Self::next_step_threshold(two_t_plus_one_threshold);
        let t_plus_one_reached = vote.vote_type == PbftVoteType::Next && total_weight >= t_plus_one;
        let current_marker = self
            .network_t_plus_one_step(vote.period, vote.round)
            .unwrap_or_default();
        let network_t_plus_one_step_updated = t_plus_one_reached
            && vote.step > current_marker
            && self.set_network_t_plus_one_step(vote.period, vote.round, vote.step);

        if total_weight < two_t_plus_one_threshold {
            return Ok(ThresholdDecisionOutcome {
                t_plus_one_reached,
                network_t_plus_one_step_updated,
                two_t_plus_one_reached: false,
                two_t_plus_one_kind: None,
                two_t_plus_one_insert_outcome: None,
            });
        }

        let Some(kind) = Self::two_t_plus_one_kind_from_vote(vote) else {
            return Ok(ThresholdDecisionOutcome {
                t_plus_one_reached,
                network_t_plus_one_step_updated,
                two_t_plus_one_reached: true,
                two_t_plus_one_kind: None,
                two_t_plus_one_insert_outcome: None,
            });
        };

        let insert_outcome = self.insert_two_t_plus_one_voted_block(
            vote.period,
            vote.round,
            kind,
            vote.block_hash,
            vote.step,
        );

        Ok(ThresholdDecisionOutcome {
            t_plus_one_reached,
            network_t_plus_one_step_updated,
            two_t_plus_one_reached: true,
            two_t_plus_one_kind: Some(kind),
            two_t_plus_one_insert_outcome: Some(insert_outcome),
        })
    }

    /// Inserts one 2t+1 voted-block mapping for existing round.
    ///
    /// Missing rounds are rejected without side effects. Existing mappings for
    /// the same key are preserved (first-writer-wins) and never overwritten.
    pub fn insert_two_t_plus_one_voted_block(
        &mut self,
        period: u64,
        round: u64,
        kind: TwoTPlusOneVotedBlockType,
        block_hash: H256,
        step: u64,
    ) -> TwoTPlusOneInsertOutcome {
        let Some(round_votes) = self
            .votes
            .get_mut(&period)
            .and_then(|rounds| rounds.get_mut(&round))
        else {
            return TwoTPlusOneInsertOutcome {
                round_found: false,
                inserted: false,
            };
        };

        if round_votes.two_t_plus_one_voted_blocks.contains_key(&kind) {
            return TwoTPlusOneInsertOutcome {
                round_found: true,
                inserted: false,
            };
        }

        if matches!(
            kind,
            TwoTPlusOneVotedBlockType::NextVotedBlock
                | TwoTPlusOneVotedBlockType::NextVotedNullBlock
        ) {
            let highest = self
                .highest_next_quorum_round
                .entry(period)
                .or_insert(round);
            *highest = (*highest).max(round);
        }
        round_votes.two_t_plus_one_voted_blocks.insert(
            kind,
            VotedBlock {
                hash: block_hash,
                step,
            },
        );

        TwoTPlusOneInsertOutcome {
            round_found: true,
            inserted: true,
        }
    }

    /// Returns one 2t+1 voted-block mapping.
    pub fn get_two_t_plus_one_voted_block(
        &self,
        period: u64,
        round: u64,
        kind: TwoTPlusOneVotedBlockType,
    ) -> Option<VotedBlock> {
        self.get_round(period, round)
            .and_then(|round_votes| round_votes.two_t_plus_one_voted_blocks.get(&kind).copied())
    }

    /// Returns vote hashes that correspond to the mapped 2t+1 voted block.
    pub fn get_two_t_plus_one_voted_block_vote_hashes(
        &self,
        period: u64,
        round: u64,
        kind: TwoTPlusOneVotedBlockType,
    ) -> Vec<H256> {
        let Some(voted_block) = self.get_two_t_plus_one_voted_block(period, round, kind) else {
            return Vec::new();
        };

        self.get_round(period, round)
            .and_then(|round_votes| round_votes.step_votes.get(&voted_block.step))
            .and_then(|step_votes| step_votes.votes.get(&voted_block.hash))
            .map(|votes_with_weight| votes_with_weight.votes.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Determines next round from next-vote 2t+1 mappings for `period`.
    ///
    /// The highest marked round takes priority. Within that round, a value takes priority over null.
    pub fn determine_new_round(
        &self,
        period: u64,
        current_round: u64,
    ) -> Option<DetermineNewRoundOutcome> {
        let rounds = self.votes.get(&period)?;
        let (round, marker) = rounds
            .range(current_round..)
            .rev()
            .find_map(|(&round, votes)| votes.next_quorum_marker().map(|marker| (round, marker)))?;
        Self::next_round_outcome(round, marker)
    }

    pub(crate) fn observed_next_round(
        &self,
        period: u64,
        current_round: u64,
    ) -> Option<DetermineNewRoundOutcome> {
        let round = *self.highest_next_quorum_round.get(&period)?;
        if round < current_round {
            return None;
        }
        Self::next_round_outcome(round, self.get_round(period, round)?.next_quorum_marker()?)
    }

    fn next_round_outcome(
        round: u64,
        (source_kind, voted): (TwoTPlusOneVotedBlockType, VotedBlock),
    ) -> Option<DetermineNewRoundOutcome> {
        Some(DetermineNewRoundOutcome {
            new_round: round.checked_add(1)?,
            source_round: round,
            source_kind,
            block_hash: voted.hash,
            step: voted.step,
        })
    }

    fn two_t_plus_one_kind_from_vote(vote: &VerifiedVote) -> Option<TwoTPlusOneVotedBlockType> {
        match vote.vote_type {
            PbftVoteType::Soft => Some(TwoTPlusOneVotedBlockType::SoftVotedBlock),
            PbftVoteType::Cert => Some(TwoTPlusOneVotedBlockType::CertVotedBlock),
            PbftVoteType::Next if vote.block_hash == H256::zero() => {
                Some(TwoTPlusOneVotedBlockType::NextVotedNullBlock)
            }
            PbftVoteType::Next => Some(TwoTPlusOneVotedBlockType::NextVotedBlock),
            PbftVoteType::Invalid | PbftVoteType::Propose => None,
        }
    }
}

impl RoundVerifiedVotes {
    fn next_quorum_marker(&self) -> Option<(TwoTPlusOneVotedBlockType, VotedBlock)> {
        use TwoTPlusOneVotedBlockType::{NextVotedBlock, NextVotedNullBlock};
        [NextVotedBlock, NextVotedNullBlock]
            .into_iter()
            .find_map(|kind| {
                self.two_t_plus_one_voted_blocks
                    .get(&kind)
                    .copied()
                    .map(|block| (kind, block))
            })
    }
}
