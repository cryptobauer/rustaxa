//! Prepare a scratch session for replay from an imported checkpoint with no reward distribution.
use super::*;

impl FinalChain {
    /// Opens the production native session on a scratch chain at a verified historical root.
    pub fn historical_replay_fixture(
        self,
        source: rustaxa_storage::ConcreteStateReaderSource,
        readers: rustaxa_storage::ConcreteCheckpointReaders,
    ) -> Result<(
        FinalChainPreparedNativeSession,
        crate::final_chain_execution::FinalChainPreparedExternalEvmRewardsStatsPlan,
    )> {
        use crate::final_chain_execution::{
            FinalChainExternalEvmRewardsStatsUpdate, FinalChainPreparedExternalEvmRewardsStatsPlan,
        };
        let parent = readers.committed_identity().period;
        let pending = parent.checked_next().context("Replay period overflow")?;
        let owner = Arc::new(self.with_imported_state(source)?);
        *owner.reward_scheduler_runtime.lock().unwrap() =
            crate::final_chain::FinalChainRewardSchedulerRuntime::new(parent);
        owner.authorize_reward_scheduler_joint_startup(1, parent)?;
        owner.complete_reward_scheduler_recovery(1)?;
        let mut runtime = owner.rewards_stats_runtime.lock().unwrap();
        runtime.durable_head = parent;
        let generation = runtime.generation;
        drop(runtime);
        // These replay blocks have no reward distribution. The empty statistics row
        // supplies the cached-period plan while EndBlock flushes the native changes.
        let mut stats = RlpStream::new_list(6);
        stats
            .append(&[0; 20].as_slice())
            .append(&1u32)
            .begin_list(0)
            .append(&0u32)
            .append(&0u64)
            .append(&0u64);
        let plan = FinalChainPreparedExternalEvmRewardsStatsPlan {
            request_id: [1; 32],
            period: pending,
            expected_prior_head: parent,
            expected_runtime_generation: generation,
            distribution_stats: vec![],
            storage_update: FinalChainExternalEvmRewardsStatsUpdate {
                current_period: pending,
                cache_current_period: true,
                current_block_stats_rlp: stats.out().to_vec(),
                ..Default::default()
            },
        };
        match owner.capture_native_predecessor(
            pending,
            NativePredecessorLimits {
                max_retained_source_bytes: 1024 * 1024,
            },
        )? {
            NativePredecessorCapture::Ready(value) => Ok((
                value.into_owned_transition(&owner, [1; 32], 1, 1, Arc::new(readers))?,
                plan,
            )),
            NativePredecessorCapture::Unavailable(reason) => {
                anyhow::bail!("Replay predecessor unavailable: {reason:?}")
            }
        }
    }
}
