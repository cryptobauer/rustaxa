//! Owns the runtime and state action cursors and rejects stale reports.

use super::*;

impl PbftService {
    /// Plans the manager's deadline sleep from one lock-consistent snapshot.
    pub fn plan_runtime_sleep_until_next_step(
        &self,
        round_elapsed_ms: i64,
    ) -> PbftManagerSleepPlan {
        plan_pbft_manager_runtime_sleep_until_next_step(
            &self.manager_state().state.snapshot(),
            round_elapsed_ms,
        )
    }

    /// Starts or replaces the native daemon-tick executor cursor when bootstrap is complete.
    ///
    /// The supplied facts are consumed under the manager lock. Calls made
    /// before bootstrap publication are ignored, preserving the live daemon's
    /// fail-closed startup contract.
    pub fn begin_runtime_session(&self, fact: PbftManagerRuntimeTickFact) {
        let _ = self.begin_owned_runtime_session(fact);
    }

    pub(crate) fn begin_owned_runtime_session(
        &self,
        fact: PbftManagerRuntimeTickFact,
    ) -> Result<OwnedRuntimeSession> {
        ensure!(self.readiness.is_ready(), "CONSENSUS_RUNTIME_NOT_READY");
        let mut manager = self.manager_state();
        let identity = std::sync::Arc::new(());
        manager.runtime_session_identity = Some(std::sync::Arc::clone(&identity));
        manager.runtime_session = Some(create_pbft_manager_runtime_session(fact));
        Ok(OwnedRuntimeSession(identity))
    }

    pub(crate) fn discard_owned_runtime_session(&self, expected: &OwnedRuntimeSession) -> bool {
        let mut manager = self.manager_state();
        if !manager
            .runtime_session_identity
            .as_ref()
            .is_some_and(|actual| std::sync::Arc::ptr_eq(actual, &expected.0))
        {
            return false;
        }
        manager.runtime_session_identity = None;
        manager.runtime_session.take().is_some()
    }

    #[cfg(feature = "production_integration_test")]
    pub(crate) fn replace_owned_runtime_session_for_test(&self) -> Result<()> {
        let mut manager = self.manager_state();
        let fact = manager
            .runtime_session
            .as_ref()
            .context("PRODUCTION_TEST_RUNTIME_CURSOR_MISSING")?
            .fact;
        manager.runtime_session_identity = Some(std::sync::Arc::new(()));
        manager.runtime_session = Some(create_pbft_manager_runtime_session(fact));
        Ok(())
    }

    pub(crate) fn owned_runtime_session_next(
        &self,
        expected: &OwnedRuntimeSession,
    ) -> Result<PbftManagerRuntimeSessionStep> {
        let manager = self.manager_state();
        ensure!(
            manager
                .runtime_session_identity
                .as_ref()
                .is_some_and(|actual| std::sync::Arc::ptr_eq(actual, &expected.0)),
            "CONSENSUS_RUNTIME_SESSION_REPLACED"
        );
        manager
            .runtime_session
            .as_ref()
            .map(next_pbft_manager_runtime_action)
            .context("CONSENSUS_RUNTIME_SESSION_MISSING")
    }

    pub(crate) fn report_owned_runtime_session(
        &self,
        expected: &OwnedRuntimeSession,
        report: PbftManagerRuntimeActionReport,
    ) -> Result<PbftManagerRuntimeSessionStep> {
        let mut manager = self.manager_state();
        ensure!(
            manager
                .runtime_session_identity
                .as_ref()
                .is_some_and(|actual| std::sync::Arc::ptr_eq(actual, &expected.0)),
            "CONSENSUS_RUNTIME_SESSION_REPLACED"
        );
        let session = manager
            .runtime_session
            .take()
            .context("CONSENSUS_RUNTIME_SESSION_MISSING")?;
        let session = report_pbft_manager_runtime_action(session, report);
        let step = next_pbft_manager_runtime_action(&session);
        manager.runtime_session = Some(session);
        Ok(step)
    }

    /// Returns the current daemon-tick executor step without advancing it.
    ///
    /// `None` means no cursor has been started. The returned step is owned and
    /// remains valid after the manager lock is released.
    pub fn runtime_session_next(&self) -> Option<PbftManagerRuntimeSessionStep> {
        let manager = self.manager_state();
        manager
            .runtime_session
            .as_ref()
            .map(next_pbft_manager_runtime_action)
    }

    /// Applies one external daemon action report and returns the resulting step.
    ///
    /// The cursor is removed, advanced, and republished in one manager lock
    /// epoch. `None` means no cursor was active; invalid reports remain encoded
    /// in the returned native session step.
    pub fn report_runtime_session(
        &self,
        report: PbftManagerRuntimeActionReport,
    ) -> Option<PbftManagerRuntimeSessionStep> {
        let mut manager = self.manager_state();
        let session = manager.runtime_session.take()?;
        manager.runtime_session = Some(report_pbft_manager_runtime_action(session, report));
        manager
            .runtime_session
            .as_ref()
            .map(next_pbft_manager_runtime_action)
    }

    /// Aborts the active daemon-tick cursor under the manager lock.
    ///
    /// An absent cursor is a no-op. The aborted terminal cursor is retained so
    /// a subsequent query observes the stable native abort error.
    pub fn abort_runtime_session(&self) {
        let mut manager = self.manager_state();
        if let Some(session) = manager.runtime_session.take() {
            manager.runtime_session = Some(abort_pbft_manager_runtime_session(session));
        }
    }

    /// Starts or replaces the native PBFT state-action effect cursor.
    ///
    /// Construction and publication occur in one manager lock epoch. C++ may
    /// execute returned leaf effects but cannot access or mutate the cursor.
    pub fn begin_state_action_effect_session(&self, fact: PbftManagerStateActionFact) {
        let mut manager = self.manager_state();
        manager.state_action_effect_session =
            Some(create_pbft_manager_state_action_effect_session(fact));
    }

    /// Returns and advances the current state-action effect cursor.
    ///
    /// `None` means no cursor is active. Terminal and validation status remain
    /// encoded in the owned native step.
    pub fn state_action_effect_session_next(&self) -> Option<PbftManagerStateActionSessionStep> {
        let mut manager = self.manager_state();
        manager
            .state_action_effect_session
            .as_mut()
            .map(next_pbft_manager_state_action_effect_session)
    }

    /// Applies one external state-action effect report and returns the next step.
    ///
    /// Report validation and cursor mutation share the manager lock. `None`
    /// means no cursor is active; invalid reports are represented by the native
    /// terminal step rather than bridge-owned state.
    pub fn report_state_action_effect_session(
        &self,
        report: PbftManagerStateActionEffectReport,
    ) -> Option<PbftManagerStateActionSessionStep> {
        let mut manager = self.manager_state();
        manager
            .state_action_effect_session
            .as_mut()
            .map(|session| report_pbft_manager_state_action_effect_session(session, report))
    }
}
