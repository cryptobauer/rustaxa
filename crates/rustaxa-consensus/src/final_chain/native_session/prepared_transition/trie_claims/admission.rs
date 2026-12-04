//! Quotes fixed and iterable-dependent claim gas before reading business state.
use super::*;

pub(in crate::final_chain::native_session) fn prepare(
    owner: &FinalChain,
    request: &FinalChainNativeRequest,
    state: &dyn FinalChainNativeStateRead,
) -> NativeResult<(FinalChainGas, PreparedKind)> {
    let selector: [u8; 4] = request
        .input
        .get(..4)
        .and_then(|s| s.try_into().ok())
        .ok_or(FinalChainNativeSessionError::UnsupportedOperation)?;
    let period = request.period;
    let legacy = selector == DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR;
    if legacy && period >= owner.rewards_config.fix_claim_all_block_num {
        let kind = if period < owner.rewards_config.fix_redelegate_block_num && request.depth != 0 {
            PreparedKind::NestedCallRejected
        } else {
            PreparedKind::AbiFailure("no method with id: 0x09b72e00".into())
        };
        return Ok((FinalChainGas::ZERO, kind));
    }
    let mut transaction = decode_dpos_transaction_for_execution(
        &request.input,
        request.caller,
        period,
        owner.rewards_config.fix_claim_all_block_num,
        owner.dpos_cornus_period,
        owner.dpos_phalaenopsis_period,
    );
    let post_aspen = period >= owner.rewards_config.aspen_part_one_period;
    if legacy && post_aspen {
        transaction = DposTransaction::ClaimAllRewards {
            delegator: request.caller,
            batch: None,
        };
    } else if legacy && request.input.len() >= 36 {
        transaction = DposTransaction::ClaimAllRewards {
            delegator: request.caller,
            batch: Some(u32::from_be_bytes(
                request.input[32..36].try_into().expect("ABI word bounds"),
            )),
        };
    }
    let admission = owner
        .native_invocation_admission_with_gas(
            &transaction,
            period,
            request.depth,
            request.value.value(),
            request.supplied_gas,
            || {
                if let DposTransaction::ClaimAllRewards { delegator, batch } = transaction {
                    if !post_aspen && batch.is_none() {
                        anyhow::bail!("Taraxa claimAllRewards has no pre-Aspen argument");
                    }
                    let prefix = custody::delegator_validators_prefix(delegator);
                    let total = u64::from(count(state.raw_storage(
                        DPOS_CONTRACT_ADDRESS,
                        &custody::iterable_count_key(&prefix),
                    )?)?);
                    let n = match batch {
                        None => total,
                        Some(batch) => dpos_batch_items_count(
                            total,
                            batch,
                            DPOS_CLAIM_ALL_REWARDS_MAX_COUNT as u64,
                        )?,
                    };
                    return Ok((n * (DPOS_CLAIM_REWARDS_GAS + DPOS_BATCH_GET_REWARDS_GAS)).into());
                }
                dpos_transaction_required_gas(
                    &transaction,
                    period,
                    owner.rewards_config.fix_claim_all_block_num,
                    owner.dpos_cornus_period,
                    None,
                )
            },
        )
        .map_err(custody::map_kernel_error)?;
    use crate::final_chain::native_admission::NativeAdmissionFailure as Failure;
    let kind = match admission.failure {
        Some(Failure::InsufficientGas) => PreparedKind::InsufficientGas,
        Some(Failure::NestedBeforeFix) => PreparedKind::NestedCallRejected,
        Some(Failure::NonPayable) => PreparedKind::NonPayable,
        None if matches!(transaction, DposTransaction::MalformedMutation { .. }) => {
            PreparedKind::AbiFailure(format!(
                "abi: cannot marshal in to go type: length insufficient {} require 32",
                request.input.len() - 4
            ))
        }
        None => PreparedKind::SelectedCustody(transaction),
    };
    Ok((admission.required_gas, kind))
}

pub(super) fn count(read: ConcreteRead<Vec<u8>>) -> NativeResult<u32> {
    match read {
        ConcreteRead::Present(bytes) if !bytes.is_empty() => {
            Ok(u32::from_le_bytes(bytes.try_into().map_err(|_| {
                raw_integrity("claim-all count", "wrong width")
            })?))
        }
        _ => Ok(0),
    }
}
