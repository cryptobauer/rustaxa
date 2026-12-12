//! Bind startup and verified replacement epochs during reward scheduler recovery.

use super::*;

impl FinalChainRewardSchedulerRuntime {
    /// Authorizes joint startup once for the initial execution epoch.
    ///
    /// An observation alone cannot establish a fresh timer. Startup must
    /// explicitly authorize the epoch after the first validated preflight.
    pub(crate) fn authorize_joint_startup(
        &mut self,
        state_api_epoch: u64,
        committed_head: FinalChainBlockNumber,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            state_api_epoch != 0,
            "FINAL_CHAIN_REWARD_SCHEDULER_EPOCH_ZERO"
        );
        anyhow::ensure!(
            self.epoch == FinalChainRewardSchedulerEpochState::Unbound,
            "FINAL_CHAIN_REWARD_SCHEDULER_JOINT_STARTUP_ALREADY_BOUND"
        );
        anyhow::ensure!(
            self.published_head == committed_head,
            "FINAL_CHAIN_REWARD_SCHEDULER_JOINT_STARTUP_HEAD_MISMATCH"
        );
        self.epoch = FinalChainRewardSchedulerEpochState::JointStartup(state_api_epoch);
        Ok(())
    }

    /// Closes the joint-startup privilege after successful startup recovery.
    pub(crate) fn complete_recovery(&mut self, state_api_epoch: u64) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.observed_discard.is_none(),
            "FINAL_CHAIN_REWARD_SCHEDULER_REOPEN_OBSERVATION_INCOMPLETE"
        );
        match self.epoch {
            FinalChainRewardSchedulerEpochState::JointStartup(epoch)
                if epoch == state_api_epoch =>
            {
                self.epoch = FinalChainRewardSchedulerEpochState::Live(epoch);
                self.verified_reopen = None;
                Ok(())
            }
            FinalChainRewardSchedulerEpochState::Live(epoch) if epoch == state_api_epoch => {
                self.verified_reopen = None;
                Ok(())
            }
            _ => anyhow::bail!("FINAL_CHAIN_REWARD_SCHEDULER_JOINT_STARTUP_EPOCH_MISMATCH"),
        }
    }

    /// Validates an epoch for retrying the serialized startup recovery call.
    /// Joint-startup authority remains pending until a successful classification
    /// explicitly completes it; ordinary execution cannot use this state.
    pub(crate) fn validate_bound_recovery_epoch(&self, state_api_epoch: u64) -> anyhow::Result<()> {
        let matches_observed_discard = self
            .observed_discard
            .is_some_and(|(_, new_epoch, _)| new_epoch == state_api_epoch);
        anyhow::ensure!(
            state_api_epoch != 0
                && (matches!(
                    self.epoch,
                    FinalChainRewardSchedulerEpochState::JointStartup(epoch)
                        | FinalChainRewardSchedulerEpochState::Live(epoch)
                        if epoch == state_api_epoch
                ) || matches_observed_discard),
            "FINAL_CHAIN_REWARD_SCHEDULER_RECOVERY_EPOCH_MISMATCH"
        );
        Ok(())
    }

    /// Checks whether recovery can clear an uncommitted publication marker.
    ///
    /// The prior descriptor and absence of staged work do not prove that the
    /// cleanup timer was reset. Require joint startup or a verified discard
    /// that replaced the old execution epoch.
    pub(crate) fn validate_uncommitted_clear(
        &self,
        marker_state_api_epoch: u64,
        observed_state_api_epoch: u64,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            observed_state_api_epoch != 0,
            "FINAL_CHAIN_REWARD_SCHEDULER_UNCOMMITTED_CLEAR_EPOCH_ZERO"
        );
        let authorized = match self.epoch {
            FinalChainRewardSchedulerEpochState::JointStartup(epoch) => {
                epoch == observed_state_api_epoch
            }
            FinalChainRewardSchedulerEpochState::Live(epoch) => {
                epoch == observed_state_api_epoch
                    && self.verified_reopen.is_some_and(|(old, new, head)| {
                        new == observed_state_api_epoch
                            && head == self.published_head
                            && (marker_state_api_epoch == 0 || marker_state_api_epoch == old)
                    })
            }
            FinalChainRewardSchedulerEpochState::Unbound => false,
        };
        anyhow::ensure!(
            authorized,
            "FINAL_CHAIN_REWARD_SCHEDULER_UNCOMMITTED_CLEAR_UNPROVEN_RESET"
        );
        Ok(())
    }

    /// Validates that recovery has either a one-shot fresh-startup token or the
    /// exact armed candidate retained by this live process.
    pub(crate) fn validate_recovery_publication(
        &self,
        state_api_epoch: u64,
        binding: FinalChainRewardSchedulerPublicationBinding,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            state_api_epoch != 0 && binding.state_api_epoch == state_api_epoch,
            "FINAL_CHAIN_REWARD_SCHEDULER_RECOVERY_EPOCH_MISMATCH"
        );
        match self.epoch {
            FinalChainRewardSchedulerEpochState::JointStartup(epoch) => {
                anyhow::ensure!(
                    epoch == state_api_epoch,
                    "FINAL_CHAIN_REWARD_SCHEDULER_RECOVERY_EPOCH_MISMATCH"
                );
                anyhow::ensure!(
                    (self.published_head == binding.expected_parent
                        && binding.expected_parent.checked_next() == Some(binding.period))
                        || self.published_head == binding.period,
                    "FINAL_CHAIN_REWARD_SCHEDULER_JOINT_STARTUP_HEAD_MISMATCH"
                );
            }
            FinalChainRewardSchedulerEpochState::Live(epoch) => {
                anyhow::ensure!(
                    epoch == state_api_epoch,
                    "FINAL_CHAIN_REWARD_SCHEDULER_RECOVERY_EPOCH_MISMATCH"
                );
                let matches_pending = self
                    .pending
                    .is_some_and(|pending| pending.binding == binding);
                let matches_installed = self
                    .last_installed
                    .is_some_and(|installed| installed.binding == binding);
                anyhow::ensure!(
                    matches_pending || matches_installed,
                    "FINAL_CHAIN_REWARD_SCHEDULER_RECOVERY_PENDING_MISSING"
                );
            }
            FinalChainRewardSchedulerEpochState::Unbound => {
                anyhow::bail!("FINAL_CHAIN_REWARD_SCHEDULER_RECOVERY_STARTUP_UNAUTHORIZED")
            }
        }
        Ok(())
    }

    /// Validates the exact armed runtime candidate before restoring the epoch
    /// omitted by the durable marker codec.
    pub(crate) fn validate_pending_publication(
        &self,
        binding: FinalChainRewardSchedulerPublicationBinding,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.epoch == FinalChainRewardSchedulerEpochState::Live(binding.state_api_epoch),
            "FINAL_CHAIN_REWARD_SCHEDULER_PENDING_EPOCH_MISMATCH"
        );
        anyhow::ensure!(
            self.pending
                .is_some_and(|pending| pending.binding == binding),
            "FINAL_CHAIN_REWARD_SCHEDULER_PENDING_BINDING_MISMATCH"
        );
        Ok(())
    }

    /// Installs a publication previously validated for startup or live recovery.
    pub(crate) fn install_recovered_publication(
        &mut self,
        state_api_epoch: u64,
        binding: FinalChainRewardSchedulerPublicationBinding,
    ) -> anyhow::Result<FinalChainRewardSchedulerInstall> {
        self.validate_recovery_publication(state_api_epoch, binding)?;
        if self.epoch == FinalChainRewardSchedulerEpochState::JointStartup(state_api_epoch) {
            let next_generation = self.generation.checked_add(1).ok_or_else(|| {
                anyhow::anyhow!("FINAL_CHAIN_REWARD_SCHEDULER_GENERATION_OVERFLOW")
            })?;
            let prepared = FinalChainPreparedRewardSchedulerSuccessor {
                source_instance_id: self.source_instance_id,
                state_api_epoch,
                expected_runtime_generation: self.generation,
                expected_parent: binding.expected_parent,
                period: binding.period,
                request_id: binding.request_id,
                next_cleanup_block: 0,
            };
            let installed = FinalChainArmedRewardSchedulerSuccessor { prepared, binding };
            self.epoch = FinalChainRewardSchedulerEpochState::Live(state_api_epoch);
            self.published_head = binding.period;
            self.next_cleanup_block = 0;
            self.generation = next_generation;
            self.last_installed = Some(installed);
            return Ok(FinalChainRewardSchedulerInstall::Installed);
        }
        self.install_applied(binding)
    }

    /// Records the epoch change before checking the reopened state. Admission
    /// stays closed until the owner verifies the replacement epoch, committed
    /// descriptor and provenance.
    pub(crate) fn record_verified_discard(
        &mut self,
        expected_old_epoch: u64,
        new_epoch: u64,
        prior_head: FinalChainBlockNumber,
    ) -> anyhow::Result<()> {
        if self.observed_discard == Some((expected_old_epoch, new_epoch, prior_head)) {
            return Ok(());
        }
        anyhow::ensure!(
            self.observed_discard.is_none(),
            "FINAL_CHAIN_REWARD_SCHEDULER_DISCARD_TRANSITION_CONFLICT"
        );
        match self.epoch {
            FinalChainRewardSchedulerEpochState::Unbound => {
                anyhow::bail!("FINAL_CHAIN_REWARD_SCHEDULER_DISCARD_STARTUP_UNBOUND")
            }
            FinalChainRewardSchedulerEpochState::JointStartup(epoch)
            | FinalChainRewardSchedulerEpochState::Live(epoch) => anyhow::ensure!(
                epoch == expected_old_epoch,
                "FINAL_CHAIN_REWARD_SCHEDULER_DISCARD_EPOCH_MISMATCH"
            ),
        }
        anyhow::ensure!(
            new_epoch != 0 && new_epoch != expected_old_epoch,
            "FINAL_CHAIN_REWARD_SCHEDULER_DISCARD_EPOCH_NOT_REPLACED"
        );
        anyhow::ensure!(
            self.published_head == prior_head,
            "FINAL_CHAIN_REWARD_SCHEDULER_DISCARD_HEAD_MISMATCH"
        );
        self.observed_discard = Some((expected_old_epoch, new_epoch, prior_head));
        Ok(())
    }

    /// Applies the recorded discard after the owner verifies the reopened head
    /// and provenance.
    pub(crate) fn complete_verified_reopen(
        &mut self,
        state_api_epoch: u64,
        prior_head: FinalChainBlockNumber,
    ) -> anyhow::Result<bool> {
        let Some((expected_old_epoch, new_epoch, expected_head)) = self.observed_discard else {
            return Ok(false);
        };
        anyhow::ensure!(
            state_api_epoch == new_epoch && prior_head == expected_head,
            "FINAL_CHAIN_REWARD_SCHEDULER_REOPEN_OBSERVATION_MISMATCH"
        );
        self.apply_verified_reopen(expected_old_epoch, new_epoch, prior_head)?;
        self.observed_discard = None;
        Ok(true)
    }

    pub(crate) fn has_observed_discard_for(&self, state_api_epoch: u64) -> bool {
        self.observed_discard
            .is_some_and(|(_, new_epoch, _)| new_epoch == state_api_epoch)
    }

    pub(super) fn apply_verified_reopen(
        &mut self,
        expected_old_epoch: u64,
        new_epoch: u64,
        prior_head: FinalChainBlockNumber,
    ) -> anyhow::Result<()> {
        match self.epoch {
            FinalChainRewardSchedulerEpochState::Unbound => {
                anyhow::bail!("FINAL_CHAIN_REWARD_SCHEDULER_DISCARD_STARTUP_UNBOUND")
            }
            FinalChainRewardSchedulerEpochState::JointStartup(epoch) => anyhow::ensure!(
                epoch == expected_old_epoch,
                "FINAL_CHAIN_REWARD_SCHEDULER_DISCARD_EPOCH_MISMATCH"
            ),
            FinalChainRewardSchedulerEpochState::Live(epoch) => anyhow::ensure!(
                epoch == expected_old_epoch,
                "FINAL_CHAIN_REWARD_SCHEDULER_DISCARD_EPOCH_MISMATCH"
            ),
        }
        anyhow::ensure!(
            new_epoch != 0 && new_epoch != expected_old_epoch,
            "FINAL_CHAIN_REWARD_SCHEDULER_DISCARD_EPOCH_NOT_REPLACED"
        );
        anyhow::ensure!(
            self.published_head == prior_head,
            "FINAL_CHAIN_REWARD_SCHEDULER_DISCARD_HEAD_MISMATCH"
        );
        let next_generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_REWARD_SCHEDULER_GENERATION_OVERFLOW"))?;
        self.epoch = FinalChainRewardSchedulerEpochState::Live(new_epoch);
        self.next_cleanup_block = 0;
        self.admitted = None;
        self.pending = None;
        self.last_installed = None;
        self.verified_reopen = Some((expected_old_epoch, new_epoch, prior_head));
        self.generation = next_generation;
        Ok(())
    }

    /// Completes only a marker-free recovery proven by the retained verified
    /// discard transition.
    pub(crate) fn complete_verified_discard_recovery(
        &mut self,
        state_api_epoch: u64,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.verified_reopen
                .is_some_and(|(_, new_epoch, head)| new_epoch == state_api_epoch
                    && head == self.published_head),
            "FINAL_CHAIN_REWARD_SCHEDULER_MARKER_FREE_DISCARD_UNPROVEN"
        );
        self.complete_recovery(state_api_epoch)
    }
}
