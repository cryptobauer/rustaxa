//! Owns PBFT sync queue admission and its session transitions.

use super::*;

pub(super) fn apply_native_pbft_sync_queue_effects(
    runtime: &mut PbftManagerRuntimeState,
    step: &mut crate::pbft::sync::PbftSyncAdmissionSessionStep,
) {
    if step.plan.clear_sync_queue {
        runtime.period_data_queue.clear();
        step.plan.clear_sync_queue = false;
    }
}

pub(super) fn clear_terminal_pbft_sync_admission(
    runtime: &mut PbftManagerRuntimeState,
    step: &crate::pbft::sync::PbftSyncAdmissionSessionStep,
) {
    if step.complete || !step.can_continue {
        runtime.pbft_sync_admission_session = None;
    }
}

impl PbftManagerService {
    /// Starts a synced-period admission session under the manager lock.
    ///
    /// The supplied immutable candidate facts replace any stale admission
    /// cursor. Subsequent checks and reports must enter through the task
    /// methods below; callers never receive mutable session state.
    pub fn begin_pbft_sync_admission(&self, fact: crate::pbft::sync::PbftSyncAdmissionInitialFact) {
        let mut manager = self.lock();
        manager.pbft_sync_admission_generation = manager
            .pbft_sync_admission_generation
            .checked_add(1)
            .expect("PBFT sync admission generation exhausted");
        manager.pbft_sync_admission_session =
            Some(crate::pbft::sync::create_pbft_sync_admission_session(fact));
    }

    /// Captures one exact pending sync pillar-vote request under the manager lock.
    pub(crate) fn pbft_sync_admission_pillar_request(
        &self,
    ) -> Option<PbftSyncAdmissionPillarRequestIdentity> {
        let manager = self.lock();
        let (cursor, required_votes_period) =
            crate::pbft::sync::pbft_sync_admission_pillar_request(
                manager.pbft_sync_admission_session.as_ref()?,
            )?;
        Some(PbftSyncAdmissionPillarRequestIdentity {
            generation: manager.pbft_sync_admission_generation,
            cursor,
            required_votes_period,
        })
    }

    /// Reports a pillar-vote result only to the exact session that requested it.
    ///
    /// Generation, cursor, check, and required period are revalidated before
    /// mutation. Any stale replacement returns `None` and leaves the new
    /// admission cursor untouched.
    pub(crate) fn report_pbft_sync_admission_pillar_status_exact(
        &self,
        identity: PbftSyncAdmissionPillarRequestIdentity,
        status: crate::pbft::sync::PbftSyncFactStatus,
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        let mut runtime = self.lock();
        if runtime.pbft_sync_admission_generation != identity.generation {
            return None;
        }
        let current = crate::pbft::sync::pbft_sync_admission_pillar_request(
            runtime.pbft_sync_admission_session.as_ref()?,
        )?;
        if current != (identity.cursor, identity.required_votes_period) {
            return None;
        }
        let mut step = crate::pbft::sync::report_pbft_sync_admission_status(
            runtime.pbft_sync_admission_session.as_mut()?,
            identity.cursor,
            crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::ValidatePillarVotes,
            crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus::NotChecked,
            status,
        );
        apply_native_pbft_sync_queue_effects(&mut runtime, &mut step);
        clear_terminal_pbft_sync_admission(&mut runtime, &step);
        Some(step)
    }

    /// Returns the current synced-period admission step without advancing it.
    ///
    /// Terminal or failed steps consume the manager-owned session. `None`
    /// means no admission cursor is active.
    pub fn pbft_sync_admission_next(
        &self,
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        let mut runtime = self.lock();
        let mut step = runtime
            .pbft_sync_admission_session
            .as_ref()
            .map(crate::pbft::sync::next_pbft_sync_admission_session)?;
        apply_native_pbft_sync_queue_effects(&mut runtime, &mut step);
        clear_terminal_pbft_sync_admission(&mut runtime, &step);
        Some(step)
    }

    /// Reports one non-transaction synced-period validation result.
    ///
    /// Cursor/check mismatches become terminal contract errors and consume the
    /// session. `None` means no admission cursor is active.
    pub fn report_pbft_sync_admission_status(
        &self,
        cursor: u32,
        check: crate::pbft::sync::PbftSyncProcessRuntimeNextCheck,
        final_chain_status: crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus,
        fact_status: crate::pbft::sync::PbftSyncFactStatus,
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        let mut runtime = self.lock();
        let mut step = crate::pbft::sync::report_pbft_sync_admission_status(
            runtime.pbft_sync_admission_session.as_mut()?,
            cursor,
            check,
            final_chain_status,
            fact_status,
        );
        apply_native_pbft_sync_queue_effects(&mut runtime, &mut step);
        clear_terminal_pbft_sync_admission(&mut runtime, &step);
        Some(step)
    }

    /// Aborts and consumes the current synced-period admission cursor.
    ///
    /// The returned terminal step preserves the native abort diagnostic.
    /// `None` means no session was active.
    pub fn abort_pbft_sync_admission(
        &self,
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        let mut runtime = self.lock();
        let step = crate::pbft::sync::abort_pbft_sync_admission_session(
            runtime.pbft_sync_admission_session.as_mut()?,
        );
        runtime.pbft_sync_admission_session = None;
        Some(step)
    }
}
