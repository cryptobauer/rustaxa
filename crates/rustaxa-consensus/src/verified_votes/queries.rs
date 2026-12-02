//! Read access to the vote index, reward candidates, and round snapshots.

use super::*;

impl VerifiedVotes {
    /// Returns total count of stored vote hashes across all periods/rounds/steps.
    pub fn size(&self) -> u64 {
        self.votes
            .values()
            .flat_map(|rounds| rounds.values())
            .flat_map(|round| round.step_votes.values())
            .flat_map(|step| step.votes.values())
            .map(|value| value.votes.len() as u64)
            .sum()
    }

    /// Returns all stored votes in deterministic order.
    pub fn snapshot_votes(&self) -> Vec<VerifiedVote> {
        let mut out = Vec::with_capacity(self.size() as usize);
        for rounds in self.votes.values() {
            for round in rounds.values() {
                for step_votes in round.step_votes.values() {
                    for votes_with_weight in step_votes.votes.values() {
                        out.extend(votes_with_weight.votes.values().cloned());
                    }
                }
            }
        }
        out
    }

    /// Returns deterministic snapshot of all 2t+1 mappings.
    pub fn snapshot_two_t_plus_one(&self) -> Vec<TwoTPlusOneSnapshotEntry> {
        let mut out = Vec::new();
        for (period, rounds) in &self.votes {
            for (round, round_votes) in rounds {
                for (kind, voted) in &round_votes.two_t_plus_one_voted_blocks {
                    out.push(TwoTPlusOneSnapshotEntry {
                        period: *period,
                        round: *round,
                        kind: *kind,
                        block_hash: voted.hash,
                        step: voted.step,
                    });
                }
            }
        }
        out
    }

    /// Returns deterministic snapshot of per-round network t+1 markers.
    pub fn snapshot_round_markers(&self) -> Vec<RoundMarkerSnapshot> {
        let mut out = Vec::new();
        for (period, rounds) in &self.votes {
            for (round, round_votes) in rounds {
                out.push(RoundMarkerSnapshot {
                    period: *period,
                    round: *round,
                    network_t_plus_one_step: round_votes.network_t_plus_one_step,
                });
            }
        }
        out
    }

    /// Returns true when vote hash exists under exact period/round/step/value key.
    pub fn vote_in_verified_map(
        &self,
        period: u64,
        round: u64,
        step: u64,
        block_hash: H256,
        vote_hash: H256,
    ) -> bool {
        self.get_round(period, round)
            .and_then(|round_votes| round_votes.step_votes.get(&step))
            .and_then(|step_votes| step_votes.votes.get(&block_hash))
            .map(|votes_with_weight| votes_with_weight.votes.contains_key(&vote_hash))
            .unwrap_or(false)
    }

    /// Returns all voted values and vote hashes for one step.
    pub fn get_step_votes(
        &self,
        period: u64,
        round: u64,
        step: u64,
    ) -> Option<Vec<StepVotesSnapshotEntry>> {
        self.get_round(period, round).and_then(|round_votes| {
            round_votes.step_votes.get(&step).map(|step_votes| {
                step_votes
                    .votes
                    .iter()
                    .map(|(hash, votes)| StepVotesSnapshotEntry {
                        block_hash: *hash,
                        total_weight: votes.weight,
                        vote_hashes: votes.votes.keys().copied().collect(),
                    })
                    .collect()
            })
        })
    }

    /// Returns compact PBFT reward-vote membership facts for one candidate round.
    ///
    /// Inputs:
    /// - `period` and `round` identify the verified-vote round to inspect.
    /// - `reward_block_hash` is the certified block hash expected by the PBFT
    ///   block reward-vote reference.
    ///
    /// Outputs:
    /// - `None` when the requested round is absent.
    /// - A candidate carrying cert-step/block-bucket presence and the vote
    ///   hashes currently recorded for the reward block otherwise.
    ///
    /// Invariants and edge behavior:
    /// - The candidate contains only metadata; payload bytes remain owned by
    ///   `PbftVoteAdmissionRuntime`.
    /// - Vote hashes are returned in deterministic verified-vote map order.
    pub fn reward_vote_round_candidate(
        &self,
        period: u64,
        round: u64,
        reward_block_hash: H256,
    ) -> Option<PbftRewardVoteRoundCandidate> {
        let round_votes = self.get_round(period, round)?;
        let Some(step_votes) = round_votes.step_votes.get(&(PbftVoteType::Cert as u64)) else {
            return Some(PbftRewardVoteRoundCandidate {
                round,
                has_cert_step: false,
                has_reward_block: false,
                vote_hashes: Vec::new(),
            });
        };
        let Some(votes_with_weight) = step_votes.votes.get(&reward_block_hash) else {
            return Some(PbftRewardVoteRoundCandidate {
                round,
                has_cert_step: true,
                has_reward_block: false,
                vote_hashes: Vec::new(),
            });
        };

        Some(PbftRewardVoteRoundCandidate {
            round,
            has_cert_step: true,
            has_reward_block: true,
            vote_hashes: votes_with_weight.votes.keys().copied().collect(),
        })
    }

    /// Returns reward-vote candidate rounds for `period` in reverse round order.
    ///
    /// This mirrors the legacy reward-vote search order while keeping the
    /// candidate construction inside the Rust verified-vote index.
    pub fn reward_vote_period_candidates_rev(
        &self,
        period: u64,
        reward_block_hash: H256,
    ) -> Option<Vec<PbftRewardVoteRoundCandidate>> {
        let rounds = self.votes.get(&period)?;
        Some(
            rounds
                .keys()
                .rev()
                .filter_map(|round| {
                    self.reward_vote_round_candidate(period, *round, reward_block_hash)
                })
                .collect(),
        )
    }

    /// Returns the aggregate voted-value bucket for one exact vote target.
    ///
    /// This is a read-only helper for runtime bridges that need the same
    /// weight and vote-hash set as legacy C++ `VotesWithWeight` after Rust has
    /// applied one insertion. It clones only the selected bucket and does not
    /// expose mutable access to internal maps.
    pub fn votes_with_weight(
        &self,
        period: u64,
        round: u64,
        step: u64,
        block_hash: H256,
    ) -> Option<VotesWithWeight> {
        self.get_round(period, round)
            .and_then(|round_votes| round_votes.step_votes.get(&step))
            .and_then(|step_votes| step_votes.votes.get(&block_hash))
            .cloned()
    }
}
