//! Applies consensus phase, step, and round transitions under the manager lock.

use super::*;

/// Native result of one planned, durably committed PBFT lifecycle transition.
///
/// `status` and `snapshot` describe the authoritative native commit. The
/// Boolean fields are external executor effects that C++ may apply only when
/// `status` is `Applied`; rejected outcomes clear every effect and preserve the
/// pre-transition snapshot. Planning, own-vote cleanup, storage commit, and
/// runtime publication occur under the manager serialization domain. Storage
/// failures return an error before runtime publication.
pub struct PbftManagerLifecycleTransitionOutcome {
    /// Durable commit status; rejected outcomes publish no runtime mutation.
    pub status: PbftManagerTransitionStorageStatus,
    /// Authoritative manager snapshot after acceptance or before rejection.
    pub snapshot: PbftManagerRuntimeSnapshot,
    /// Drop the matching live C++ cert-voted block sidecar.
    pub remove_cert_voted_sidecar: bool,
    /// Clear live C++ broadcasted-vote sidecars.
    pub clear_broadcasted_vote_sidecars: bool,
    /// Reset the external current-round timer.
    pub reset_current_round_timer: bool,
    /// Reset the external second-finish polling timer.
    pub reset_second_finish_timer: bool,
    /// Emit temporary certify-step compatibility diagnostics.
    pub print_cert_step_info: bool,
    /// Emit temporary second-finish compatibility diagnostics.
    pub print_second_finish_step_info: bool,
    /// Run the delayed executed-block external follow-up.
    pub reset_executed_block_follow_up: bool,
    /// Stable rejection detail; empty after an applied transition.
    pub error_code: String,
}

/// Native lifecycle command completed by the application-owned PBFT service.
///
/// Each variant names one deterministic cursor transition. The enum is a
/// native application contract rather than a manager-session or CXX carrier;
/// callers select the command through the corresponding task-oriented
/// [`PbftService`] method and cannot supply transition facts directly.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftLifecycleAction {
    /// Reset period/round consensus state to a selected higher round.
    ResetConsensus,
    /// Advance value proposal to filtering.
    TransitionToFilter,
    /// Advance filtering to certification.
    TransitionToCertify,
    /// Advance certification to first finish.
    TransitionToFinish,
    /// Advance first finish to finish polling.
    TransitionToFinishPolling,
    /// Loop finish polling back to first finish.
    LoopBackFinish,
    /// Extend the certification polling deadline without moving the cursor.
    DelayCertifyPoll,
    /// Extend the finish polling deadline without moving the cursor.
    DelayFinishPoll,
}

/// Durable publication status of one application-owned lifecycle action.
///
/// Rejection is deterministic and preserves the complete pre-action native
/// cursor. Operational storage failures are returned as [`anyhow::Error`]
/// instead of being collapsed into this status.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftLifecycleActionStatus {
    /// Storage commit and native cursor publication both completed.
    Applied,
    /// Deterministic validation rejected the action without mutation.
    Rejected,
}

/// Typed result of one application-owned PBFT lifecycle action.
///
/// The cursor fields are sampled from the same manager serialization epoch as
/// durable commit and runtime publication. This result intentionally excludes
/// legacy sidecar, timer, logging, transport, signing, and EVM effects: the
/// native daemon may use only the status and authoritative cursor to advance
/// its own action session.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftLifecycleActionOutcome {
    /// Application lifecycle action that produced this result.
    pub action: PbftLifecycleAction,
    /// Durable publication result.
    pub status: PbftLifecycleActionStatus,
    /// Authoritative native period after application or rejection.
    pub period: u64,
    /// Authoritative native round after application or rejection.
    pub round: u64,
    /// Authoritative native step after application or rejection.
    pub step: u64,
    /// Stable rejection detail; empty after successful application.
    pub error_code: String,
}

/// Native result of deriving a higher PBFT round from verified votes.
///
/// `NoAdvance` is ordinary protocol no-progress. `AdvanceTo` preserves the
/// exact native 2t+1 marker provenance so tests and future runtime policy can
/// inspect the decision without materializing votes or consulting a host.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftRoundAdvanceActionOutcome {
    /// No qualifying verified-vote 2t+1 marker exists.
    NoAdvance,
    /// Advance to the round and retain the source-marker provenance.
    AdvanceTo(DetermineNewRoundOutcome),
}

/// Native result of a manager storage write that reports rejection as data.
///
/// The snapshot is captured under the same manager lock as the durable write.
/// Applied outcomes publish runtime state only after storage succeeds;
/// rejected outcomes preserve the previous snapshot and carry a stable error.
pub struct PbftManagerRuntimeStorageApplyOutcome {
    /// Durable write status.
    pub status: PbftManagerTransitionStorageStatus,
    /// Number of accepted manager storage writes.
    pub applied_writes: u64,
    /// Authoritative post-apply or preserved pre-rejection snapshot.
    pub snapshot: PbftManagerRuntimeSnapshot,
    /// Stable rejection detail; empty after success.
    pub error_code: String,
}

impl PbftService {
    /// Durably clears the delayed executed-block status and then publishes it.
    ///
    /// Storage rejection is returned as a rejected typed outcome because the
    /// retained C++ follow-up treats it as an executor result. The previous
    /// snapshot is preserved and no runtime state is published on failure.
    pub fn apply_executed_block_reset(&self) -> PbftManagerRuntimeStorageApplyOutcome {
        let mut manager = self.manager_state();
        if apply_executed_block_reset_storage(manager.storage.as_ref()).is_err() {
            return PbftManagerRuntimeStorageApplyOutcome {
                status: PbftManagerTransitionStorageStatus::Rejected,
                applied_writes: 0,
                snapshot: manager.state.snapshot(),
                error_code: "PBFT_MANAGER_EXECUTED_BLOCK_RESET_WRITE_FAILURE".to_owned(),
            };
        }
        manager.state.apply_committed_executed_block_reset();
        PbftManagerRuntimeStorageApplyOutcome {
            status: PbftManagerTransitionStorageStatus::Applied,
            applied_writes: 1,
            snapshot: manager.state.snapshot(),
            error_code: String::new(),
        }
    }

    /// Persists and publishes one supported next-voted manager status.
    ///
    /// Unsupported status ids or storage errors return before runtime
    /// publication, preserving the previous snapshot.
    pub fn apply_next_voted_status(&self, status: u8) -> Result<PbftManagerRuntimeSnapshot> {
        let mut manager = self.manager_state();
        apply_next_voted_status_storage(manager.storage.as_ref(), status)?;
        manager.state.apply_committed_next_voted_status(status);
        Ok(manager.state.snapshot())
    }

    /// Persists and publishes one supported manager round/step cursor field.
    ///
    /// Unsupported fields or storage errors return before runtime publication;
    /// dynamic-lambda storage remains owned by finalization.
    pub fn apply_cursor_field(&self, field: u8, value: u32) -> Result<PbftManagerRuntimeSnapshot> {
        let mut manager = self.manager_state();
        apply_pbft_manager_cursor_field_storage(manager.storage.as_ref(), field, value)?;
        manager.state.apply_committed_cursor_field(field, value);
        Ok(manager.state.snapshot())
    }

    fn rejected_lifecycle_transition(
        snapshot: PbftManagerRuntimeSnapshot,
        error_code: String,
    ) -> PbftManagerLifecycleTransitionOutcome {
        PbftManagerLifecycleTransitionOutcome {
            status: PbftManagerTransitionStorageStatus::Rejected,
            snapshot,
            remove_cert_voted_sidecar: false,
            clear_broadcasted_vote_sidecars: false,
            reset_current_round_timer: false,
            reset_second_finish_timer: false,
            print_cert_step_info: false,
            print_second_finish_step_info: false,
            reset_executed_block_follow_up: false,
            error_code,
        }
    }

    fn execute_lifecycle_transition_locked(
        manager: &mut PbftManagerGuard<'_>,
        request: PbftManagerLifecycleTransitionRequest,
    ) -> Result<PbftManagerLifecycleTransitionOutcome> {
        let plan = manager.state.plan_lifecycle_transition(request);
        if plan.status != PbftManagerTransitionStatus::Ready {
            return Ok(Self::rejected_lifecycle_transition(
                manager.state.snapshot(),
                plan.error_code,
            ));
        }

        let own_votes_guard = if plan.clear_own_votes {
            Some(manager.storage.lock_own_verified_votes()?)
        } else {
            None
        };
        let own_vote_hashes = if own_votes_guard.is_some() {
            manager.storage.pbft().own_verified_vote_hashes()?
        } else {
            Vec::new()
        };
        let storage_result = apply_pbft_manager_transition_storage(
            manager.storage.as_ref(),
            &plan,
            &own_vote_hashes,
            false,
        )?;
        drop(own_votes_guard);
        if storage_result.status != PbftManagerTransitionStorageStatus::Applied {
            return Ok(Self::rejected_lifecycle_transition(
                manager.state.snapshot(),
                storage_result.error_code,
            ));
        }

        manager.state.apply_committed_transition(&plan);
        manager
            .state
            .record_committed_reset(request.target_period, &plan);
        Ok(PbftManagerLifecycleTransitionOutcome {
            status: PbftManagerTransitionStorageStatus::Applied,
            snapshot: manager.state.snapshot(),
            remove_cert_voted_sidecar: plan.remove_cert_voted_block,
            clear_broadcasted_vote_sidecars: plan.clear_broadcasted_votes,
            reset_current_round_timer: plan.reset_current_round_start,
            reset_second_finish_timer: plan.reset_second_finish_start,
            print_cert_step_info: plan.print_cert_step_info,
            print_second_finish_step_info: plan.print_second_finish_step_info,
            reset_executed_block_follow_up: plan.reset_executed_block_status,
            error_code: String::new(),
        })
    }

    /// Plans, persists, and publishes one PBFT lifecycle transition.
    ///
    /// Invalid transition facts return a rejected outcome without storage or
    /// runtime mutation. Ready transitions lock the own-vote family when
    /// required, commit all manager/status/vote writes, then publish the native
    /// cursor and reset provenance. Operational storage errors propagate before
    /// publication. Returned effect flags are the only remaining C++ executor
    /// work and are populated only after a successful native commit.
    pub fn execute_lifecycle_transition(
        &self,
        request: PbftManagerLifecycleTransitionRequest,
    ) -> Result<PbftManagerLifecycleTransitionOutcome> {
        let mut manager = self.manager_state();
        Self::execute_lifecycle_transition_locked(&mut manager, request)
    }

    /// Derives a higher round solely from the native verified-vote index.
    ///
    /// The manager cursor is sampled first and is never mutated by this query.
    /// Missing qualifying 2t+1 next-vote markers return `NoAdvance`; lock
    /// failures propagate without producing a partial decision.
    pub fn try_advance_round(&self) -> Result<PbftRoundAdvanceActionOutcome> {
        let snapshot = self.manager_snapshot();
        Ok(self
            .verified_votes()
            .verified_votes_determine_new_round(snapshot.period, snapshot.round)?
            .map(PbftRoundAdvanceActionOutcome::AdvanceTo)
            .unwrap_or(PbftRoundAdvanceActionOutcome::NoAdvance))
    }

    fn execute_native_lifecycle_action(
        &self,
        action: PbftLifecycleAction,
        kind: crate::pbft::manager::PbftManagerTransitionKind,
        target_round: Option<u64>,
    ) -> Result<PbftLifecycleActionOutcome> {
        // Verified-vote state is locked before manager state, matching the
        // sibling lock order used by period cleanup and finalization. Holding
        // both guards makes network-step derivation, durable commit, and cursor
        // publication one coherent native application operation.
        let verified_votes = self.verified_votes().lock()?;
        let mut manager = self.manager_state();
        let snapshot = manager.state.snapshot();
        let target_round = target_round.unwrap_or(snapshot.round);

        let base_request = PbftManagerLifecycleTransitionRequest {
            kind,
            target_period: snapshot.period,
            target_round,
            has_network_next_voting_step: false,
            network_next_voting_step: 0,
        };
        let probe = manager.state.plan_lifecycle_transition(base_request);
        let request =
            if probe.error_code == "PBFT_MANAGER_TRANSITION_NETWORK_STEP_PRESENCE_MISMATCH" {
                PbftManagerLifecycleTransitionRequest {
                    has_network_next_voting_step: true,
                    network_next_voting_step: verified_votes
                        .verified_votes()
                        .network_t_plus_one_step(snapshot.period, snapshot.round)
                        .unwrap_or_default(),
                    ..base_request
                }
            } else {
                base_request
            };

        let outcome = Self::execute_lifecycle_transition_locked(&mut manager, request)?;
        Ok(PbftLifecycleActionOutcome {
            action,
            status: if outcome.status == PbftManagerTransitionStorageStatus::Applied {
                PbftLifecycleActionStatus::Applied
            } else {
                PbftLifecycleActionStatus::Rejected
            },
            period: outcome.snapshot.period,
            round: outcome.snapshot.round,
            step: outcome.snapshot.step,
            error_code: outcome.error_code,
        })
    }

    /// Resets consensus to `target_round` using only native cursor, policy,
    /// verified-vote, and storage state.
    pub fn reset_consensus(&self, target_round: u64) -> Result<PbftLifecycleActionOutcome> {
        self.execute_native_lifecycle_action(
            PbftLifecycleAction::ResetConsensus,
            crate::pbft::manager::PbftManagerTransitionKind::ResetConsensus,
            Some(target_round),
        )
    }

    pub(super) fn reset_consensus_for_period(
        &self,
        target_period: u64,
        target_round: u64,
    ) -> Result<PbftLifecycleActionOutcome> {
        let verified_votes = self.verified_votes().lock()?;
        let mut manager = self.manager_state();
        let base_request = PbftManagerLifecycleTransitionRequest {
            kind: crate::pbft::manager::PbftManagerTransitionKind::ResetConsensus,
            target_period,
            target_round,
            has_network_next_voting_step: false,
            network_next_voting_step: 0,
        };
        let probe = manager.state.plan_lifecycle_transition(base_request);
        let request =
            if probe.error_code == "PBFT_MANAGER_TRANSITION_NETWORK_STEP_PRESENCE_MISMATCH" {
                PbftManagerLifecycleTransitionRequest {
                    has_network_next_voting_step: true,
                    network_next_voting_step: verified_votes
                        .verified_votes()
                        .network_t_plus_one_step(target_period, target_round)
                        .unwrap_or_default(),
                    ..base_request
                }
            } else {
                base_request
            };
        let outcome = Self::execute_lifecycle_transition_locked(&mut manager, request)?;
        Ok(PbftLifecycleActionOutcome {
            action: PbftLifecycleAction::ResetConsensus,
            status: if outcome.status == PbftManagerTransitionStorageStatus::Applied {
                PbftLifecycleActionStatus::Applied
            } else {
                PbftLifecycleActionStatus::Rejected
            },
            period: outcome.snapshot.period,
            round: outcome.snapshot.round,
            step: outcome.snapshot.step,
            error_code: outcome.error_code,
        })
    }

    /// Commits the value-proposal to filter cursor transition.
    pub fn transition_to_filter(&self) -> Result<PbftLifecycleActionOutcome> {
        self.execute_native_lifecycle_action(
            PbftLifecycleAction::TransitionToFilter,
            crate::pbft::manager::PbftManagerTransitionKind::ToFilter,
            None,
        )
    }

    /// Commits the filter to certify cursor transition.
    pub fn transition_to_certify(&self) -> Result<PbftLifecycleActionOutcome> {
        self.execute_native_lifecycle_action(
            PbftLifecycleAction::TransitionToCertify,
            crate::pbft::manager::PbftManagerTransitionKind::ToCertify,
            None,
        )
    }

    /// Commits the certify to first-finish cursor transition.
    pub fn transition_to_finish(&self) -> Result<PbftLifecycleActionOutcome> {
        self.execute_native_lifecycle_action(
            PbftLifecycleAction::TransitionToFinish,
            crate::pbft::manager::PbftManagerTransitionKind::ToFinish,
            None,
        )
    }

    /// Commits the first-finish to finish-polling cursor transition.
    pub fn transition_to_finish_polling(&self) -> Result<PbftLifecycleActionOutcome> {
        self.execute_native_lifecycle_action(
            PbftLifecycleAction::TransitionToFinishPolling,
            crate::pbft::manager::PbftManagerTransitionKind::ToFinishPolling,
            None,
        )
    }

    /// Commits the finish-polling loop-back to first finish.
    pub fn loop_back_finish(&self) -> Result<PbftLifecycleActionOutcome> {
        self.execute_native_lifecycle_action(
            PbftLifecycleAction::LoopBackFinish,
            crate::pbft::manager::PbftManagerTransitionKind::LoopBackFinish,
            None,
        )
    }

    /// Advances the certify polling deadline without changing phase or step.
    pub fn delay_certify_poll(&self) -> Result<PbftLifecycleActionOutcome> {
        self.execute_native_lifecycle_action(
            PbftLifecycleAction::DelayCertifyPoll,
            crate::pbft::manager::PbftManagerTransitionKind::DelayCertifyPoll,
            None,
        )
    }

    /// Advances the finish-polling deadline without changing phase or step.
    pub fn delay_finish_poll(&self) -> Result<PbftLifecycleActionOutcome> {
        self.execute_native_lifecycle_action(
            PbftLifecycleAction::DelayFinishPoll,
            crate::pbft::manager::PbftManagerTransitionKind::DelayFinishPoll,
            None,
        )
    }
}
