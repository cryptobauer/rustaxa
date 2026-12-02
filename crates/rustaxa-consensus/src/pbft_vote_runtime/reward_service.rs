//! Serializes reward-vote reset and live cursor queries through the service.

use super::*;

impl PbftVerifiedVotesService {
    /// Returns the current reward-vote cursor as an owned domain snapshot.
    ///
    /// No inputs or storage reads are required. Before the first reset, the
    /// result has `found == false` and zero identity fields. Lock poison is
    /// returned without exposing partial state.
    pub fn reward_vote_cursor_snapshot(&self) -> Result<RewardVoteCursorSnapshot> {
        let runtime = self.lock()?;
        Ok(runtime
            .reward_vote_cursor()
            .map(|cursor| RewardVoteCursorSnapshot {
                found: true,
                period: cursor.period,
                round: cursor.round,
                step: cursor.step,
                block_hash: cursor.block_hash,
            })
            .unwrap_or_else(|| RewardVoteCursorSnapshot {
                found: false,
                period: 0,
                round: 0,
                step: 0,
                block_hash: H256::zero(),
            }))
    }

    /// Returns the finalized reward-vote period, or zero before the first reset.
    ///
    /// The value is read under the service mutex so clones observe the same
    /// cursor epoch. Lock poison is returned as an operational error.
    pub fn reward_vote_period(&self) -> Result<u64> {
        let runtime = self.lock()?;
        Ok(runtime.reward_vote_period())
    }

    /// Returns the cursor and its exact retained weighted payloads coherently.
    ///
    /// Cursor metadata and payloads are copied during one runtime lock epoch.
    /// An absent cursor yields an empty record list; a present cursor with a
    /// missing mapping or payload is an invariant error. Lock poison is
    /// reported without returning a partial snapshot.
    pub fn current_reward_vote_snapshot(&self) -> Result<RewardVotePayloadSnapshot> {
        let runtime = self.lock()?;
        let cursor = runtime
            .reward_vote_cursor()
            .map(|cursor| RewardVoteCursorSnapshot {
                found: true,
                period: cursor.period,
                round: cursor.round,
                step: cursor.step,
                block_hash: cursor.block_hash,
            })
            .unwrap_or_else(|| RewardVoteCursorSnapshot {
                found: false,
                period: 0,
                round: 0,
                step: 0,
                block_hash: H256::zero(),
            });
        let records = runtime
            .current_reward_vote_payloads()?
            .into_iter()
            .collect();
        Ok(RewardVotePayloadSnapshot { cursor, records })
    }

    /// Selects reward-vote payloads in caller-requested hash order.
    ///
    /// The native runtime owns preferred/reverse-round selection and payload
    /// resolution. Rejected protocol outcomes are returned as typed selection
    /// statuses; missing retained bytes and lock poison are hard errors.
    pub fn select_reward_vote_payloads(
        &self,
        block_period: u64,
        requested_vote_hashes: Vec<H256>,
    ) -> Result<PbftRewardVotePayloadSelection> {
        let runtime = self.lock()?;
        runtime.select_reward_vote_payloads(block_period, requested_vote_hashes)
    }

    /// Ensures a threshold-validated PBFT-sync certificate has its canonical
    /// cert mapping before the synchronized block enters finalization.
    ///
    /// Vote admission normally creates this mapping on the threshold-crossing
    /// vote. Clean resync may replay votes whose persisted/progress outcome is
    /// already current, so the bundle-level threshold proof closes that
    /// idempotent gap here. An existing first-writer mapping remains
    /// authoritative; the later reward-reset preparation still requires its
    /// exact certificate identity and fails closed on a mismatch.
    pub(crate) fn ensure_sync_cert_mapping(
        &self,
        period: u64,
        round: u64,
        step: u64,
        block_hash: H256,
    ) -> Result<()> {
        let mut runtime = self.lock()?;
        let kind = TwoTPlusOneVotedBlockType::CertVotedBlock;
        if runtime
            .verified_votes
            .get_two_t_plus_one_voted_block(period, round, kind)
            .is_some()
        {
            return Ok(());
        }
        let outcome = runtime
            .verified_votes
            .insert_two_t_plus_one_voted_block(period, round, kind, block_hash, step);
        ensure!(
            outcome.round_found && outcome.inserted,
            "PBFT_SYNC_CERT_MAPPING_INSERT_FAILED"
        );
        Ok(())
    }

    /// Builds a canonical reward-reset stage from an exact cert identity.
    ///
    /// The request gate must be set, the native cert mapping must match period,
    /// round, step, and block hash, and every weighted payload must be retained.
    /// The returned stage contains no caller-selected delete keys. Validation
    /// and lock failures leave runtime and storage unchanged.
    pub fn prepare_reward_votes_reset_stage(
        &self,
        request: RewardVoteResetPrepareRequest,
    ) -> Result<PbftFinalizationStorageWriteStage> {
        let runtime = self.lock()?;
        runtime.prepare_reward_votes_reset_stage(request)
    }

    /// Applies and publishes one complete native reward-vote reset.
    ///
    /// The service holds its runtime mutex while deriving the canonical bundle,
    /// applying the Rust-owned storage reset, and publishing the generation-
    /// bound live cursor. Storage owns authoritative stale-row enumeration and
    /// its atomic batch. Rejected storage statuses do not publish the cursor;
    /// lock, storage, or post-commit invariant failures are returned as errors
    /// and remain restart-safe because durable cursor restoration is native.
    pub fn apply_reward_votes_reset(
        &self,
        request: RewardVoteResetApplyRequest,
    ) -> Result<PbftFinalizedPeriodApplyResult> {
        let mut runtime = self.lock()?;
        let reward_votes_bundle_rlp = runtime.reward_votes_reset_bundle(
            request.period,
            request.round,
            request.step,
            request.block_hash,
        )?;
        let storage_request = PbftRewardVotesResetStorageRequest {
            period: request.period,
            round: request.round,
            step: request.step,
            block_hash: request.block_hash,
            reward_votes_bundle_rlp,
        };
        let cursor = RewardVoteCursor {
            period: request.period,
            round: request.round,
            step: request.step,
            block_hash: request.block_hash,
        };
        runtime.ensure_reward_vote_cursor_monotonic(cursor)?;
        let storage_guard = self.storage.lock_extra_reward_votes()?;
        let result = apply_pbft_reward_votes_reset_storage_locked(
            &self.storage,
            &storage_guard,
            storage_request,
            request.sync,
        )?;
        if result.status.is_success() {
            let cursor_result = runtime.commit_reward_vote_cursor_locked(
                &self.storage,
                &storage_guard,
                cursor,
                result.reward_votes_reset_generation,
            )?;
            ensure!(
                cursor_result.status != RewardVoteCursorCommitStatus::Rejected,
                cursor_result.error_code
            );
        }
        Ok(result)
    }

    /// Publishes a cursor already committed by a broader finalization batch.
    ///
    /// Rust revalidates the active reset generation, exact cert mapping,
    /// retained canonical bundle, durable cursor bytes, and monotonicity while
    /// holding the service mutex. Exact replay is `AlreadyCurrent`; every
    /// rejected result leaves live state unchanged.
    pub fn commit_reward_vote_cursor(
        &self,
        request: RewardVoteCursorCommitRequest,
    ) -> Result<RewardVoteCursorCommitResult> {
        let mut runtime = self.lock()?;
        runtime.commit_reward_vote_cursor(&self.storage, request.cursor, request.reset_generation)
    }
}
