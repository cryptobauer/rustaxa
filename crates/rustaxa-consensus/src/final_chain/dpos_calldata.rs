//! Decodes native DPoS calldata with historical execution rules.

use super::*;

/// Decodes Rust-supported DPoS contract method payloads.
///
/// The function validates Solidity ABI shape and extracts the fields that affect
/// consensus-visible DPoS snapshots. Signature proof validation occurs in
/// apply, so malformed proofs are accepted here by ABI shape and turned into
/// contract-failure outcomes later during execution.
pub(super) fn decode_dpos_transaction(
    input: &[u8],
    owner: [u8; 20],
    block_number: FinalChainBlockNumber,
    fix_claim_all_block_num: FinalChainBlockNumber,
    cornus_period: FinalChainBlockNumber,
) -> Result<DposTransaction, anyhow::Error> {
    if input.len() < 4 {
        anyhow::bail!("Rust FinalChain::finalize DPoS transaction input is missing selector");
    }
    let mut selector = [0u8; 4];
    selector.copy_from_slice(&input[..4]);
    match selector {
        DPOS_CLAIM_REWARDS_SELECTOR => {
            let validator = decode_abi_address_argument(input, "claimRewards(address)")?;
            Ok(DposTransaction::ClaimRewards {
                delegator: owner,
                validator,
            })
        }
        DPOS_CLAIM_COMMISSION_REWARDS_SELECTOR => {
            let validator = decode_abi_address_argument(input, "claimCommissionRewards(address)")?;
            Ok(DposTransaction::ClaimCommissionRewards { owner, validator })
        }
        DPOS_SET_VALIDATOR_INFO_SELECTOR => {
            let (validator, description, endpoint) = decode_dpos_set_validator_info(input)?;
            Ok(DposTransaction::SetValidatorInfo {
                owner,
                validator,
                description,
                endpoint,
            })
        }
        DPOS_SET_COMMISSION_SELECTOR => {
            let validator = decode_abi_address_argument(input, "setCommission(address,uint16)")?;
            let commission = decode_abi_word_as_u16(input, 4 + 32, "setCommission commission")?;
            Ok(DposTransaction::SetCommission {
                owner,
                validator,
                commission,
            })
        }
        DPOS_CLAIM_ALL_REWARDS_SELECTOR => {
            if input.len() < 4 {
                anyhow::bail!("claimAllRewards input is malformed");
            }
            Ok(DposTransaction::ClaimAllRewards {
                delegator: owner,
                batch: None,
            })
        }
        DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR => {
            if block_number >= fix_claim_all_block_num {
                anyhow::bail!(
                    "Rust FinalChain::finalize unsupported DPoS selector 0x{}",
                    selector_hex(selector)
                );
            }
            if input.len() < 4 + 32 {
                anyhow::bail!("claimAllRewards(uint32) input is malformed");
            }
            let batch =
                decode_abi_word_as_canonical_u32(input, 4, "claimAllRewards(uint32) batch")?;
            Ok(DposTransaction::ClaimAllRewards {
                delegator: owner,
                batch: Some(batch),
            })
        }
        DPOS_REGISTER_VALIDATOR_SELECTOR => {
            let registration = decode_dpos_register_validator(input, owner)?;
            Ok(DposTransaction::Register(registration))
        }
        DPOS_DELEGATE_SELECTOR => {
            let validator = decode_abi_address_argument(input, "delegate(address)")?;
            Ok(DposTransaction::Delegate {
                delegator: owner,
                validator,
                amount: vec![],
            })
        }
        DPOS_UNDELEGATE_SELECTOR => {
            if input.len() < 4 + 2 * 32 {
                anyhow::bail!("undelegate input is shorter than selector plus ABI head");
            }
            let validator = decode_abi_address_argument(input, "undelegate(address,...)")?;
            let amount = decode_abi_word_as_vec(input, 4 + 32, "undelegate amount")?;
            Ok(DposTransaction::Undelegate {
                delegator: owner,
                validator,
                amount,
            })
        }
        DPOS_CONFIRM_UNDELEGATE_SELECTOR => {
            if input.len() < 4 + 32 {
                anyhow::bail!("confirmUndelegate input is shorter than selector plus ABI head");
            }
            let validator = decode_abi_address_argument(input, "confirmUndelegate(address)")?;
            Ok(DposTransaction::ConfirmUndelegate {
                delegator: owner,
                validator,
            })
        }
        DPOS_CANCEL_UNDELEGATE_SELECTOR => {
            if input.len() < 4 + 32 {
                anyhow::bail!("cancelUndelegate(input) is shorter than selector plus ABI head");
            }
            let validator = decode_abi_address_argument(input, "cancelUndelegate(address)")?;
            Ok(DposTransaction::CancelUndelegate {
                delegator: owner,
                validator,
            })
        }
        DPOS_UNDELEGATE_V2_SELECTOR => {
            if block_number < cornus_period {
                return Ok(DposTransaction::MethodNotSupported);
            }
            if input.len() < 4 + 2 * 32 {
                anyhow::bail!("undelegateV2 input is shorter than selector plus ABI head");
            }
            let validator = decode_abi_address_argument(input, "undelegateV2(address,...)")?;
            let amount = decode_abi_word_as_vec(input, 4 + 32, "undelegateV2 amount")?;
            Ok(DposTransaction::UndelegateV2 {
                delegator: owner,
                validator,
                amount,
            })
        }
        DPOS_CONFIRM_UNDELEGATE_V2_SELECTOR => {
            if block_number < cornus_period {
                return Ok(DposTransaction::MethodNotSupported);
            }
            if input.len() < 4 + 2 * 32 {
                anyhow::bail!("confirmUndelegateV2 input is shorter than selector plus ABI head");
            }
            let validator =
                decode_abi_address_argument(input, "confirmUndelegateV2(address,uint64)")?;
            let id = decode_abi_word_as_u64(input, 4 + 32, "confirmUndelegateV2 id")?;
            Ok(DposTransaction::ConfirmUndelegateV2 {
                delegator: owner,
                validator,
                id,
            })
        }
        DPOS_CANCEL_UNDELEGATE_V2_SELECTOR => {
            if block_number < cornus_period {
                return Ok(DposTransaction::MethodNotSupported);
            }
            if input.len() < 4 + 2 * 32 {
                anyhow::bail!("cancelUndelegateV2 input is shorter than selector plus ABI head");
            }
            let validator =
                decode_abi_address_argument(input, "cancelUndelegateV2(address,uint64)")?;
            let id = decode_abi_word_as_u64(input, 4 + 32, "cancelUndelegateV2 id")?;
            Ok(DposTransaction::CancelUndelegateV2 {
                delegator: owner,
                validator,
                id,
            })
        }
        DPOS_REDELEGATE_SELECTOR => {
            if input.len() < 4 + 3 * 32 {
                anyhow::bail!("reDelegate input is shorter than selector plus ABI head");
            }
            let from = decode_abi_address_argument_with_offset(input, 4, "reDelegate from")?;
            let to = decode_abi_address_argument_with_offset(input, 4 + 32, "reDelegate to")?;
            let amount = decode_abi_word_as_vec(input, 4 + 2 * 32, "reDelegate amount")?;
            Ok(DposTransaction::Redelegate {
                delegator: owner,
                from,
                to,
                amount,
            })
        }
        _ => {
            anyhow::bail!(
                "Rust FinalChain::finalize unsupported DPoS selector 0x{}",
                selector_hex(selector)
            )
        }
    }
}

pub(super) fn decode_dpos_transaction_for_execution(
    input: &[u8],
    owner: [u8; 20],
    block_number: FinalChainBlockNumber,
    fix_claim_all_block_num: FinalChainBlockNumber,
    cornus_period: FinalChainBlockNumber,
    phalaenopsis_period: FinalChainBlockNumber,
) -> DposTransaction {
    if input.len() < 4 {
        return DposTransaction::UnrecognizedInput;
    }

    let mut selector = [0u8; 4];
    selector.copy_from_slice(&input[..4]);
    if selector == DPOS_PHALA_ESCROW_TRANSFER_SELECTOR {
        return if input.len() == DPOS_PHALA_ESCROW_TRANSFER_SELECTOR.len()
            && block_number >= phalaenopsis_period
        {
            DposTransaction::PhalaenopsisEscrowTransfer
        } else {
            DposTransaction::UnrecognizedInput
        };
    }
    match selector {
        DPOS_IS_VALIDATOR_ELIGIBLE_SELECTOR => DposTransaction::IsValidatorEligible(
            decode_abi_address_argument(input, "isValidatorEligible(address)")
                .map_err(|error| error.to_string()),
        ),
        DPOS_GET_TOTAL_ELIGIBLE_VOTES_SELECTOR => DposTransaction::GetTotalEligibleVotesCount,
        DPOS_GET_VALIDATOR_ELIGIBLE_VOTES_SELECTOR => {
            DposTransaction::GetValidatorEligibleVotesCount(
                decode_abi_address_argument(input, "getValidatorEligibleVotesCount(address)")
                    .map_err(|error| error.to_string()),
            )
        }
        DPOS_GET_VALIDATOR_SELECTOR => DposTransaction::GetValidator(
            decode_abi_address_argument(input, "getValidator(address)")
                .map_err(|error| error.to_string()),
        ),
        DPOS_GET_TOTAL_DELEGATION_SELECTOR => DposTransaction::GetTotalDelegation(
            decode_abi_address_argument(input, "getTotalDelegation(address)")
                .map_err(|error| error.to_string()),
        ),
        DPOS_GET_DELEGATIONS_SELECTOR => DposTransaction::GetDelegations(
            decode_dpos_delegation_page_read(input, "getDelegations(address,uint32)")
                .map_err(|error| error.to_string()),
        ),
        DPOS_GET_VALIDATORS_SELECTOR => DposTransaction::GetValidators(
            decode_abi_u32_argument(input, 4, "getValidators(uint32)")
                .map_err(|error| error.to_string()),
        ),
        DPOS_GET_VALIDATORS_FOR_SELECTOR => DposTransaction::GetValidatorsFor(
            decode_dpos_validators_for_read(input).map_err(|error| error.to_string()),
        ),
        DPOS_GET_UNDELEGATIONS_SELECTOR => DposTransaction::GetUndelegations(
            decode_dpos_undelegation_page_read(input, "getUndelegations(address,uint32)")
                .map_err(|error| error.to_string()),
        ),
        DPOS_GET_UNDELEGATIONS_V2_SELECTOR => DposTransaction::GetUndelegationsV2(
            decode_dpos_undelegation_page_read(input, "getUndelegationsV2(address,uint32)")
                .map_err(|error| error.to_string()),
        ),
        DPOS_GET_UNDELEGATION_V2_SELECTOR => {
            let decoded = (|| -> Result<DposUndelegationV2Read, anyhow::Error> {
                Ok(DposUndelegationV2Read {
                    delegator: decode_abi_address_argument_with_offset(
                        input,
                        4,
                        "getUndelegationV2 delegator",
                    )?,
                    validator: decode_abi_address_argument_with_offset(
                        input,
                        36,
                        "getUndelegationV2 validator",
                    )?,
                    id: decode_abi_word_as_u64(input, 68, "getUndelegationV2 id")?,
                })
            })();
            DposTransaction::GetUndelegationV2(decoded.map_err(|error| error.to_string()))
        }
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
        | DPOS_REDELEGATE_SELECTOR => {
            if selector == DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR
                && block_number >= fix_claim_all_block_num
            {
                return DposTransaction::UnrecognizedInput;
            }
            decode_dpos_transaction(
                input,
                owner,
                block_number,
                fix_claim_all_block_num,
                cornus_period,
            )
            .unwrap_or(DposTransaction::MalformedMutation { selector })
        }
        _ => DposTransaction::UnrecognizedInput,
    }
}
