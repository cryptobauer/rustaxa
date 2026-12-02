//! Reads and commits the reward cursor and selects its canonical vote payloads.

use super::*;

impl PbftVoteAdmissionRuntime {
    /// Builds the canonical reward-reset stage while the caller retains the
    /// verified-vote guard.
    ///
    /// The request must identify the exact retained cert mapping and all
    /// weighted payloads must remain available. This lock-held form lets a
    /// composed finalization task keep admission serialized until the returned
    /// bytes are durably committed.
    pub(crate) fn prepare_reward_votes_reset_stage(
        &self,
        request: RewardVoteResetPrepareRequest,
    ) -> Result<PbftFinalizationStorageWriteStage> {
        anyhow::ensure!(request.requested, "PBFT_REWARD_VOTES_RESET_NOT_REQUESTED");
        let reward_votes_bundle_rlp = self.reward_votes_reset_bundle(
            request.cursor.period,
            request.cursor.round,
            request.cursor.step,
            request.cursor.block_hash,
        )?;
        Ok(PbftFinalizationStorageWriteStage {
            stage: 4,
            rounds_count_dynamic_lambda: 0,
            dynamic_lambda: 0,
            has_sortition_params_change: false,
            sortition_params_change_period: 0,
            sortition_params_change_interval_efficiency: 0,
            sortition_params_change_threshold_upper: 0,
            has_reward_votes_reset: true,
            reward_votes_bundle_rlp,
            has_prepared_pillar_block: false,
            prepared_pillar_block_period: 0,
            prepared_pillar_block_rlp: Vec::new(),
            extra_reward_vote_hashes: Vec::new(),
        })
    }

    #[must_use]
    /// Returns the authoritative reward cursor, or `None` before the first
    /// durable cert reset is restored or committed.
    pub const fn reward_vote_cursor(&self) -> Option<RewardVoteCursor> {
        self.reward_vote_cursor
    }

    #[must_use]
    /// Returns the current reward period, preserving legacy period-zero
    /// behavior when no reward cursor exists.
    pub fn reward_vote_period(&self) -> u64 {
        self.reward_vote_cursor
            .map(|cursor| cursor.period)
            .unwrap_or(0)
    }

    /// Returns retained weighted payloads for the cursor's exact cert mapping.
    /// Missing mapping or payload state is an invariant error; no cursor
    /// returns an empty list.
    pub fn current_reward_vote_payloads(&self) -> Result<Vec<PbftVotePayloadRecord>> {
        let Some(cursor) = self.reward_vote_cursor else {
            return Ok(Vec::new());
        };
        self.two_t_plus_one_weighted_payloads(
            cursor.period,
            cursor.round,
            TwoTPlusOneVotedBlockType::CertVotedBlock,
        )?
        .ok_or_else(|| anyhow!("PBFT_REWARD_CURSOR_CERT_MAPPING_MISSING"))
    }

    pub(super) fn reward_votes_reset_bundle(
        &self,
        period: u64,
        round: u64,
        step: u64,
        block_hash: H256,
    ) -> Result<Vec<u8>> {
        let kind = TwoTPlusOneVotedBlockType::CertVotedBlock;
        let mapping = self
            .verified_votes
            .get_two_t_plus_one_voted_block(period, round, kind)
            .ok_or_else(|| anyhow!("PBFT_REWARD_VOTES_RESET_CERT_MAPPING_MISSING"))?;
        ensure!(
            mapping.hash == block_hash && mapping.step == step,
            "PBFT_REWARD_VOTES_RESET_CERT_IDENTITY_MISMATCH"
        );
        let records = self
            .two_t_plus_one_weighted_payloads(period, round, kind)?
            .ok_or_else(|| anyhow!("PBFT_REWARD_VOTES_RESET_CERT_MAPPING_MISSING"))?;
        build_weighted_pbft_vote_bundle(&records)
    }

    /// Commits a post-storage reward cursor without performing durable writes.
    ///
    /// The supplied generation must be the active storage reset generation.
    /// Rust validates the exact cert mapping, retained payloads, byte-equal
    /// durable cert bundle, and strictly increasing period. Exact replay is
    /// idempotent. Every rejection leaves the cursor unchanged.
    pub fn commit_reward_vote_cursor(
        &mut self,
        storage: &Storage,
        cursor: RewardVoteCursor,
        reset_generation: u64,
    ) -> Result<RewardVoteCursorCommitResult> {
        let guard = storage.lock_extra_reward_votes()?;
        self.commit_reward_vote_cursor_locked(storage, &guard, cursor, reset_generation)
    }

    pub(super) fn ensure_reward_vote_cursor_monotonic(
        &self,
        cursor: RewardVoteCursor,
    ) -> Result<()> {
        ensure!(
            !self
                .reward_vote_cursor
                .is_some_and(|current| current != cursor && cursor.period <= current.period),
            "PBFT_REWARD_CURSOR_NOT_MONOTONIC"
        );
        Ok(())
    }

    pub(super) fn commit_reward_vote_cursor_locked(
        &mut self,
        storage: &Storage,
        _guard: &ExtraRewardVotesGuard<'_>,
        cursor: RewardVoteCursor,
        reset_generation: u64,
    ) -> Result<RewardVoteCursorCommitResult> {
        let rejected = |error_code| RewardVoteCursorCommitResult {
            status: RewardVoteCursorCommitStatus::Rejected,
            cursor,
            reset_generation,
            error_code,
        };
        if reset_generation == 0
            || reset_generation != storage.extra_reward_votes_reset_generation()
        {
            return Ok(rejected("PBFT_REWARD_CURSOR_RESET_GENERATION_MISMATCH"));
        }
        if self
            .reward_vote_cursor
            .is_some_and(|current| current != cursor)
            && reset_generation <= self.reward_vote_cursor_reset_generation
        {
            return Ok(rejected("PBFT_REWARD_CURSOR_RESET_GENERATION_CONSUMED"));
        }
        let mapping = self.verified_votes.get_two_t_plus_one_voted_block(
            cursor.period,
            cursor.round,
            TwoTPlusOneVotedBlockType::CertVotedBlock,
        );
        if mapping.map(|value| (value.step, value.hash)) != Some((cursor.step, cursor.block_hash)) {
            return Ok(rejected("PBFT_REWARD_CURSOR_CERT_MAPPING_MISMATCH"));
        }
        let records = match self.two_t_plus_one_weighted_payloads(
            cursor.period,
            cursor.round,
            TwoTPlusOneVotedBlockType::CertVotedBlock,
        ) {
            Ok(Some(records)) => records,
            Ok(None) | Err(_) => {
                return Ok(rejected("PBFT_REWARD_CURSOR_CERT_PAYLOADS_MISSING"));
            }
        };
        let expected_bundle = match build_weighted_pbft_vote_bundle(&records) {
            Ok(bundle) => bundle,
            Err(_) => return Ok(rejected("PBFT_REWARD_CURSOR_CERT_PAYLOADS_INVALID")),
        };
        let durable_cursor = storage.pbft().finalized_reward_vote_cursor()?;
        if !durable_cursor.is_some_and(|stored| {
            (stored.period, stored.round, stored.step, stored.block_hash)
                == (cursor.period, cursor.round, cursor.step, cursor.block_hash)
                && stored.votes_bundle_rlp == expected_bundle
        }) {
            return Ok(rejected("PBFT_REWARD_CURSOR_DURABLE_CERT_MISMATCH"));
        }
        match self.reward_vote_cursor {
            Some(current) if current == cursor => {
                if reset_generation < self.reward_vote_cursor_reset_generation {
                    return Ok(rejected("PBFT_REWARD_CURSOR_RESET_GENERATION_CONSUMED"));
                }
                self.reward_vote_cursor_reset_generation = reset_generation;
                Ok(RewardVoteCursorCommitResult {
                    status: RewardVoteCursorCommitStatus::AlreadyCurrent,
                    cursor,
                    reset_generation,
                    error_code: "",
                })
            }
            Some(current) if cursor.period <= current.period => {
                Ok(rejected("PBFT_REWARD_CURSOR_NOT_MONOTONIC"))
            }
            _ if reset_generation <= self.reward_vote_cursor_reset_generation => {
                Ok(rejected("PBFT_REWARD_CURSOR_RESET_GENERATION_CONSUMED"))
            }
            _ => {
                self.reward_vote_cursor = Some(cursor);
                self.reward_vote_cursor_reset_generation = reset_generation;
                Ok(RewardVoteCursorCommitResult {
                    status: RewardVoteCursorCommitStatus::Applied,
                    cursor,
                    reset_generation,
                    error_code: "",
                })
            }
        }
    }

    /// Selects PBFT reward votes and resolves retained weighted payloads.
    ///
    /// Inputs:
    /// - `block_period`: period of the PBFT block being validated.
    /// - `requested_vote_hashes`: hashes listed by the PBFT block, whose order
    ///   must be preserved for temporary C++ sidecar materialization.
    ///
    /// Outputs:
    /// - Selection is derived from the runtime-owned reward cursor.
    /// - Rejected selection statuses from the side-effect-free reward planner.
    /// - Accepted selection metadata plus retained weighted payload records in
    ///   requested-hash order.
    ///
    /// Error behavior:
    /// - If an accepted selected vote hash has no retained weighted payload,
    ///   this returns a hard error because production reward selection must
    ///   operate on the unified Rust runtime, not metadata-only compatibility
    ///   helper inserts.
    pub fn select_reward_vote_payloads(
        &self,
        block_period: u64,
        requested_vote_hashes: Vec<H256>,
    ) -> Result<PbftRewardVotePayloadSelection> {
        let Some(cursor) = self.reward_vote_cursor else {
            return self.resolve_reward_vote_payload_selection(plan_pbft_reward_votes(
                PbftRewardVoteSelectionFact {
                    block_period,
                    reward_period: 0,
                    preferred_reward_round: 0,
                    reward_block_hash: H256::zero(),
                    requested_vote_hashes,
                    has_preferred_round: false,
                    preferred_round: PbftRewardVoteRoundCandidate {
                        round: 0,
                        has_cert_step: false,
                        has_reward_block: false,
                        vote_hashes: Vec::new(),
                    },
                    has_reward_period: false,
                    period_rounds: Vec::new(),
                },
            ));
        };
        let reward_period = cursor.period;
        let preferred_reward_round = cursor.round;
        let reward_block_hash = cursor.block_hash;
        let preferred_round_lookup = self.verified_votes.reward_vote_round_candidate(
            reward_period,
            preferred_reward_round,
            reward_block_hash,
        );
        let has_preferred_round = preferred_round_lookup.is_some();
        let preferred_round =
            preferred_round_lookup.unwrap_or_else(|| PbftRewardVoteRoundCandidate {
                round: preferred_reward_round,
                has_cert_step: false,
                has_reward_block: false,
                vote_hashes: Vec::new(),
            });
        let period_rounds_lookup = self
            .verified_votes
            .reward_vote_period_candidates_rev(reward_period, reward_block_hash);
        let has_reward_period = period_rounds_lookup.is_some();
        let period_rounds = period_rounds_lookup.unwrap_or_default();
        let fact = PbftRewardVoteSelectionFact {
            block_period,
            reward_period,
            preferred_reward_round,
            reward_block_hash,
            requested_vote_hashes,
            has_preferred_round,
            preferred_round,
            has_reward_period,
            period_rounds,
        };
        let plan = plan_pbft_reward_votes(fact);
        self.resolve_reward_vote_payload_selection(plan)
    }

    fn resolve_reward_vote_payload_selection(
        &self,
        plan: PbftRewardVoteSelectionPlan,
    ) -> Result<PbftRewardVotePayloadSelection> {
        if !plan.accepted {
            return Ok(PbftRewardVotePayloadSelection {
                accepted: false,
                status: plan.status,
                selected_period: plan.selected_period,
                selected_round: plan.selected_round,
                selected_block_hash: plan.selected_block_hash,
                selected_vote_hashes: plan.selected_vote_hashes,
                selected_records: Vec::new(),
                missing_vote_hash: plan.missing_vote_hash,
            });
        }

        let mut records = Vec::with_capacity(plan.selected_vote_hashes.len());
        for vote_hash in &plan.selected_vote_hashes {
            records.push(self.weighted_payload(*vote_hash).cloned().ok_or_else(|| {
                anyhow!(
                    "PBFT reward-vote selection missing retained weighted payload for vote {vote_hash:#x}"
                )
            })?);
        }

        Ok(PbftRewardVotePayloadSelection {
            accepted: true,
            status: plan.status,
            selected_period: plan.selected_period,
            selected_round: plan.selected_round,
            selected_block_hash: plan.selected_block_hash,
            selected_vote_hashes: plan.selected_vote_hashes,
            selected_records: records,
            missing_vote_hash: None,
        })
    }
}
