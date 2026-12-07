//! Validates and stages vote admission with rollback on failure.

use super::*;
use crate::network::service::measure_pbft_vote_stage;
use crate::pbft_vote_payload::build_pbft_vote_admission_payloads;

fn admission_persistence_write(
    outcome: &PbftVoteRuntimeAdmissionOutcome,
) -> Result<Option<PbftVoteProgressPersistenceWrite>> {
    let Some(execution) = outcome.execution.as_ref() else {
        return Ok(None);
    };
    let mut extra_reward_hash = None;
    let mut two_t_plus_one_identity = None;
    for intent in &execution.pipeline_step.progress_plan.intents {
        match intent {
            PbftVoteProgressIntent::PersistExtraRewardVote { vote_hash } => {
                ensure!(
                    extra_reward_hash.replace(*vote_hash).is_none(),
                    "duplicate extra-reward persistence intent"
                );
            }
            PbftVoteProgressIntent::PersistTwoTPlusOneVotes {
                kind,
                period,
                round,
                step,
                block_hash,
            } => {
                ensure!(
                    two_t_plus_one_identity
                        .replace((*kind, *period, *round, *step, *block_hash))
                        .is_none(),
                    "duplicate 2t+1 persistence intent"
                );
            }
            _ => {}
        }
    }
    if extra_reward_hash.is_none() && two_t_plus_one_identity.is_none() {
        return Ok(None);
    }
    let extra_reward_vote = extra_reward_hash
        .map(|expected_hash| {
            let vote = outcome
                .storage_vote
                .as_ref()
                .context("extra-reward persistence intent missing weighted vote")?;
            ensure!(
                vote.hash == expected_hash,
                "extra-reward persistence intent hash mismatch"
            );
            Ok(PbftVoteStorageRecord {
                hash: vote.hash,
                vote_rlp: vote.vote_rlp.clone(),
            })
        })
        .transpose()?;
    let two_t_plus_one_bundle = two_t_plus_one_identity
        .map(|(kind, period, round, step, block_hash)| {
            let bundle = outcome
                .two_t_plus_one_bundle
                .as_ref()
                .context("2t+1 persistence intent missing weighted bundle")?;
            ensure!(
                bundle.kind == kind
                    && bundle.period == period
                    && bundle.round == round
                    && bundle.step == step
                    && bundle.block_hash == block_hash,
                "2t+1 persistence intent identity mismatch"
            );
            Ok(PbftTwoTPlusOneVoteBundle {
                kind: bundle.kind.into(),
                period: bundle.period,
                round: bundle.round,
                step: bundle.step,
                block_hash: bundle.block_hash,
                votes_bundle_rlp: bundle.votes_bundle_rlp.clone(),
            })
        })
        .transpose()?;
    Ok(Some(PbftVoteProgressPersistenceWrite {
        extra_reward_vote,
        two_t_plus_one_bundle,
    }))
}

trait RuntimePrecheckExt {
    fn should_insert(&self) -> bool;
}

impl RuntimePrecheckExt for PbftVoteAdmissionPrecheck {
    fn should_insert(&self) -> bool {
        self.pipeline_step.as_ref().is_some_and(|step| {
            step.progress_plan.status
                == crate::pbft_vote_progress::PbftVoteProgressStatus::PendingVerifiedVoteInsert
        })
    }
}

impl PbftVoteAdmissionRuntime {
    fn admission_checkpoint(
        &self,
        validation: &PbftCanonicalVoteValidation,
    ) -> PbftVoteAdmissionCheckpoint {
        PbftVoteAdmissionCheckpoint {
            replay: validation
                .mark_validated_replay
                .then(|| self.replay_cache.checkpoint_insert(validation.vote_hash)),
            vote: self.verified_votes.checkpoint_vote(validation.into()),
            vote_hash: validation.vote_hash,
            previous_payload: self.payloads.get(&validation.vote_hash).cloned(),
        }
    }

    fn restore_admission_checkpoint(&mut self, checkpoint: PbftVoteAdmissionCheckpoint) {
        if let Some(replay) = checkpoint.replay {
            self.replay_cache.restore_insert(replay);
        }
        self.verified_votes.restore_vote(checkpoint.vote);
        if let Some(payload) = checkpoint.previous_payload {
            self.payloads.insert(checkpoint.vote_hash, payload);
        } else {
            self.payloads.remove(&checkpoint.vote_hash);
        }
    }

    /// Admits and durably publishes one vote as a single runtime transaction.
    ///
    /// The runtime checkpoints only the replay insertion/eviction delta, the
    /// affected index entries, and the previous payload for this hash. It then
    /// executes normal admission, derives one existing vote-progress batch, and
    /// invokes `persist` only when durable effects exist. Applied and no-write
    /// transitions remain published. Rejected or operationally failed
    /// persistence restores the exact checkpoint and returns a typed rejected
    /// publication with no downstream effects authorized.
    ///
    /// The generic closure keeps failure injection stack-allocated for tests;
    /// no trait object or full-runtime clone is used.
    pub fn admit_validated_vote_transactional<F>(
        &mut self,
        canonical_vote_rlp: &[u8],
        validation: &PbftCanonicalVoteValidation,
        flags: PbftVoteEventFactFlags,
        context: PbftVoteProgressContext,
        persist: F,
    ) -> Result<PbftVoteAdmissionTransactionResult>
    where
        F: FnOnce(PbftVoteProgressPersistenceWrite) -> Result<PbftVotePersistenceResult>,
    {
        self.admit_validated_vote_transactional_with_payload(
            validation,
            flags,
            context,
            |weight| build_pbft_vote_admission_payloads(canonical_vote_rlp, weight),
            persist,
        )
    }

    pub(crate) fn admit_validated_vote_transactional_with_payload<F>(
        &mut self,
        validation: &PbftCanonicalVoteValidation,
        flags: PbftVoteEventFactFlags,
        context: PbftVoteProgressContext,
        build_payloads: impl FnOnce(u64) -> Result<(PbftVotePayloadRecord, PbftVotePayloadRecord)>,
        persist: F,
    ) -> Result<PbftVoteAdmissionTransactionResult>
    where
        F: FnOnce(PbftVoteProgressPersistenceWrite) -> Result<PbftVotePersistenceResult>,
    {
        self.admit_validated_vote_transactional_inner(
            validation,
            flags,
            context,
            None,
            build_payloads,
            |progress, own_vote| {
                debug_assert!(own_vote.is_none());
                persist(progress)
            },
        )
    }

    /// Admits a locally generated vote and durably publishes its own-vote row.
    ///
    /// The weighted own-vote record is staged only when admission inserts the
    /// vote. It shares one persistence callback and commit with any progress
    /// rows. Rejection restores replay, verified-vote, and retained-payload
    /// state before returning a non-published transaction result.
    pub fn admit_validated_local_vote_transactional<F>(
        &mut self,
        canonical_vote_rlp: &[u8],
        validation: &PbftCanonicalVoteValidation,
        flags: PbftVoteEventFactFlags,
        context: PbftVoteProgressContext,
        own_vote: PbftVoteStorageRecord,
        persist: F,
    ) -> Result<PbftVoteAdmissionTransactionResult>
    where
        F: FnOnce(PbftLocalVotePersistenceWrite) -> Result<PbftVotePersistenceResult>,
    {
        self.admit_validated_vote_transactional_inner(
            validation,
            flags,
            context,
            Some(own_vote),
            |weight| build_pbft_vote_admission_payloads(canonical_vote_rlp, weight),
            |progress, own_vote| {
                let Some(own_vote) = own_vote else {
                    return Ok(PbftVotePersistenceResult {
                        status: PbftVotePersistenceStatus::Rejected,
                        applied_writes: 0,
                        error_code: "PBFT_LOCAL_VOTE_ADMISSION_OWN_VOTE_NOT_INSERTED".to_owned(),
                    });
                };
                persist(PbftLocalVotePersistenceWrite { own_vote, progress })
            },
        )
    }

    fn admit_validated_vote_transactional_inner<F>(
        &mut self,
        validation: &PbftCanonicalVoteValidation,
        flags: PbftVoteEventFactFlags,
        context: PbftVoteProgressContext,
        own_vote: Option<PbftVoteStorageRecord>,
        build_payloads: impl FnOnce(u64) -> Result<(PbftVotePayloadRecord, PbftVotePayloadRecord)>,
        persist: F,
    ) -> Result<PbftVoteAdmissionTransactionResult>
    where
        F: FnOnce(
            PbftVoteProgressPersistenceWrite,
            Option<PbftVoteStorageRecord>,
        ) -> Result<PbftVotePersistenceResult>,
    {
        let checkpoint = self.admission_checkpoint(validation);
        let outcome = match self.admit_validated_vote_with_payload(
            validation,
            flags,
            context,
            build_payloads,
        ) {
            Ok(outcome) => outcome,
            Err(error) => {
                self.restore_admission_checkpoint(checkpoint);
                return Err(error);
            }
        };
        let write = match admission_persistence_write(&outcome) {
            Ok(write) => write,
            Err(_) => {
                self.restore_admission_checkpoint(checkpoint);
                return Ok(PbftVoteAdmissionTransactionResult {
                    outcome,
                    persistence_required: true,
                    persistence_status: PbftVoteAdmissionPersistenceStatus::Rejected,
                    persistence_applied_writes: 0,
                    transition_published: false,
                    persistence_error_code: "PBFT_VOTE_ADMISSION_INVALID_PERSISTENCE_PLAN"
                        .to_owned(),
                });
            }
        };
        let own_vote =
            own_vote.filter(|_| outcome.add_outcome.as_ref().is_some_and(|add| add.inserted));
        if write.is_none() && own_vote.is_none() {
            return Ok(PbftVoteAdmissionTransactionResult {
                outcome,
                persistence_required: false,
                persistence_status: PbftVoteAdmissionPersistenceStatus::NotRequired,
                persistence_applied_writes: 0,
                transition_published: true,
                persistence_error_code: String::new(),
            });
        }
        match persist(write.unwrap_or_default(), own_vote) {
            Ok(result) if result.status == PbftVotePersistenceStatus::Applied => {
                Ok(PbftVoteAdmissionTransactionResult {
                    outcome,
                    persistence_required: true,
                    persistence_status: PbftVoteAdmissionPersistenceStatus::Applied,
                    persistence_applied_writes: result.applied_writes,
                    transition_published: true,
                    persistence_error_code: result.error_code,
                })
            }
            Ok(result) => {
                self.restore_admission_checkpoint(checkpoint);
                Ok(PbftVoteAdmissionTransactionResult {
                    outcome,
                    persistence_required: true,
                    persistence_status: PbftVoteAdmissionPersistenceStatus::Rejected,
                    persistence_applied_writes: 0,
                    transition_published: false,
                    persistence_error_code: result.error_code,
                })
            }
            Err(_) => {
                self.restore_admission_checkpoint(checkpoint);
                Ok(PbftVoteAdmissionTransactionResult {
                    outcome,
                    persistence_required: true,
                    persistence_status: PbftVoteAdmissionPersistenceStatus::Rejected,
                    persistence_applied_writes: 0,
                    transition_published: false,
                    persistence_error_code: "PBFT_VOTE_PERSIST_STORAGE_OR_LOCK_FAILURE".to_owned(),
                })
            }
        }
    }

    /// Admits one validation-backed canonical PBFT vote into Rust-owned state.
    ///
    /// Inputs:
    /// - `canonical_vote_rlp`: legacy signed vote bytes supplied by the
    ///   boundary.
    /// - `validation`: accepted or rejected validation output for the same
    ///   canonical vote bytes.
    /// - `flags`: ingress/reward flags used by the vote-progress planner.
    /// - `context`: scalar PBFT vote-progress context, including optional
    ///   threshold and slashing enablement.
    ///
    /// Outputs:
    /// - Precheck/execution plans matching the existing session contract.
    /// - Rust-owned storage and slashing payloads for any requested side
    ///   effects.
    ///
    /// Edge behavior:
    /// - Rejected validation returns the terminal precheck without mutating
    ///   verified-vote state or payload sidecars.
    /// - Duplicate-voter conflicts do not insert the incoming vote, but still
    ///   return incoming and existing slashing payloads when available.
    /// - Missing retained payloads for a Rust-selected 2t+1 bundle or conflict
    ///   are hard errors because that indicates runtime state corruption.
    pub fn admit_validated_vote(
        &mut self,
        canonical_vote_rlp: &[u8],
        validation: &PbftCanonicalVoteValidation,
        flags: PbftVoteEventFactFlags,
        context: PbftVoteProgressContext,
    ) -> Result<PbftVoteRuntimeAdmissionOutcome> {
        self.admit_validated_vote_with_payload(validation, flags, context, |weight| {
            build_pbft_vote_admission_payloads(canonical_vote_rlp, weight)
        })
    }

    fn admit_validated_vote_with_payload(
        &mut self,
        validation: &PbftCanonicalVoteValidation,
        mut flags: PbftVoteEventFactFlags,
        context: PbftVoteProgressContext,
        build_payloads: impl FnOnce(u64) -> Result<(PbftVotePayloadRecord, PbftVotePayloadRecord)>,
    ) -> Result<PbftVoteRuntimeAdmissionOutcome> {
        flags.valid_stale_reward_vote = validation.period < context.current_period
            && validation.vote_type == rustaxa_pbft_voting::PbftVoteType::Cert
            && self.reward_vote_cursor.is_some_and(|cursor| {
                validation.period == cursor.period
                    && validation.block_hash == cursor.block_hash
                    && validation.round <= cursor.round.saturating_add(100)
            });
        let mut session = PbftVoteAdmissionSession::from_validation(validation, flags, context);
        let precheck = session.precheck();
        let replay = self.record_validation_replay(validation);
        if !precheck.should_insert() {
            return Ok(PbftVoteRuntimeAdmissionOutcome {
                precheck,
                replay,
                execution: None,
                add_outcome: None,
                storage_vote: None,
                two_t_plus_one_bundle: None,
                slashing_payloads: None,
            });
        }

        let fact = precheck.progress_fact.ok_or_else(|| {
            anyhow!("PBFT vote runtime precheck requested insert without progress fact")
        })?;
        let (storage_vote, slashing_vote) =
            measure_pbft_vote_stage!(BuildAdmissionPayloads, build_payloads(fact.weight))?;
        if storage_vote.hash != fact.identity.vote_hash {
            return Err(anyhow!(
                "PBFT vote runtime payload hash mismatches progress fact"
            ));
        }

        let vote = VerifiedVote::new(
            fact.identity.vote_hash,
            fact.identity.block_hash,
            fact.identity.voter,
            fact.identity.period,
            fact.identity.round,
            fact.identity.step,
            fact.vote_type,
            fact.weight,
        )?;
        let add_outcome = self
            .verified_votes
            .add_verified_vote(vote, context.two_t_plus_one_threshold)?;

        let execution = session.report_verified_vote_add(add_outcome);
        let (retained_storage_vote, slashing_payloads) = if add_outcome.inserted {
            self.payloads.insert(
                fact.identity.vote_hash,
                PbftVoteRuntimePayload {
                    slashing: slashing_vote,
                    weighted: storage_vote.clone(),
                },
            );
            (Some(storage_vote), None)
        } else if let Some(hash) = add_outcome.conflicting_vote_hash {
            let conflicting = self.slashing_payload(hash).cloned().ok_or_else(|| {
                anyhow!("PBFT vote runtime missing slashing payload for conflicting vote {hash:#x}")
            })?;
            (
                None,
                Some(PbftVoteRuntimeSlashingPayloads {
                    incoming: slashing_vote,
                    conflicting,
                }),
            )
        } else {
            (None, None)
        };

        let two_t_plus_one_bundle = if execution
            .pipeline_step
            .progress_plan
            .threshold_decision
            .is_some_and(|decision| {
                decision
                    .two_t_plus_one_insert_outcome
                    .is_some_and(|outcome| outcome.inserted)
            }) {
            let decision = execution
                .pipeline_step
                .progress_plan
                .threshold_decision
                .expect("checked above");
            let kind = decision
                .two_t_plus_one_kind
                .ok_or_else(|| anyhow!("PBFT vote runtime threshold inserted without kind"))?;
            let vote_hashes = self
                .verified_votes
                .get_two_t_plus_one_voted_block_vote_hashes(
                    fact.identity.period,
                    fact.identity.round,
                    kind,
                );
            let mut records = Vec::with_capacity(vote_hashes.len());
            for vote_hash in vote_hashes {
                records.push(self.weighted_payload(vote_hash).cloned().ok_or_else(|| {
                    anyhow!(
                        "PBFT vote runtime missing weighted payload for 2t+1 vote {vote_hash:#x}"
                    )
                })?);
            }
            Some(PbftVoteRuntimeBundle {
                kind,
                period: fact.identity.period,
                round: fact.identity.round,
                step: fact.identity.step,
                block_hash: fact.identity.block_hash,
                votes_count: records.len(),
                votes_bundle_rlp: build_weighted_pbft_vote_bundle(&records)?,
            })
        } else {
            None
        };

        Ok(PbftVoteRuntimeAdmissionOutcome {
            precheck,
            replay,
            execution: Some(execution),
            add_outcome: Some(add_outcome),
            storage_vote: retained_storage_vote,
            two_t_plus_one_bundle,
            slashing_payloads,
        })
    }

    /// Returns the vote bucket for a successfully inserted vote.
    ///
    /// This helper is used by the temporary C++ sidecar facade to reconstruct
    /// legacy `VotesWithWeight` objects from Rust metadata while the public C++
    /// API still returns live `PbftVote` pointers.
    #[must_use]
    pub fn inserted_votes_with_weight(&self, vote: &VerifiedVote) -> Option<VotesWithWeight> {
        self.verified_votes
            .votes_with_weight(vote.period, vote.round, vote.step, vote.block_hash)
    }
}
