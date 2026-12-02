//! Owns access to the serialized vote runtime and vote persistence.

use super::*;

impl PbftVerifiedVotesService {
    /// Restores the service from durable storage in one constructor path.
    ///
    /// Inputs:
    /// - `storage`: shared durable handle for verified-vote columns.
    ///
    /// Outputs:
    /// - A cloneable service with restored runtime state and retained storage.
    ///
    /// Error behavior:
    /// - Storage and durability validation failures are returned as `anyhow::Error`.
    pub fn restore(storage: Arc<Storage>) -> Result<Self> {
        let runtime = PbftVoteAdmissionRuntime::restore_from_storage(storage.as_ref())?;
        Ok(Self {
            storage,
            runtime: Arc::new(Mutex::new(runtime)),
        })
    }

    /// Rebuilds a service from test-provided runtime state.
    ///
    /// This constructor is intentionally test-only and exists for focused,
    /// deterministic state injection without durability reads.
    #[cfg(test)]
    pub fn from_runtime(storage: Arc<Storage>, runtime: PbftVoteAdmissionRuntime) -> Self {
        Self {
            storage,
            runtime: Arc::new(Mutex::new(runtime)),
        }
    }

    /// Locks the single shared verified-vote runtime for a native operation.
    ///
    /// The returned guard exposes the restored admission runtime and serializes
    /// all state reads and mutations across service clones. Lock poisoning is
    /// returned as `PBFT_VERIFIED_VOTES_SERVICE_LOCK_POISONED`; callers must
    /// release the guard before invoking external executors.
    pub(crate) fn lock(&self) -> Result<PbftVerifiedVotesServiceGuard<'_>> {
        self.runtime
            .lock()
            .map_err(|_| anyhow!("PBFT_VERIFIED_VOTES_SERVICE_LOCK_POISONED"))
    }

    /// Borrows the durable storage retained by this service.
    ///
    /// The handle is the same instance used during restoration and remains
    /// valid for the service lifetime. It is temporarily exposed so adjacent
    /// atomic admission, cleanup, and finalization workflows can commit before
    /// publishing guarded memory changes.
    pub(crate) fn storage(&self) -> &Storage {
        self.storage.as_ref()
    }

    /// Loads locally generated weighted vote records from owned storage.
    ///
    /// Records are validated as payload-key-canonical weighted PBFT votes and
    /// only accepted when signatures are valid and embedded weight is positive.
    /// Rows are returned in storage-key order under the own-vote storage mutex;
    /// lock, enumeration, decoding, signature, and hash mismatches are errors.
    pub fn verified_votes_own_vote_records(&self) -> Result<Vec<PbftVoteStorageRecord>> {
        let _guard = self.storage.lock_own_verified_votes()?;
        self.storage
            .pbft()
            .own_verified_vote_records()?
            .into_iter()
            .map(|record| {
                validate_own_vote_storage_record(PbftVoteStorageRecord {
                    hash: record.vote_hash,
                    vote_rlp: record.vote_rlp,
                })
            })
            .collect()
    }

    /// Returns the in-memory verified-vote count from one runtime lock epoch.
    ///
    /// The result includes every retained vote hash. Runtime lock poison is
    /// returned as `PBFT_VERIFIED_VOTES_SERVICE_LOCK_POISONED`.
    pub fn verified_votes_size(&self) -> Result<u64> {
        Ok(self.lock()?.verified_votes().size())
    }

    /// Checks whether the supplied hash is already recorded in replay protection.
    ///
    /// The query is read under one runtime lock epoch and returns lock poison as
    /// an error without mutating replay state.
    pub fn verified_votes_replay_contains(&self, vote_hash: H256) -> Result<bool> {
        Ok(self.lock()?.replay_contains(vote_hash))
    }

    /// Inserts the supplied hash into replay protection.
    ///
    /// Returns `true` only for a new insertion and `false` for an existing hash;
    /// runtime lock poison is returned without mutation.
    pub fn verified_votes_replay_insert(&self, vote_hash: H256) -> Result<bool> {
        Ok(self.lock()?.replay_insert(vote_hash))
    }

    /// Calculates next-round advancement from stored next-vote `2t+1` mappings.
    ///
    /// `period` and `current_round` select the search window. `None` means no
    /// qualifying mapping; the complete read uses one runtime lock epoch.
    pub fn verified_votes_determine_new_round(
        &self,
        period: u64,
        current_round: u64,
    ) -> Result<Option<ConsensusDetermineNewRoundOutcome>> {
        Ok(self
            .lock()?
            .verified_votes()
            .determine_new_round(period, current_round))
    }

    /// Looks up one `2t+1` voted block marker for the supplied period/round.
    ///
    /// The typed `kind` selects the mapping family. `None` is an ordinary
    /// missing mapping; runtime lock poison is the only operational error.
    pub fn verified_votes_get_two_t_plus_one_voted_block(
        &self,
        period: u64,
        round: u64,
        kind: TwoTPlusOneVotedBlockType,
    ) -> Result<Option<VerifiedVotesTwoTPlusOneVotedBlock>> {
        Ok(self
            .lock()?
            .verified_votes()
            .get_two_t_plus_one_voted_block(period, round, kind)
            .map(|value| VerifiedVotesTwoTPlusOneVotedBlock {
                block_hash: value.hash,
                step: value.step,
            }))
    }

    /// Returns retained weighted payloads for one mapped `2t+1` voted block.
    ///
    /// `None` means the typed mapping is absent. A present mapping must resolve
    /// every ordered payload under the same lock epoch or the lookup fails.
    pub fn verified_votes_get_two_t_plus_one_voted_block_payloads(
        &self,
        period: u64,
        round: u64,
        kind: TwoTPlusOneVotedBlockType,
    ) -> Result<Option<VerifiedVotesTwoTPlusOneVotePayloads>> {
        let runtime = self.lock()?;
        let Some(voted_block) = runtime
            .verified_votes()
            .get_two_t_plus_one_voted_block(period, round, kind)
        else {
            return Ok(None);
        };
        let votes = runtime
            .two_t_plus_one_weighted_payloads(period, round, kind)?
            .ok_or(anyhow!("PBFT_VERIFIED_VOTES_TWO_T_PLUS_ONE_MISSING"))?
            .into_iter()
            .collect();
        Ok(Some(VerifiedVotesTwoTPlusOneVotePayloads {
            block_hash: voted_block.hash,
            step: voted_block.step,
            votes,
        }))
    }

    /// Persists one latest-round own verified vote through this service.
    ///
    /// `canonical_vote_rlp` is the signed, unweighted legacy vote encoding and
    /// `weight` is the authoritative nonzero sortition weight. Rust constructs
    /// the canonical weighted record, validates its signature, embedded weight,
    /// and derived hash, then commits it through the own-vote storage
    /// transaction. Malformed bytes, invalid signatures, and zero weight are
    /// `Err`; write failures use the stable rejected persistence result.
    pub fn verified_votes_save_own_verified_vote(
        &self,
        canonical_vote_rlp: &[u8],
        weight: u64,
    ) -> Result<PbftVotePersistenceResult> {
        let record = build_weighted_pbft_vote_payload(canonical_vote_rlp, weight)?;
        save_own_verified_vote(
            self.storage(),
            validate_own_vote_storage_record(PbftVoteStorageRecord {
                hash: record.hash,
                vote_rlp: record.vote_rlp,
            })?,
        )
    }

    /// Clears all latest-round own verified votes through this service.
    ///
    /// Enumeration and batch commit share the own-vote storage mutex. Lock or
    /// enumeration errors propagate; write failures use a rejected result.
    pub fn verified_votes_clear_own_verified_votes(&self) -> Result<PbftVotePersistenceResult> {
        clear_own_verified_votes(self.storage())
    }

    /// Persists generated vote-progress writes through this service.
    ///
    /// The optional extra-reward hash and 2t+1 coordinates identify payloads
    /// already retained by this runtime. Under one runtime guard, Rust resolves
    /// the reward record, validates the exact mapped block and step, builds the
    /// ordered canonical bundle, and commits both effects atomically. Missing
    /// payloads, mappings, or identity mismatches are `Err`; storage write
    /// failures remain typed rejected results. An empty request is a successful
    /// zero-write transaction.
    pub fn verified_votes_persist_pbft_vote_progress(
        &self,
        write: PbftVerifiedVoteProgressPersistenceWrite,
    ) -> Result<PbftVotePersistenceResult> {
        let runtime = self.lock()?;
        let extra_reward_vote = write
            .extra_reward_vote_hash
            .map(|vote_hash| {
                runtime
                    .weighted_payload(vote_hash)
                    .cloned()
                    .map(|record| PbftVoteStorageRecord {
                        hash: record.hash,
                        vote_rlp: record.vote_rlp,
                    })
                    .ok_or_else(|| anyhow!("PBFT_VOTE_PROGRESS_EXTRA_REWARD_PAYLOAD_MISSING"))
            })
            .transpose()?;
        let two_t_plus_one_bundle = write
            .two_t_plus_one_bundle
            .map(|bundle| {
                let mapping = runtime
                    .verified_votes()
                    .get_two_t_plus_one_voted_block(bundle.period, bundle.round, bundle.kind)
                    .ok_or_else(|| anyhow!("PBFT_VOTE_PROGRESS_TWO_T_PLUS_ONE_MAPPING_MISSING"))?;
                ensure!(
                    mapping.hash == bundle.block_hash && mapping.step == bundle.step,
                    "PBFT_VOTE_PROGRESS_TWO_T_PLUS_ONE_IDENTITY_MISMATCH"
                );
                let records = runtime
                    .two_t_plus_one_weighted_payloads(bundle.period, bundle.round, bundle.kind)?
                    .ok_or_else(|| anyhow!("PBFT_VOTE_PROGRESS_TWO_T_PLUS_ONE_MAPPING_MISSING"))?;
                Ok(PbftTwoTPlusOneVoteBundle {
                    kind: bundle.kind.into(),
                    period: bundle.period,
                    round: bundle.round,
                    step: bundle.step,
                    block_hash: bundle.block_hash,
                    votes_bundle_rlp: build_weighted_pbft_vote_bundle(&records)?,
                })
            })
            .transpose()?;
        persist_pbft_vote_progress(
            self.storage(),
            PbftVoteProgressPersistenceWrite {
                extra_reward_vote,
                two_t_plus_one_bundle,
            },
        )
    }

    /// Plans and applies one bounded verified-vote cleanup cycle.
    ///
    /// Votes strictly older than `pbft_period` are removed with their payloads
    /// under one runtime guard. Lock poison aborts without partial cleanup.
    pub fn verified_votes_cleanup_votes_by_period(&self, pbft_period: u64) -> Result<()> {
        self.lock()?.cleanup_votes_by_period(pbft_period);
        Ok(())
    }
}
