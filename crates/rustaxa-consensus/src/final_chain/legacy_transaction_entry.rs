//! Starts legacy transaction execution from finalized account and DPoS state.

use super::*;

impl FinalChain {
    pub(super) fn execute_native_transactions(
        &self,
        block_number: FinalChainBlockNumber,
        transactions: &[FinalizationTransaction],
    ) -> Result<NativeExecution, anyhow::Error> {
        let head_block_number = self.last_block_number_typed()?;
        let accounts = self.account_snapshot_map_at_block(head_block_number)?;
        let mut dpos_snapshot = self.dpos_snapshot_at_finalized_block(head_block_number)?;
        self.advance_reward_reference_graph_block(&mut dpos_snapshot, block_number)?;
        self.execute_native_transactions_from_state(
            block_number,
            transactions,
            accounts,
            dpos_snapshot,
            true,
        )
    }

    /// The observed old-selector-only CALL fails unpack at B-1. Keep the
    /// original bytes here because MalformedMutation retains only a selector.
    pub(super) fn bounded_legacy_claim_all_unpack_failure(
        &self,
        block_number: FinalChainBlockNumber,
        transaction: &FinalizationTransaction,
    ) -> Option<DposApplyOutcome> {
        (transaction.receiver == Some(DPOS_CONTRACT_ADDRESS)
            && transaction.data.as_slice() == DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR
            && transaction.value.as_u256().is_zero()
            && block_number.checked_next() == Some(self.rewards_config.fix_claim_all_block_num)
            && self.magnolia_active(block_number)
            && block_number < self.dpos_cornus_period)
            .then(DposApplyOutcome::contract_failure)
    }

    /// Executes the complete legacy-compatible native envelope kernel from an
    /// explicit account/DPoS state. Concrete-EVM validation uses this entry
    /// point one transaction at a time so arbitrary-EVM effects can be applied
    /// between Rust-supported transactions without changing nonce, gas,
    /// hardfork, read-snapshot, or receipt semantics.
    pub(super) fn execute_native_transactions_from_state(
        &self,
        block_number: FinalChainBlockNumber,
        transactions: &[FinalizationTransaction],
        accounts: HashMap<[u8; 20], Account>,
        dpos_snapshot: DposSnapshot,
        cleanup_slashing: bool,
    ) -> Result<NativeExecution, anyhow::Error> {
        self.execute_native_transactions_from_state_with_delayed(
            block_number,
            transactions,
            accounts,
            dpos_snapshot,
            cleanup_slashing,
            (None, false),
        )
    }
}
