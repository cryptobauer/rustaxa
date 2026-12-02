//! Dispatches decoded DPoS actions and applies their escrow effects.

use super::*;

impl FinalChain {
    /// Returns whether a decoded DPoS transaction belongs to the mutable
    /// contract surface shared by finalized execution and future dry runs.
    pub(super) fn is_dpos_mutation_transaction(dpos_transaction: &DposTransaction) -> bool {
        matches!(
            dpos_transaction,
            DposTransaction::Register(_)
                | DposTransaction::Delegate { .. }
                | DposTransaction::Undelegate { .. }
                | DposTransaction::ConfirmUndelegate { .. }
                | DposTransaction::CancelUndelegate { .. }
                | DposTransaction::UndelegateV2 { .. }
                | DposTransaction::ConfirmUndelegateV2 { .. }
                | DposTransaction::CancelUndelegateV2 { .. }
                | DposTransaction::Redelegate { .. }
                | DposTransaction::ClaimRewards { .. }
                | DposTransaction::ClaimCommissionRewards { .. }
                | DposTransaction::SetValidatorInfo { .. }
                | DposTransaction::SetCommission { .. }
                | DposTransaction::ClaimAllRewards { .. }
                | DposTransaction::PhalaenopsisEscrowTransfer
                | DposTransaction::MalformedMutation { selector: _ }
                | DposTransaction::UnrecognizedInput
                | DposTransaction::MethodNotSupported
        )
    }

    /// Injects transaction value into the two payable DPoS method arguments.
    ///
    /// Finalized execution performs this before cloning the decoded transaction
    /// for same-block claim-gas maintenance, so registration and delegation
    /// membership changes are visible to later claim-all transactions.
    pub(super) fn inject_dpos_transaction_value(
        dpos_transaction: &mut DposTransaction,
        value: rustaxa_types::FinalChainTransactionValue,
    ) {
        let value = value.to_fixed_be_bytes().to_vec();
        match dpos_transaction {
            DposTransaction::Register(registration) => registration.stake = value,
            DposTransaction::Delegate { amount, .. } => *amount = value,
            _ => {}
        }
    }

    /// Applies one decoded DPoS mutation to caller-owned staged snapshots.
    ///
    /// The caller owns transaction-envelope behavior such as fees, nonces,
    /// value transfer, rollback, receipts, and persistence. This kernel only
    /// executes the deterministic DPoS state transition, returning its logs
    /// and output. Payable argument injection must happen before this boundary.
    pub(super) fn apply_dpos_mutation_transaction(
        &self,
        block_number: FinalChainBlockNumber,
        dpos_tx: DposTransaction,
        dpos_snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + Clone),
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        match dpos_tx {
            DposTransaction::Register(registration) => {
                self.apply_dpos_registration(dpos_snapshot, registration, block_number)
            }
            DposTransaction::Delegate {
                delegator,
                validator,
                amount,
            } => self.apply_dpos_delegate(dpos_snapshot, accounts, delegator, validator, amount),
            DposTransaction::Undelegate {
                delegator,
                validator,
                amount,
            } => self.apply_dpos_undelegate(
                dpos_snapshot,
                accounts,
                delegator,
                validator,
                amount,
                block_number,
            ),
            DposTransaction::ConfirmUndelegate {
                delegator,
                validator,
            } => self.apply_dpos_confirm_undelegate(
                dpos_snapshot,
                accounts,
                delegator,
                validator,
                block_number,
            ),
            DposTransaction::CancelUndelegate {
                delegator,
                validator,
            } => self.apply_dpos_cancel_undelegate(dpos_snapshot, accounts, delegator, validator),
            DposTransaction::UndelegateV2 {
                delegator,
                validator,
                amount,
            } => self.apply_dpos_undelegate_v2(
                dpos_snapshot,
                accounts,
                delegator,
                validator,
                amount,
                block_number,
            ),
            DposTransaction::ConfirmUndelegateV2 {
                delegator,
                validator,
                id,
            } => self.apply_dpos_confirm_undelegate_v2(
                dpos_snapshot,
                accounts,
                delegator,
                validator,
                id,
                block_number,
            ),
            DposTransaction::CancelUndelegateV2 {
                delegator,
                validator,
                id,
            } => self.apply_dpos_cancel_undelegate_v2(
                dpos_snapshot,
                accounts,
                delegator,
                validator,
                id,
            ),
            DposTransaction::Redelegate {
                delegator,
                from,
                to,
                amount,
            } => self.apply_dpos_redelegate(
                dpos_snapshot,
                accounts,
                delegator,
                from,
                to,
                amount,
                block_number,
            ),
            DposTransaction::ClaimRewards {
                delegator,
                validator,
            } => self.apply_dpos_delegator_reward_claim_for_contract(
                dpos_snapshot,
                accounts,
                validator,
                delegator,
            ),
            DposTransaction::ClaimCommissionRewards { owner, validator } => self
                .apply_dpos_commission_reward_claim(
                    dpos_snapshot,
                    accounts,
                    owner,
                    validator,
                    block_number,
                ),
            DposTransaction::SetValidatorInfo {
                owner,
                validator,
                description,
                endpoint,
            } => self.apply_dpos_validator_info_update(
                dpos_snapshot,
                owner,
                validator,
                description,
                endpoint,
            ),
            DposTransaction::SetCommission {
                owner,
                validator,
                commission,
            } => self.apply_dpos_commission_update(
                dpos_snapshot,
                owner,
                validator,
                commission,
                block_number,
            ),
            DposTransaction::ClaimAllRewards { delegator, batch } => {
                self.apply_dpos_claim_all_rewards(dpos_snapshot, accounts, delegator, batch)
            }
            DposTransaction::PhalaenopsisEscrowTransfer => Ok(Self::apply_dpos_escrow_transfer()),
            DposTransaction::MethodNotSupported => Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::MethodNotSupported,
            )),
            DposTransaction::UnrecognizedInput => Ok(DposApplyOutcome::contract_failure()),
            DposTransaction::MalformedMutation {
                selector: DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR,
            } => Ok(DposApplyOutcome::success(Vec::new())),
            DposTransaction::MalformedMutation { .. } => Ok(DposApplyOutcome::contract_failure()),
            _ => anyhow::bail!("DPoS mutation kernel received a read transaction"),
        }
    }

    /// Returns the native result for the exact active Phalaenopsis selector.
    ///
    /// Decoder/admission must authenticate selector, activation, depth and gas
    /// before this pure kernel is called. It takes no state or value, cannot
    /// fail, and returns successful empty output/logs. The EVM frame owns value
    /// transfer and rollback; no DPoS semantic or raw mutation is required.
    pub(super) fn apply_dpos_escrow_transfer() -> DposApplyOutcome {
        DposApplyOutcome::success(Vec::new())
    }

    pub(super) fn dpos_total_amount_delegated_u256(
        &self,
        block_number: FinalChainBlockNumber,
    ) -> Result<U256, anyhow::Error> {
        total_staked_amount(&self.dpos_snapshot_at_finalized_block(block_number)?)
    }
}
