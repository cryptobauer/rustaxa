//! Computes method gas and classifies callable native selectors.

use super::*;

/// Returns the fixed action gas for a supported DPoS mutation selector.
///
/// Snapshot-dependent claim-all methods deliberately return `None`; their gas
/// is derived only after successful ABI decoding. Hardfork-disabled selectors
/// also return `None`, which preserves the legacy zero-action-gas failure.
pub(super) fn dpos_mutation_action_gas(
    selector: [u8; 4],
    block_number: FinalChainBlockNumber,
    fix_claim_all_block_num: FinalChainBlockNumber,
    cornus_period: FinalChainBlockNumber,
) -> Option<FinalChainGas> {
    match selector {
        DPOS_REGISTER_VALIDATOR_SELECTOR => Some(DPOS_REGISTER_VALIDATOR_GAS.into()),
        DPOS_DELEGATE_SELECTOR => Some(DPOS_DELEGATE_GAS.into()),
        DPOS_UNDELEGATE_SELECTOR => Some(DPOS_UNDELEGATE_GAS.into()),
        DPOS_CONFIRM_UNDELEGATE_SELECTOR => Some(DPOS_DEFAULT_METHOD_GAS.into()),
        DPOS_CANCEL_UNDELEGATE_SELECTOR => Some(DPOS_UNDELEGATE_GAS.into()),
        DPOS_UNDELEGATE_V2_SELECTOR if block_number >= cornus_period => {
            Some(DPOS_UNDELEGATE_GAS.into())
        }
        DPOS_CONFIRM_UNDELEGATE_V2_SELECTOR if block_number >= cornus_period => {
            Some(DPOS_DEFAULT_METHOD_GAS.into())
        }
        DPOS_CANCEL_UNDELEGATE_V2_SELECTOR if block_number >= cornus_period => {
            Some(DPOS_UNDELEGATE_GAS.into())
        }
        DPOS_REDELEGATE_SELECTOR => Some(DPOS_REDELEGATE_GAS.into()),
        DPOS_CLAIM_REWARDS_SELECTOR => Some(DPOS_CLAIM_REWARDS_GAS.into()),
        DPOS_CLAIM_COMMISSION_REWARDS_SELECTOR => Some(DPOS_CLAIM_COMMISSION_REWARDS_GAS.into()),
        DPOS_SET_VALIDATOR_INFO_SELECTOR => Some(DPOS_SET_VALIDATOR_INFO_GAS.into()),
        DPOS_SET_COMMISSION_SELECTOR => Some(DPOS_SET_COMMISSION_GAS.into()),
        DPOS_CLAIM_ALL_REWARDS_SELECTOR => None,
        DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR if block_number < fix_claim_all_block_num => None,
        _ => None,
    }
}

/// Computes legacy DPoS action gas after selector classification and decoding.
///
/// Malformed fixed-gas methods retain selector gas. Malformed legacy batch
/// claim-all has zero action gas. The common envelope executor separately
/// qualifies the exact selector-only, value-zero, B-1 post-Magnolia and
/// pre-Cornus unpack failure. Other malformed fallback behavior is unchanged
/// and remains unqualified. Unsupported selectors also have zero action gas.
/// Valid claim-all calls derive gas from the staged snapshot and may surface
/// only snapshot or arithmetic invariant failures.
pub(super) fn dpos_transaction_required_gas(
    dpos_tx: &DposTransaction,
    block_number: FinalChainBlockNumber,
    fix_claim_all_block_num: FinalChainBlockNumber,
    cornus_period: FinalChainBlockNumber,
    snapshot: Option<&DposSnapshot>,
) -> Result<FinalChainGas, anyhow::Error> {
    let gas = match dpos_tx {
        DposTransaction::ClaimAllRewards { delegator, batch } => {
            let snapshot = snapshot.ok_or_else(|| {
                anyhow::anyhow!("claimAllRewards gas snapshot is required for gas estimation")
            })?;
            let claim_items = dpos_claim_all_rewards_item_count(snapshot, *delegator, *batch)?;
            let per_item_gas = DPOS_CLAIM_REWARDS_GAS
                .checked_add(DPOS_BATCH_GET_REWARDS_GAS)
                .ok_or_else(|| anyhow::anyhow!("claimAllRewards per-item gas overflow"))?;
            claim_items
                .checked_mul(per_item_gas)
                .ok_or_else(|| anyhow::anyhow!("claimAllRewards gas multiplication overflow"))?
        }
        DposTransaction::MalformedMutation { selector } => dpos_mutation_action_gas(
            *selector,
            block_number,
            fix_claim_all_block_num,
            cornus_period,
        )
        .map(FinalChainGas::as_u64)
        .unwrap_or(0),
        DposTransaction::UnrecognizedInput | DposTransaction::MethodNotSupported => 0,
        DposTransaction::IsValidatorEligible(_)
        | DposTransaction::GetTotalEligibleVotesCount
        | DposTransaction::GetValidatorEligibleVotesCount(_) => DPOS_DEFAULT_METHOD_GAS,
        DposTransaction::GetValidator(_) => DPOS_GET_METHOD_GAS,
        DposTransaction::GetTotalDelegation(Ok(delegator)) => {
            let snapshot = snapshot.ok_or_else(|| {
                anyhow::anyhow!("getTotalDelegation gas snapshot is required for gas estimation")
            })?;
            dpos_total_delegation_storage_read_count(snapshot, *delegator)?
                .checked_mul(DPOS_BATCH_GET_REWARDS_GAS)
                .ok_or_else(|| anyhow::anyhow!("getTotalDelegation gas multiplication overflow"))?
        }
        DposTransaction::GetTotalDelegation(Err(_)) => 0,
        DposTransaction::GetDelegations(Ok(read)) => {
            let snapshot = snapshot.ok_or_else(|| {
                anyhow::anyhow!("getDelegations gas snapshot is required for gas estimation")
            })?;
            dpos_delegations_storage_read_count(snapshot, read.delegator, read.batch)?
                .checked_mul(DPOS_BATCH_GET_REWARDS_GAS)
                .ok_or_else(|| anyhow::anyhow!("getDelegations gas multiplication overflow"))?
        }
        DposTransaction::GetDelegations(Err(_)) => 0,
        DposTransaction::GetValidators(Ok(batch)) => {
            let snapshot = snapshot.ok_or_else(|| {
                anyhow::anyhow!("getValidators gas snapshot is required for gas estimation")
            })?;
            let items = dpos_batch_items_count(
                snapshot.validator_order.len() as u64,
                *batch,
                DPOS_GET_VALIDATORS_MAX_COUNT as u64,
            )?;
            items
                .checked_mul(DPOS_BATCH_GET_REWARDS_GAS)
                .ok_or_else(|| anyhow::anyhow!("getValidators gas multiplication overflow"))?
        }
        DposTransaction::GetValidators(Err(_)) => 0,
        DposTransaction::GetValidatorsFor(Ok(_)) => (DPOS_GET_VALIDATORS_MAX_COUNT as u64)
            .checked_mul(DPOS_BATCH_GET_REWARDS_GAS)
            .ok_or_else(|| anyhow::anyhow!("getValidatorsFor gas multiplication overflow"))?,
        DposTransaction::GetValidatorsFor(Err(_)) => 0,
        DposTransaction::GetUndelegations(Ok(read)) => {
            let snapshot = snapshot.ok_or_else(|| {
                anyhow::anyhow!("getUndelegations gas snapshot is required for gas estimation")
            })?;
            dpos_undelegations_storage_read_count(snapshot, read.delegator, read.batch)?
                .checked_mul(DPOS_BATCH_GET_REWARDS_GAS)
                .ok_or_else(|| anyhow::anyhow!("getUndelegations gas multiplication overflow"))?
        }
        DposTransaction::GetUndelegations(Err(_)) => 0,
        DposTransaction::GetUndelegationsV2(_) if block_number < cornus_period => 0,
        DposTransaction::GetUndelegationsV2(Ok(read)) => {
            let snapshot = snapshot.ok_or_else(|| {
                anyhow::anyhow!("getUndelegationsV2 gas snapshot is required for gas estimation")
            })?;
            dpos_undelegations_v2_storage_read_count(snapshot, read.delegator, read.batch)?
                .checked_mul(DPOS_BATCH_GET_REWARDS_GAS)
                .ok_or_else(|| anyhow::anyhow!("getUndelegationsV2 gas multiplication overflow"))?
        }
        DposTransaction::GetUndelegationsV2(Err(_)) => 0,
        DposTransaction::GetUndelegationV2(_) if block_number >= cornus_period => {
            DPOS_GET_METHOD_GAS
        }
        DposTransaction::GetUndelegationV2(_) => 0,
        DposTransaction::PhalaenopsisEscrowTransfer => DPOS_PHALA_ESCROW_TRANSFER_GAS,
        DposTransaction::Register(_) => DPOS_REGISTER_VALIDATOR_GAS,
        DposTransaction::Delegate { .. } => DPOS_DELEGATE_GAS,
        DposTransaction::Undelegate { .. } => DPOS_UNDELEGATE_GAS,
        DposTransaction::ConfirmUndelegate { .. } => DPOS_DEFAULT_METHOD_GAS,
        DposTransaction::CancelUndelegate { .. } => DPOS_UNDELEGATE_GAS,
        DposTransaction::UndelegateV2 { .. } => DPOS_UNDELEGATE_GAS,
        DposTransaction::ConfirmUndelegateV2 { .. } => DPOS_DEFAULT_METHOD_GAS,
        DposTransaction::CancelUndelegateV2 { .. } => DPOS_UNDELEGATE_GAS,
        DposTransaction::Redelegate { .. } => DPOS_REDELEGATE_GAS,
        DposTransaction::ClaimRewards { .. } => DPOS_CLAIM_REWARDS_GAS,
        DposTransaction::ClaimCommissionRewards { .. } => DPOS_CLAIM_COMMISSION_REWARDS_GAS,
        DposTransaction::SetValidatorInfo { .. } => DPOS_SET_VALIDATOR_INFO_GAS,
        DposTransaction::SetCommission { .. } => DPOS_SET_COMMISSION_GAS,
    };
    Ok(gas.into())
}

/// Returns whether the DPoS mutation accepts value under the current ABI.
pub(super) fn dpos_transaction_is_payable(dpos_tx: &DposTransaction) -> bool {
    matches!(
        dpos_tx,
        DposTransaction::Register(_)
            | DposTransaction::Delegate { .. }
            | DposTransaction::PhalaenopsisEscrowTransfer
            | DposTransaction::MalformedMutation {
                selector: DPOS_REGISTER_VALIDATOR_SELECTOR | DPOS_DELEGATE_SELECTOR,
            }
    )
}

/// Returns whether the selector accepts value under the current DPoS ABI.
pub(super) fn dpos_selector_is_payable(selector: [u8; 4]) -> bool {
    matches!(
        selector,
        DPOS_REGISTER_VALIDATOR_SELECTOR
            | DPOS_DELEGATE_SELECTOR
            | DPOS_PHALA_ESCROW_TRANSFER_SELECTOR
    )
}

/// Returns whether a selector belongs to the Rust-owned DPoS mutation surface.
pub(super) fn is_dpos_mutation_selector(selector: [u8; 4]) -> bool {
    matches!(
        selector,
        DPOS_CLAIM_REWARDS_SELECTOR
            | DPOS_CLAIM_COMMISSION_REWARDS_SELECTOR
            | DPOS_SET_VALIDATOR_INFO_SELECTOR
            | DPOS_SET_COMMISSION_SELECTOR
            | DPOS_CLAIM_ALL_REWARDS_SELECTOR
            | DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR
            | DPOS_REGISTER_VALIDATOR_SELECTOR
            | DPOS_DELEGATE_SELECTOR
            | DPOS_UNDELEGATE_SELECTOR
            | DPOS_CONFIRM_UNDELEGATE_SELECTOR
            | DPOS_CANCEL_UNDELEGATE_SELECTOR
            | DPOS_UNDELEGATE_V2_SELECTOR
            | DPOS_CONFIRM_UNDELEGATE_V2_SELECTOR
            | DPOS_CANCEL_UNDELEGATE_V2_SELECTOR
            | DPOS_REDELEGATE_SELECTOR
            | DPOS_PHALA_ESCROW_TRANSFER_SELECTOR
    )
}

/// Returns whether a selector belongs to the fixed-gas delayed eligibility surface.
pub(super) fn is_dpos_eligibility_read_selector(selector: [u8; 4]) -> bool {
    matches!(
        selector,
        DPOS_IS_VALIDATOR_ELIGIBLE_SELECTOR
            | DPOS_GET_TOTAL_ELIGIBLE_VOTES_SELECTOR
            | DPOS_GET_VALIDATOR_ELIGIBLE_VOTES_SELECTOR
    )
}

/// Returns whether a selector belongs to the fixed-gas exact-state singleton reads.
pub(super) fn is_dpos_fixed_singleton_read_selector(selector: [u8; 4]) -> bool {
    matches!(
        selector,
        DPOS_GET_VALIDATOR_SELECTOR | DPOS_GET_UNDELEGATION_V2_SELECTOR
    )
}

/// Returns whether a selector is the variable-gas exact-state delegation-total read.
pub(super) fn is_dpos_total_delegation_read_selector(selector: [u8; 4]) -> bool {
    selector == DPOS_GET_TOTAL_DELEGATION_SELECTOR
}

/// Returns whether a selector is the variable-gas exact-state delegation-page read.
pub(super) fn is_dpos_delegation_page_read_selector(selector: [u8; 4]) -> bool {
    selector == DPOS_GET_DELEGATIONS_SELECTOR
}

/// Returns whether a selector belongs to the dynamic validator-page read family.
pub(super) fn is_dpos_validator_page_read_selector(selector: [u8; 4]) -> bool {
    matches!(
        selector,
        DPOS_GET_VALIDATORS_SELECTOR | DPOS_GET_VALIDATORS_FOR_SELECTOR
    )
}

/// Returns whether a selector belongs to the live custody-backed page reads.
pub(super) fn is_dpos_undelegation_page_read_selector(selector: [u8; 4]) -> bool {
    matches!(
        selector,
        DPOS_GET_UNDELEGATIONS_SELECTOR | DPOS_GET_UNDELEGATIONS_V2_SELECTOR
    )
}

/// Returns the temporary Rust gas estimate for native non-DPoS read calls.
///
/// Native value transfers use the fixed transfer cost. Contract creation keeps
/// the existing RPC estimate test covered until broader EVM execution is ported
/// into Rust.
pub(super) fn native_call_gas_used(request: &FinalChainCallRequest) -> FinalChainGas {
    if request.receiver.is_none() && !request.input.is_empty() {
        return CONTRACT_CREATION_ESTIMATE_GAS.into();
    }
    VALUE_TRANSFER_GAS.into()
}
