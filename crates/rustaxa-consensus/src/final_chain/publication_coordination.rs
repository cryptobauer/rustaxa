//! Coordinates publication markers and the reward scheduler lifecycle.

use super::*;

impl FinalChain {
    /// Persists the pending external-EVM publication marker before `StateAPI`
    /// staged-state commit is attempted.
    ///
    /// The marker contains the full Rust publication plan plus the accepted
    /// state-commit intent and root facts. It is intentionally durable before
    /// the external commit call, so restart recovery can finish FinalChain
    /// publication if that external commit succeeds and the process crashes
    /// before Rust storage publication.
    pub(crate) fn write_external_evm_pending_publication_marker(
        &self,
        marker: ExternalEvmPendingPublicationMarker,
    ) -> Result<FinalChainExternalEvmPublicationReport, anyhow::Error> {
        let encoded = encode_external_evm_pending_publication_marker(&marker);
        self.storage
            .final_chain()
            .write_external_evm_pending_publication(FinalChainExternalEvmPendingPublication {
                payload: encoded.as_slice(),
            })?;
        Ok(FinalChainExternalEvmPublicationReport {
            request_id: marker.plan.request_id,
            plan_id: marker.plan.plan_id,
            period: marker.plan.period,
            block_hash: marker.plan.block_hash,
            dpos_snapshot_status: FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_NOT_EVALUATED,
            account_snapshot_status: marker.account_snapshot_status,
            status: FINAL_CHAIN_EVM_PUBLICATION_STATUS_APPLIED,
            error_code: String::new(),
            ..Default::default()
        })
    }

    /// Arms the process-local successor and writes its recovery marker under
    /// one scheduler admission lock. A marker-write error retains the armed
    /// candidate for exact same-process classification or retry.
    pub(crate) fn arm_reward_scheduler_and_write_pending_publication(
        &self,
        prepared: FinalChainPreparedRewardSchedulerSuccessor,
        binding: FinalChainRewardSchedulerPublicationBinding,
        marker: ExternalEvmPendingPublicationMarker,
    ) -> Result<FinalChainExternalEvmPublicationReport, anyhow::Error> {
        let mut scheduler = self
            .reward_scheduler_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain reward scheduler lock poisoned"))?;
        scheduler.arm(prepared, binding)?;
        self.write_external_evm_pending_publication_marker(marker)
    }

    /// Publishes FinalChain storage and installs the exact armed successor while
    /// holding one scheduler lifecycle admission lock across both operations.
    pub(crate) fn publish_external_evm_publication_with_reward_scheduler(
        &self,
        plan: FinalChainExternalEvmPublicationPlan,
        decision: FinalChainExternalEvmCommitDecision,
        binding: FinalChainRewardSchedulerPublicationBinding,
    ) -> Result<FinalChainExternalEvmPublicationReport, anyhow::Error> {
        let concrete = decode_concrete_execution_marker(&plan.concrete_marker_rlp)?;
        anyhow::ensure!(
            binding.request_id == plan.request_id
                && binding.request_id == decision.request_id
                && binding.period == plan.period
                && binding.period == decision.period
                && binding.publication_plan_id == plan.plan_id
                && binding.publication_plan_id == decision.plan_id
                && binding.concrete_projection_hash == plan.concrete_projection_hash
                && binding.concrete_database_id == concrete.identity.database_id
                && binding.concrete_generation == concrete.generation,
            "FINAL_CHAIN_REWARD_SCHEDULER_PUBLICATION_BINDING_MISMATCH"
        );
        let mut scheduler = self
            .reward_scheduler_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain reward scheduler lock poisoned"))?;
        scheduler.validate_recovery_publication(binding.state_api_epoch, binding)?;
        let report = self.publish_external_evm_publication_inner(plan, decision, false)?;
        if matches!(
            report.status,
            FINAL_CHAIN_EVM_PUBLICATION_STATUS_APPLIED
                | FINAL_CHAIN_EVM_PUBLICATION_STATUS_ALREADY_APPLIED
        ) && report.error_code.is_empty()
        {
            scheduler.install_applied(binding)?;
            self.storage
                .final_chain()
                .delete_external_evm_pending_publication()?;
        }
        Ok(report)
    }

    /// Retains an exact epoch-changing discard before the replacement StateAPI
    /// is reopened and validated.
    pub(crate) fn record_reward_scheduler_verified_discard(
        &self,
        previous_state_api_epoch: u64,
        state_api_epoch: u64,
        prior_head: FinalChainBlockNumber,
    ) -> Result<(), anyhow::Error> {
        self.reward_scheduler_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain reward scheduler lock poisoned"))?
            .record_verified_discard(previous_state_api_epoch, state_api_epoch, prior_head)
    }

    /// Applies a retained discard after the replacement StateAPI descriptor and
    /// provenance have been validated by the serialized owner.
    pub(crate) fn complete_reward_scheduler_verified_reopen(
        &self,
        state_api_epoch: u64,
        observed_committed: FinalChainExternalEvmCommittedStateDescriptor,
    ) -> Result<bool, anyhow::Error> {
        let mut scheduler = self
            .reward_scheduler_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain reward scheduler lock poisoned"))?;
        if scheduler.has_observed_discard_for(state_api_epoch) {
            anyhow::ensure!(
                observed_committed == self.committed_state_descriptor()?,
                "FINAL_CHAIN_REWARD_SCHEDULER_REOPEN_DESCRIPTOR_MISMATCH"
            );
        }
        scheduler.complete_verified_reopen(state_api_epoch, observed_committed.period)
    }

    /// Authorizes the sole application factory's joint FinalChain/StateAPI
    /// startup composition for one validated epoch and durable head.
    pub(crate) fn authorize_reward_scheduler_joint_startup(
        &self,
        state_api_epoch: u64,
        committed_head: FinalChainBlockNumber,
    ) -> Result<(), anyhow::Error> {
        self.reward_scheduler_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain reward scheduler lock poisoned"))?
            .authorize_joint_startup(state_api_epoch, committed_head)
    }

    /// Validates an ordinary retry of the already-bound startup recovery.
    pub(crate) fn validate_reward_scheduler_recovery_epoch(
        &self,
        state_api_epoch: u64,
    ) -> Result<(), anyhow::Error> {
        self.reward_scheduler_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain reward scheduler lock poisoned"))?
            .validate_bound_recovery_epoch(state_api_epoch)
    }

    /// Closes joint-startup scheduler authority after recovery succeeds.
    pub(crate) fn complete_reward_scheduler_recovery(
        &self,
        state_api_epoch: u64,
    ) -> Result<(), anyhow::Error> {
        self.reward_scheduler_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain reward scheduler lock poisoned"))?
            .complete_recovery(state_api_epoch)
    }
}
