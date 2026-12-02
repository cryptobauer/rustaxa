//! Builds vote bundles from retained payloads in the verified index.

use super::*;

fn ensure_ordered_subsequence(
    planned_hashes: &[H256],
    requested_hashes: &[H256],
) -> Result<(), VerifiedVoteOptimizedBundleStatus> {
    let mut cursor = 0;
    for requested_hash in requested_hashes {
        let Some(relative_position) = planned_hashes[cursor..]
            .iter()
            .position(|planned_hash| planned_hash == requested_hash)
        else {
            if planned_hashes[..cursor].contains(requested_hash) {
                return Err(VerifiedVoteOptimizedBundleStatus::OrderMismatch);
            }
            return Err(VerifiedVoteOptimizedBundleStatus::HashNotInPlan);
        };
        cursor += relative_position + 1;
    }
    Ok(())
}

impl PbftVerifiedVotesService {
    /// Builds next-vote bundle egress plans with one lock epoch.
    ///
    /// `period` and `round` are preserved in both typed family plans, including
    /// missing mappings. Both plans observe one coherent runtime snapshot;
    /// retained-state or lock failures propagate.
    pub fn verified_votes_plan_next_votes_bundle_egress(
        &self,
        period: u64,
        round: u64,
    ) -> Result<PbftNextVotesBundleEgressPlan> {
        let runtime = self.lock()?;
        Ok(PbftNextVotesBundleEgressPlan {
            status: VerifiedVoteOptimizedBundleStatus::Ready,
            period,
            round,
            next_votes: self.verified_votes_optimized_bundle_plan_runtime(
                &runtime,
                period,
                round,
                TwoTPlusOneVotedBlockType::NextVotedBlock,
            )?,
            next_null_votes: self.verified_votes_optimized_bundle_plan_runtime(
                &runtime,
                period,
                round,
                TwoTPlusOneVotedBlockType::NextVotedNullBlock,
            )?,
        })
    }

    /// Builds an optimized votes bundle egress payload from runtime state.
    ///
    /// The request must match the typed mapping and contain an ordered non-empty
    /// hash subsequence. Protocol mismatches return typed statuses; runtime lock
    /// and retained-state invariant failures remain errors.
    pub fn verified_votes_build_optimized_votes_bundle_egress(
        &self,
        request: PbftOptimizedVoteBundleBuildRequest,
    ) -> Result<PbftOptimizedVoteBundleBuildResult> {
        if request.vote_hashes.is_empty() {
            return Ok(PbftOptimizedVoteBundleBuildResult {
                status: VerifiedVoteOptimizedBundleStatus::EmptyRequest,
                vote_hashes: Vec::new(),
                votes_bundle_rlp: Vec::new(),
            });
        }

        let runtime = self.lock()?;
        self.verified_votes_build_optimized_votes_bundle_egress_runtime(&runtime, request)
    }

    /// Builds complete next and next-null bundle payloads with one lock epoch.
    ///
    /// The supplied coordinates select both families. Missing mappings are
    /// successful empty slots; all other non-ready build outcomes are retained
    /// state errors and no partial pair is returned.
    pub fn verified_votes_build_next_votes_bundle_egress(
        &self,
        period: u64,
        round: u64,
    ) -> Result<PbftNextVotesBundleEgressPayloads> {
        let runtime = self.lock()?;
        let next_votes_bundle_rlp = self.verified_votes_build_complete_bundle_runtime(
            &runtime,
            period,
            round,
            TwoTPlusOneVotedBlockType::NextVotedBlock,
        )?;
        let next_null_votes_bundle_rlp = self.verified_votes_build_complete_bundle_runtime(
            &runtime,
            period,
            round,
            TwoTPlusOneVotedBlockType::NextVotedNullBlock,
        )?;
        Ok(PbftNextVotesBundleEgressPayloads {
            next_votes_bundle_rlp,
            next_null_votes_bundle_rlp,
        })
    }

    fn verified_votes_build_complete_bundle_runtime(
        &self,
        runtime: &PbftVerifiedVotesServiceGuard<'_>,
        period: u64,
        round: u64,
        kind: TwoTPlusOneVotedBlockType,
    ) -> Result<Vec<u8>> {
        let Some(voted) = runtime
            .verified_votes()
            .get_two_t_plus_one_voted_block(period, round, kind)
        else {
            return Ok(Vec::new());
        };
        let result = self.verified_votes_build_optimized_votes_bundle_egress_runtime(
            runtime,
            PbftOptimizedVoteBundleBuildRequest {
                kind,
                block_hash: voted.hash,
                period,
                round,
                step: voted.step,
                vote_hashes: runtime
                    .verified_votes()
                    .get_two_t_plus_one_voted_block_vote_hashes(period, round, kind),
            },
        )?;
        ensure!(
            result.status == VerifiedVoteOptimizedBundleStatus::Ready,
            "PBFT_NEXT_VOTES_BUNDLE_EGRESS_BUILD_FAILED: {}",
            result.status.legacy_error_code()
        );
        Ok(result.votes_bundle_rlp)
    }

    fn verified_votes_build_optimized_votes_bundle_egress_runtime(
        &self,
        runtime: &PbftVerifiedVotesServiceGuard<'_>,
        request: PbftOptimizedVoteBundleBuildRequest,
    ) -> Result<PbftOptimizedVoteBundleBuildResult> {
        let requested_hashes = request.vote_hashes;
        let Some(voted) = runtime.verified_votes().get_two_t_plus_one_voted_block(
            request.period,
            request.round,
            request.kind,
        ) else {
            return Ok(PbftOptimizedVoteBundleBuildResult {
                status: VerifiedVoteOptimizedBundleStatus::NotFound,
                vote_hashes: requested_hashes,
                votes_bundle_rlp: Vec::new(),
            });
        };

        if voted.hash != request.block_hash || voted.step != request.step {
            return Ok(PbftOptimizedVoteBundleBuildResult {
                status: VerifiedVoteOptimizedBundleStatus::MappingMismatch,
                vote_hashes: requested_hashes,
                votes_bundle_rlp: Vec::new(),
            });
        }

        let planned_hashes = runtime
            .verified_votes()
            .get_two_t_plus_one_voted_block_vote_hashes(
                request.period,
                request.round,
                request.kind,
            );
        if let Err(status) = ensure_ordered_subsequence(&planned_hashes, &requested_hashes) {
            return Ok(PbftOptimizedVoteBundleBuildResult {
                status,
                vote_hashes: requested_hashes,
                votes_bundle_rlp: Vec::new(),
            });
        }

        let mut records = Vec::with_capacity(requested_hashes.len());
        for vote_hash in &requested_hashes {
            let Some(record) = runtime.weighted_payload(*vote_hash).cloned() else {
                return Ok(PbftOptimizedVoteBundleBuildResult {
                    status: VerifiedVoteOptimizedBundleStatus::MissingPayload,
                    vote_hashes: requested_hashes,
                    votes_bundle_rlp: Vec::new(),
                });
            };
            records.push(record);
        }

        match build_optimized_pbft_vote_bundle(
            &records,
            voted.hash,
            request.period,
            request.round,
            voted.step,
        ) {
            Ok(bundle) => Ok(PbftOptimizedVoteBundleBuildResult {
                status: VerifiedVoteOptimizedBundleStatus::Ready,
                vote_hashes: bundle.vote_hashes,
                votes_bundle_rlp: bundle.bundle_rlp,
            }),
            Err(err) if err.to_string().contains("mismatches requested metadata") => {
                Ok(PbftOptimizedVoteBundleBuildResult {
                    status: VerifiedVoteOptimizedBundleStatus::PayloadMetadataMismatch,
                    vote_hashes: requested_hashes,
                    votes_bundle_rlp: Vec::new(),
                })
            }
            Err(_) => Ok(PbftOptimizedVoteBundleBuildResult {
                status: VerifiedVoteOptimizedBundleStatus::PayloadDecodeError,
                vote_hashes: requested_hashes,
                votes_bundle_rlp: Vec::new(),
            }),
        }
    }

    /// Returns deterministic verified-vote payload snapshots.
    ///
    /// Votes, round markers, and `2t+1` markers come from one runtime lock epoch.
    /// Missing weighted sidecars and lock poison fail the complete snapshot.
    pub fn verified_votes_state_snapshot(&self) -> Result<VerifiedVotesStateSnapshot> {
        let runtime = self.lock()?;
        let votes = runtime
            .verified_votes()
            .snapshot_votes()
            .into_iter()
            .map(|vote| {
                let weighted_vote = runtime
                    .weighted_payload(vote.vote_hash)
                    .cloned()
                    .ok_or_else(|| anyhow!("PBFT_VERIFIED_VOTES_MISSING_RETAINED_PAYLOAD"))?;
                Ok(VerifiedVoteStateSnapshotEntry {
                    vote,
                    weighted_vote,
                })
            })
            .collect::<Result<Vec<_>, anyhow::Error>>()?;

        Ok(VerifiedVotesStateSnapshot {
            votes,
            round_markers: runtime.verified_votes().snapshot_round_markers(),
            two_t_plus_one: runtime.verified_votes().snapshot_two_t_plus_one(),
        })
    }

    /// Returns one step's buckets of retained payloads in deterministic order.
    ///
    /// `None` means the `(period, round, step)` bucket is absent. A present bucket
    /// must resolve every weighted payload under the same lock or the lookup fails.
    pub fn verified_votes_step_payloads(
        &self,
        period: u64,
        round: u64,
        step: u64,
    ) -> Result<Option<Vec<VerifiedStepVotePayloadEntry>>> {
        let runtime = self.lock()?;
        let Some(entries) = runtime.verified_votes().get_step_votes(period, round, step) else {
            return Ok(None);
        };

        let entries = entries
            .into_iter()
            .map(|entry| {
                let votes = entry
                    .vote_hashes
                    .into_iter()
                    .map(|vote_hash| {
                        runtime.weighted_payload(vote_hash).cloned().ok_or_else(|| {
                            anyhow!("PBFT_VERIFIED_VOTES_STEP_MISSING_RETAINED_PAYLOAD")
                        })
                    })
                    .collect::<Result<Vec<_>, anyhow::Error>>()?;
                Ok(VerifiedStepVotePayloadEntry {
                    block_hash: entry.block_hash,
                    total_weight: entry.total_weight,
                    votes,
                })
            })
            .collect::<Result<Vec<_>, anyhow::Error>>()?;
        Ok(Some(entries))
    }

    fn verified_votes_optimized_bundle_plan_runtime(
        &self,
        runtime: &PbftVerifiedVotesServiceGuard<'_>,
        period: u64,
        round: u64,
        kind: TwoTPlusOneVotedBlockType,
    ) -> Result<PbftOptimizedVoteBundlePlan> {
        let Some(voted) = runtime
            .verified_votes()
            .get_two_t_plus_one_voted_block(period, round, kind)
        else {
            return Ok(PbftOptimizedVoteBundlePlan {
                status: VerifiedVoteOptimizedBundleStatus::NotFound,
                kind,
                period,
                round,
                plan: None,
            });
        };

        Ok(PbftOptimizedVoteBundlePlan {
            status: VerifiedVoteOptimizedBundleStatus::Ready,
            kind,
            period,
            round,
            plan: Some(PbftOptimizedVoteBundlePlanEntry {
                block_hash: voted.hash,
                period,
                round,
                step: voted.step,
                vote_hashes: runtime
                    .verified_votes()
                    .get_two_t_plus_one_voted_block_vote_hashes(period, round, kind),
            }),
        })
    }
}
