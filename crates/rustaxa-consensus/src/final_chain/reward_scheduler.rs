//! Process-local lifecycle for the legacy slashing cleanup scheduler.
//!
//! Go keeps `nextCleanUpBlock` in the live slashing `Contract`; it is neither
//! part of the state trie nor recoverable from a committed root. This module
//! models that cache separately from consensus state. A staged native session
//! receives an immutable basis and returns a prepared successor. The successor
//! becomes live only after the exact external-state generation and FinalChain
//! publication to which it is bound have committed. Restart and verified
//! StateAPI discard/reopen reset the cache to zero, matching construction of a
//! new Go `StateTransition`.

use super::FinalChainBlockNumber;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_REWARD_SCHEDULER_INSTANCE: AtomicU64 = AtomicU64::new(1);

fn scheduler_instance_successor(id: u64) -> Option<u64> {
    (id != 0).then(|| id.checked_add(1).unwrap_or(0))
}

fn next_scheduler_instance() -> u64 {
    NEXT_REWARD_SCHEDULER_INSTANCE
        .try_update(
            Ordering::Relaxed,
            Ordering::Relaxed,
            scheduler_instance_successor,
        )
        .unwrap_or_else(|_| panic!("reward scheduler instance identity exhausted"))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FinalChainRewardSchedulerEpochState {
    Unbound,
    JointStartup(u64),
    Live(u64),
}

/// Immutable process-local scheduler facts captured by one bound native session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FinalChainRewardSchedulerBasis {
    source_instance_id: u64,
    state_api_epoch: u64,
    expected_runtime_generation: u64,
    expected_parent: FinalChainBlockNumber,
    period: FinalChainBlockNumber,
    request_id: [u8; 32],
    next_cleanup_block: u64,
}

impl FinalChainRewardSchedulerBasis {
    /// The source cleanup returns before reading storage in this case.
    #[cfg(any(test, feature = "synthetic-fixtures"))]
    pub(crate) fn skips_before_current(self) -> bool {
        self.next_cleanup_block > self.period.as_u64()
    }
    /// Produces a private successor after exact EndBlock reconstruction.
    pub(crate) const fn successor(
        self,
        next_cleanup_block: u64,
    ) -> FinalChainPreparedRewardSchedulerSuccessor {
        FinalChainPreparedRewardSchedulerSuccessor {
            source_instance_id: self.source_instance_id,
            state_api_epoch: self.state_api_epoch,
            expected_runtime_generation: self.expected_runtime_generation,
            expected_parent: self.expected_parent,
            period: self.period,
            request_id: self.request_id,
            next_cleanup_block,
        }
    }

    /// Reproduces the Go cleanup scheduler decision from an authenticated
    /// committed jailed list and its per-validator expiry rows.
    pub(crate) fn plan_cleanup(
        self,
        jailed_validators: &[[u8; 20]],
        jail_blocks: &BTreeMap<[u8; 20], u64>,
    ) -> FinalChainRewardSchedulerCleanupPlan {
        let current = self.period.as_u64();
        if self.next_cleanup_block > current || jailed_validators.is_empty() {
            return FinalChainRewardSchedulerCleanupPlan {
                ran: false,
                retained_validators: jailed_validators.to_vec(),
                successor: self.successor(self.next_cleanup_block),
            };
        }

        let mut minimum = 0;
        let mut retained_validators = Vec::with_capacity(jailed_validators.len());
        for validator in jailed_validators {
            let jail_block = jail_blocks.get(validator).copied().unwrap_or_default();
            if jail_block > current {
                retained_validators.push(*validator);
            }
            if minimum == 0 || jail_block < minimum {
                minimum = jail_block;
            }
        }
        let next_cleanup_block = if minimum == 0 {
            self.next_cleanup_block
        } else {
            minimum
        };
        FinalChainRewardSchedulerCleanupPlan {
            ran: true,
            retained_validators,
            successor: self.successor(next_cleanup_block),
        }
    }
}

/// Exact Go cleanup decision and its unpublished scheduler successor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FinalChainRewardSchedulerCleanupPlan {
    pub(crate) ran: bool,
    pub(crate) retained_validators: Vec<[u8; 20]>,
    pub(crate) successor: FinalChainPreparedRewardSchedulerSuccessor,
}

/// Session-owned scheduler successor before concrete-publication binding.
///
/// Every field is private so an executor cannot inject a cleanup timer. The
/// value can only be derived from a basis issued by the owning FinalChain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FinalChainPreparedRewardSchedulerSuccessor {
    source_instance_id: u64,
    state_api_epoch: u64,
    expected_runtime_generation: u64,
    expected_parent: FinalChainBlockNumber,
    period: FinalChainBlockNumber,
    request_id: [u8; 32],
    next_cleanup_block: u64,
}

/// Concrete generation and publication identity attached before marker write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FinalChainRewardSchedulerPublicationBinding {
    pub(crate) request_id: [u8; 32],
    pub(crate) expected_parent: FinalChainBlockNumber,
    pub(crate) period: FinalChainBlockNumber,
    pub(crate) state_api_epoch: u64,
    pub(crate) concrete_database_id: [u8; 32],
    pub(crate) concrete_generation: u64,
    pub(crate) concrete_projection_hash: [u8; 32],
    pub(crate) publication_plan_id: [u8; 32],
}

/// Exact successor retained across same-process ambiguous marker/publication calls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FinalChainArmedRewardSchedulerSuccessor {
    prepared: FinalChainPreparedRewardSchedulerSuccessor,
    binding: FinalChainRewardSchedulerPublicationBinding,
}

/// Result of installing a publication-bound successor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FinalChainRewardSchedulerInstall {
    /// This call advanced the live process-local scheduler.
    Installed,
    /// The same exact publication installed this successor earlier.
    AlreadyInstalled,
}

/// FinalChain-owned process-local cleanup scheduler.
///
/// `published_head` is an admission fence, not persisted scheduler state. A
/// head mismatch rejects new sessions after storage publication but before RAM
/// installation. `generation` is local to this scheduler and deliberately does
/// not share the rewards-stat runtime generation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FinalChainRewardSchedulerRuntime {
    source_instance_id: u64,
    published_head: FinalChainBlockNumber,
    generation: u64,
    next_cleanup_block: u64,
    epoch: FinalChainRewardSchedulerEpochState,
    admitted: Option<FinalChainRewardSchedulerBasis>,
    pending: Option<FinalChainArmedRewardSchedulerSuccessor>,
    last_installed: Option<FinalChainArmedRewardSchedulerSuccessor>,
    observed_discard: Option<(u64, u64, FinalChainBlockNumber)>,
    verified_reopen: Option<(u64, u64, FinalChainBlockNumber)>,
}

mod recovery;

impl FinalChainRewardSchedulerRuntime {
    /// Creates the scheduler paired with a newly constructed FinalChain.
    ///
    /// Timer zero matches a newly constructed Go Contract. The sole application
    /// factory must explicitly authorize the jointly constructed StateAPI epoch;
    /// an ordinary observation cannot bind this runtime.
    pub(crate) fn new(published_head: FinalChainBlockNumber) -> Self {
        Self {
            source_instance_id: next_scheduler_instance(),
            published_head,
            generation: 0,
            next_cleanup_block: 0,
            epoch: FinalChainRewardSchedulerEpochState::Unbound,
            admitted: None,
            pending: None,
            last_installed: None,
            observed_discard: None,
            verified_reopen: None,
        }
    }

    /// Validates the already-live owner epoch for ordinary execution.
    ///
    /// An unbound runtime can become live only through the explicitly named
    /// joint-startup operation. Ordinary preflight observations never prove
    /// that FinalChain and StateAPI were freshly constructed together.
    pub(crate) fn observe_live_epoch(&mut self, state_api_epoch: u64) -> anyhow::Result<()> {
        match self.epoch {
            FinalChainRewardSchedulerEpochState::Live(epoch) => {
                anyhow::ensure!(
                    state_api_epoch != 0 && epoch == state_api_epoch,
                    "FINAL_CHAIN_REWARD_SCHEDULER_EPOCH_MISMATCH"
                );
                Ok(())
            }
            FinalChainRewardSchedulerEpochState::JointStartup(_) => {
                anyhow::bail!("FINAL_CHAIN_REWARD_SCHEDULER_JOINT_STARTUP_INCOMPLETE")
            }
            FinalChainRewardSchedulerEpochState::Unbound => {
                anyhow::bail!("FINAL_CHAIN_REWARD_SCHEDULER_STARTUP_UNBOUND")
            }
        }
    }

    /// Validates the live StateAPI instance and captures one session basis.
    pub(crate) fn basis(
        &mut self,
        state_api_epoch: u64,
        expected_parent: FinalChainBlockNumber,
        period: FinalChainBlockNumber,
        request_id: [u8; 32],
    ) -> anyhow::Result<FinalChainRewardSchedulerBasis> {
        anyhow::ensure!(
            self.epoch == FinalChainRewardSchedulerEpochState::Live(state_api_epoch),
            "FINAL_CHAIN_REWARD_SCHEDULER_EPOCH_MISMATCH"
        );
        anyhow::ensure!(
            self.published_head == expected_parent,
            "FINAL_CHAIN_REWARD_SCHEDULER_HEAD_MISMATCH"
        );
        anyhow::ensure!(
            expected_parent.checked_next() == Some(period),
            "FINAL_CHAIN_REWARD_SCHEDULER_PERIOD_MISMATCH"
        );
        anyhow::ensure!(
            self.observed_discard.is_none() && self.verified_reopen.is_none(),
            "FINAL_CHAIN_REWARD_SCHEDULER_REOPEN_RECOVERY_INCOMPLETE"
        );
        let basis = FinalChainRewardSchedulerBasis {
            source_instance_id: self.source_instance_id,
            state_api_epoch,
            expected_runtime_generation: self.generation,
            expected_parent,
            period,
            request_id,
            next_cleanup_block: self.next_cleanup_block,
        };
        anyhow::ensure!(
            self.pending.is_none(),
            "FINAL_CHAIN_REWARD_SCHEDULER_PENDING_CONFLICT"
        );
        match self.admitted {
            Some(existing) if existing == basis => {}
            Some(_) => anyhow::bail!("FINAL_CHAIN_REWARD_SCHEDULER_ADMISSION_CONFLICT"),
            None => self.admitted = Some(basis),
        }
        Ok(basis)
    }

    /// Obtains detached admission without changing this runtime.
    pub(crate) fn probe_basis(
        &self,
        state_api_epoch: u64,
        expected_parent: FinalChainBlockNumber,
        period: FinalChainBlockNumber,
        request_id: [u8; 32],
    ) -> anyhow::Result<FinalChainRewardSchedulerBasis> {
        let mut detached = self.clone();
        detached.observe_live_epoch(state_api_epoch)?;
        detached.basis(state_api_epoch, expected_parent, period, request_id)
    }

    /// Arms a prepared successor before the potentially ambiguous marker write.
    ///
    /// The caller must retain the pending value until durable facts classify an
    /// error. Installing it is a separate post-publication operation.
    pub(crate) fn arm(
        &mut self,
        prepared: FinalChainPreparedRewardSchedulerSuccessor,
        binding: FinalChainRewardSchedulerPublicationBinding,
    ) -> anyhow::Result<FinalChainArmedRewardSchedulerSuccessor> {
        self.validate_prepared(prepared)?;
        anyhow::ensure!(
            prepared.request_id == binding.request_id
                && prepared.expected_parent == binding.expected_parent
                && prepared.period == binding.period
                && prepared.state_api_epoch == binding.state_api_epoch,
            "FINAL_CHAIN_REWARD_SCHEDULER_PUBLICATION_BINDING_MISMATCH"
        );
        let armed = FinalChainArmedRewardSchedulerSuccessor { prepared, binding };
        match self.pending {
            Some(existing) if existing == armed => return Ok(existing),
            Some(_) => anyhow::bail!("FINAL_CHAIN_REWARD_SCHEDULER_PENDING_CONFLICT"),
            None => {}
        }
        anyhow::ensure!(
            self.admitted
                == Some(FinalChainRewardSchedulerBasis {
                    source_instance_id: prepared.source_instance_id,
                    state_api_epoch: prepared.state_api_epoch,
                    expected_runtime_generation: prepared.expected_runtime_generation,
                    expected_parent: prepared.expected_parent,
                    period: prepared.period,
                    request_id: prepared.request_id,
                    next_cleanup_block: self.next_cleanup_block,
                }),
            "FINAL_CHAIN_REWARD_SCHEDULER_ADMISSION_MISMATCH"
        );
        self.admitted = None;
        self.pending = Some(armed);
        Ok(armed)
    }

    /// Prepares the exact runtime image for a paired publication without
    /// changing live admission or arming a legacy pending marker.
    pub(crate) fn prepare_paired_install(
        &self,
        prepared: FinalChainPreparedRewardSchedulerSuccessor,
        binding: FinalChainRewardSchedulerPublicationBinding,
    ) -> anyhow::Result<Self> {
        let mut successor = self.clone();
        successor.basis(
            binding.state_api_epoch,
            binding.expected_parent,
            binding.period,
            binding.request_id,
        )?;
        successor.arm(prepared, binding)?;
        successor.install_applied(binding)?;
        Ok(successor)
    }

    /// Installs the exact armed successor after durable publication.
    pub(crate) fn install_applied(
        &mut self,
        binding: FinalChainRewardSchedulerPublicationBinding,
    ) -> anyhow::Result<FinalChainRewardSchedulerInstall> {
        if self.pending.is_none()
            && self
                .last_installed
                .is_some_and(|installed| installed.binding == binding)
        {
            return Ok(FinalChainRewardSchedulerInstall::AlreadyInstalled);
        }
        let armed = self
            .pending
            .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_REWARD_SCHEDULER_PENDING_MISSING"))?;
        anyhow::ensure!(
            armed.binding == binding,
            "FINAL_CHAIN_REWARD_SCHEDULER_PENDING_BINDING_MISMATCH"
        );
        self.validate_prepared(armed.prepared)?;
        let next_generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_REWARD_SCHEDULER_GENERATION_OVERFLOW"))?;
        self.published_head = armed.prepared.period;
        self.next_cleanup_block = armed.prepared.next_cleanup_block;
        self.generation = next_generation;
        self.pending = None;
        self.last_installed = Some(armed);
        Ok(FinalChainRewardSchedulerInstall::Installed)
    }

    fn validate_prepared(
        &self,
        prepared: FinalChainPreparedRewardSchedulerSuccessor,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            prepared.source_instance_id == self.source_instance_id,
            "FINAL_CHAIN_REWARD_SCHEDULER_SOURCE_INSTANCE_MISMATCH"
        );
        anyhow::ensure!(
            self.epoch == FinalChainRewardSchedulerEpochState::Live(prepared.state_api_epoch),
            "FINAL_CHAIN_REWARD_SCHEDULER_EPOCH_MISMATCH"
        );
        anyhow::ensure!(
            self.published_head == prepared.expected_parent
                && prepared.expected_parent.checked_next() == Some(prepared.period),
            "FINAL_CHAIN_REWARD_SCHEDULER_HEAD_MISMATCH"
        );
        anyhow::ensure!(
            self.generation == prepared.expected_runtime_generation,
            "FINAL_CHAIN_REWARD_SCHEDULER_GENERATION_MISMATCH"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests;
