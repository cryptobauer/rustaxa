//! Applies bootstrap, execution guard, and hardfork policy at native entry points.

use super::*;

impl PbftService {
    /// Installs an immutable guard from one trusted offline application owner.
    /// Production startup still needs durable enrollment and route coverage.
    pub fn with_offline_execution_guard(
        mut self,
        guard: Arc<crate::pbft::execution_guard::PbftExecutionGuard>,
    ) -> Result<Self> {
        ensure!(
            self.execution_guard.is_none(),
            "PBFT_EXECUTION_GUARD_ALREADY_INSTALLED"
        );
        self.execution_guard = Some(guard);
        Ok(self)
    }

    pub(super) fn require_unguarded_historical_vote(
        &self,
        period: u64,
        block_hash: H256,
    ) -> Result<()> {
        ensure!(
            block_hash == H256::zero()
                || !self
                    .execution_guard
                    .as_ref()
                    .is_some_and(|guard| { guard.requires_validation(period.into()) }),
            "PBFT_EXECUTION_ADMISSION_REQUIRED"
        );
        Ok(())
    }

    /// Returns immutable consensus policy to native application siblings.
    pub(crate) const fn process_synced_policy(&self) -> PbftProcessSyncedPolicy {
        self.process_synced_policy
    }

    /// Returns the native Cacti activation period used by replay/finalization.
    pub(crate) const fn cacti_block(&self) -> u64 {
        self.cacti_block
    }

    pub(crate) const fn cacti_lambda_policy(&self) -> (u32, u32) {
        (self.cacti_lambda_max_ms, self.cacti_lambda_default_ms)
    }

    /// Returns the immutable native pillar activation schedule.
    pub(crate) const fn pillar_schedule(&self) -> (u64, u64) {
        (self.ficus_activation_period, self.pillar_blocks_interval)
    }

    pub(crate) const fn pbft_gas_limit_for_period(&self, period: u64) -> u64 {
        if period >= self.cornus_activation_period {
            self.cornus_pbft_gas_limit
        } else {
            self.default_pbft_gas_limit
        }
    }

    /// Publishes completion of PBFT startup replay.
    pub fn complete_bootstrap(&self) {
        self.readiness.mark_ready();
    }

    /// Returns whether PBFT startup replay has been published complete.
    pub fn is_ready(&self) -> bool {
        self.readiness.is_ready()
    }

    /// Returns whether PBFT startup finalization guard has been cleared.
    ///
    /// The service is considered ready when the PBFT head size does not exceed
    /// the delayed FinalChain finalization height (`final_chain_last_block +
    /// delegation_delay`). The calculation propagates overflow instead of
    /// wrapping, returning an explicit error code for callers.
    pub fn finalization_ready(&self, final_chain: &FinalChain) -> Result<bool> {
        let ready_height = final_chain
            .last_block_number()?
            .checked_add(final_chain.dpos_delegation_delay())
            .ok_or(anyhow!(
                "PBFT_MANAGER_FINALIZATION_WAIT_READY_HEIGHT_OVERFLOW"
            ))?;
        Ok(self.pbft_chain_head().size <= ready_height)
    }

    /// Returns whether pillar startup restoration has been published complete.
    ///
    /// The result is an acquire-load of the pillar sibling's monotonic readiness
    /// flag. It does not lock pillar state and cannot fail.
    pub fn pillar_is_ready(&self) -> bool {
        self.pillar().is_ready()
    }

    /// Verifies that live pillar work may enter the native serialization domain.
    ///
    /// This preflight exists for adapters that must preserve readiness and lock
    /// failure precedence before decoding an external operation tag. It returns
    /// no state or generation and never holds a guard across the caller boundary.
    pub fn ensure_pillar_available(&self) -> Result<()> {
        self.pillar().sample_anchor_generation().map(|_| ())
    }

    /// Publishes completed pillar bootstrap after proving state lockability.
    ///
    /// Success performs the monotonic readiness transition. A poisoned pillar
    /// lock returns an error and leaves the service pending.
    pub fn complete_pillar_bootstrap(&self) -> Result<()> {
        self.pillar().complete_bootstrap()
    }
}
