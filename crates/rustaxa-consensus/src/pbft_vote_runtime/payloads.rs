//! Retains and retrieves vote payloads, replay entries, and cleanup plans.

use super::*;

impl PbftVoteAdmissionRuntime {
    /// Returns the weighted storage payload for `vote_hash`, when retained.
    #[must_use]
    pub fn weighted_payload(&self, vote_hash: H256) -> Option<&PbftVotePayloadRecord> {
        self.payloads
            .get(&vote_hash)
            .map(|payload| &payload.weighted)
    }

    /// Retains a caller-supplied weighted payload for an already accepted metadata vote.
    ///
    /// The record is decoded and its canonical hash, voter, block, coordinates,
    /// vote type, signature, and embedded weight must exactly match `vote`.
    /// Existing byte-identical payloads are idempotent; conflicting bytes are
    /// rejected without replacing the current sidecar. Callers must invoke this
    /// only while serializing the metadata mutation that accepted the vote.
    pub fn retain_weighted_payload(
        &mut self,
        vote: &VerifiedVote,
        record: PbftVotePayloadRecord,
    ) -> Result<()> {
        let inspection = inspect_canonical_pbft_vote(&record.vote_rlp)?;
        ensure!(
            inspection.status == PbftCanonicalVoteInspectionStatus::Valid
                && inspection.signature_valid
                && inspection.has_embedded_weight,
            "PBFT_VERIFIED_VOTE_WEIGHTED_PAYLOAD_INVALID"
        );
        ensure!(
            record.hash == vote.vote_hash
                && inspection.vote_hash == vote.vote_hash
                && inspection.block_hash == vote.block_hash
                && inspection.recovered_voter == vote.voter
                && inspection.period == vote.period
                && inspection.round == vote.round
                && inspection.step == vote.step
                && inspection.vote_type == vote.vote_type
                && inspection.embedded_weight == vote.weight,
            "PBFT_VERIFIED_VOTE_WEIGHTED_PAYLOAD_METADATA_MISMATCH"
        );
        let slashing = build_slashing_pbft_vote_payload(&record.vote_rlp)?;
        if let Some(existing) = self.payloads.get(&vote.vote_hash) {
            ensure!(
                existing.weighted == record && existing.slashing == slashing,
                "PBFT_VERIFIED_VOTE_WEIGHTED_PAYLOAD_CONFLICT"
            );
            return Ok(());
        }
        self.payloads.insert(
            vote.vote_hash,
            PbftVoteRuntimePayload {
                slashing,
                weighted: record,
            },
        );
        Ok(())
    }

    /// Returns all retained weighted PBFT vote payloads in deterministic vote-hash order.
    ///
    /// The returned records are suitable for temporary legacy materialization
    /// and network egress. The runtime only exposes payloads whose
    /// verified-vote metadata still exists, because cleanup prunes payloads
    /// against the verified-vote snapshot.
    #[must_use]
    pub fn weighted_payloads(&self) -> Vec<PbftVotePayloadRecord> {
        self.payloads
            .values()
            .map(|payload| payload.weighted.clone())
            .collect()
    }

    /// Returns retained weighted payloads for one Rust-owned 2t+1 mapping.
    ///
    /// Inputs:
    /// - `period`, `round`, and `kind` select the 2t+1 voted-block mapping.
    ///
    /// Outputs:
    /// - `None` when the mapping is absent.
    /// - Ordered weighted records for the mapped voted block when present.
    ///
    /// Error behavior:
    /// - Missing retained payloads for mapped vote hashes are hard errors
    ///   because verified-vote metadata and payload retention must advance
    ///   together.
    pub fn two_t_plus_one_weighted_payloads(
        &self,
        period: u64,
        round: u64,
        kind: TwoTPlusOneVotedBlockType,
    ) -> Result<Option<Vec<PbftVotePayloadRecord>>> {
        if self
            .verified_votes
            .get_two_t_plus_one_voted_block(period, round, kind)
            .is_none()
        {
            return Ok(None);
        }

        let vote_hashes = self
            .verified_votes
            .get_two_t_plus_one_voted_block_vote_hashes(period, round, kind);
        let mut records = Vec::with_capacity(vote_hashes.len());
        for vote_hash in vote_hashes {
            records.push(self.weighted_payload(vote_hash).cloned().ok_or_else(|| {
                anyhow!("PBFT vote runtime missing weighted payload for 2t+1 vote {vote_hash:#x}")
            })?);
        }
        Ok(Some(records))
    }

    /// Returns the slashing payload for `vote_hash`, when retained.
    #[must_use]
    pub fn slashing_payload(&self, vote_hash: H256) -> Option<&PbftVotePayloadRecord> {
        self.payloads
            .get(&vote_hash)
            .map(|payload| &payload.slashing)
    }

    /// Returns whether `vote_hash` is already retained in validation replay
    /// protection.
    #[must_use]
    pub fn replay_contains(&self, vote_hash: H256) -> bool {
        self.replay_cache.contains(vote_hash)
    }

    /// Inserts `vote_hash` into validation replay protection.
    ///
    /// Returns true if the hash was absent before insertion, including when eviction is immediate.
    pub fn replay_insert(&mut self, vote_hash: H256) -> bool {
        self.replay_cache.insert(vote_hash)
    }

    /// Applies replay-cache marking for one validation result.
    ///
    /// Inputs:
    /// - `validation`: canonical vote validation output carrying Rust's
    ///   replay-marker intent.
    ///
    /// Outputs:
    /// - Explicit replay decision and mutation facts so bridge callers do not
    ///   confuse "should mark" with "newly inserted."
    pub fn record_validation_replay(
        &mut self,
        validation: &PbftCanonicalVoteValidation,
    ) -> PbftVoteRuntimeReplayOutcome {
        let should_mark = validation.mark_validated_replay;
        if !should_mark {
            return PbftVoteRuntimeReplayOutcome {
                should_mark,
                inserted: false,
                already_present: false,
            };
        }
        let inserted = self.replay_insert(validation.vote_hash);
        PbftVoteRuntimeReplayOutcome {
            should_mark,
            inserted,
            already_present: !inserted,
        }
    }

    /// Plans or computes the PBFT `2t+1` threshold from Rust-owned cache state.
    ///
    /// Inputs are explicit scalar facts supplied by the C++ boundary after
    /// FinalChain/PBFT-chain reads. The runtime owns cache lookup/update policy
    /// so threshold state is co-located with vote admission state.
    pub fn plan_two_t_plus_one_threshold(
        &mut self,
        fact: PbftTwoTPlusOneThresholdFact,
    ) -> PbftTwoTPlusOneThresholdPlan {
        self.threshold_runtime.plan_threshold(fact)
    }

    pub(crate) fn cached_quorum(
        &self,
        vote_period: u64,
        kind: rustaxa_pbft_voting::PbftVoteType,
    ) -> Option<u64> {
        self.threshold_runtime
            .cached_threshold(vote_period.checked_sub(1)?, kind)
    }

    /// Plans removal of votes and payloads older than `pbft_period`.
    ///
    /// Planning does not mutate runtime state. Exact stale hashes let callers
    /// finish fallible durable work before publishing cleanup.
    pub fn plan_cleanup_votes_by_period(&self, pbft_period: u64) -> PbftVoteRuntimeCleanupPlan {
        let verified_votes = self
            .verified_votes
            .plan_cleanup_votes_by_period(pbft_period);
        let stale_payload_hashes = verified_votes
            .stale_vote_hashes()
            .iter()
            .copied()
            .filter(|vote_hash| self.payloads.contains_key(vote_hash))
            .collect();
        PbftVoteRuntimeCleanupPlan {
            verified_votes,
            stale_payload_hashes,
        }
    }

    /// Applies a captured vote/payload cleanup using direct removals only.
    pub fn apply_cleanup_votes_by_period(&mut self, plan: &PbftVoteRuntimeCleanupPlan) {
        self.verified_votes
            .apply_cleanup_votes_by_period(&plan.verified_votes);
        for vote_hash in &plan.stale_payload_hashes {
            self.payloads.remove(vote_hash);
        }
    }

    /// Removes votes and payloads for periods older than `pbft_period`.
    pub fn cleanup_votes_by_period(&mut self, pbft_period: u64) {
        let plan = self.plan_cleanup_votes_by_period(pbft_period);
        self.apply_cleanup_votes_by_period(&plan);
    }
}
