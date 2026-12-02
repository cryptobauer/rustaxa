//! Legacy native transaction admission, gas quotation, and sender charging.

use super::*;

/// Sender charge and validated inputs for legacy contract dispatch.
///
/// A rejected envelope records its gas cost and status for the receipt. The
/// dispatch fields retain the payment recipient and value checks for execution.
pub(super) struct LegacyNativeAdmission {
    pub(super) value: U256,
    pub(super) skip_native_decode: bool,
    pub(super) contract_transaction: Option<NativeContractTransaction>,
    pub(super) contract_payment_recipient: Option<[u8; 20]>,
    pub(super) contract_nonpayable_value_failure: bool,
    pub(super) status_code: u8,
    pub(super) gas_used: FinalChainGas,
    pub(super) gas_cost: U256,
}

impl FinalChain {
    /// Quotes native execution and charges the sender before contract dispatch.
    ///
    /// A stale nonce or insufficient full gas cap skips native calldata decoding.
    /// The result retains the charge and dispatch facts for the receipt and fee.
    pub(super) fn prepare_legacy_native_transaction(
        &self,
        block_number: FinalChainBlockNumber,
        transaction: &FinalizationTransaction,
        accounts: &mut HashMap<[u8; 20], Account>,
        dpos_snapshot: &DposSnapshot,
        dpos_gas_snapshot: &DposSnapshot,
    ) -> Result<LegacyNativeAdmission> {
        let gas_price = transaction.gas_price.as_u256();
        let value = transaction.value.as_u256();
        // Legacy transaction admission checks sender nonce and the complete
        // gas cap before decoding native-precompile calldata.  Preserve that
        // precedence so malformed/state-dependent calls cannot abort a block
        // when their sender cannot fund the cap (or the nonce is stale).
        let (sender_nonce, sender_balance) = accounts
            .get(&transaction.sender)
            .map(|sender| (sender.nonce.clone(), *sender.balance.as_u256()))
            .unwrap_or((FinalChainNonce::zero(), U256::zero()));
        let full_gas_affordable = gas_price
            .checked_mul(U256::from(transaction.gas_limit))
            .is_some_and(|cost| sender_balance >= cost);
        let slashing_action_unfunded = self.correction_stage_at(block_number).slashing_hard_error()
            && transaction.receiver == Some(SLASHING_CONTRACT_ADDRESS)
            && self.magnolia_active(block_number)
            && transaction.gas_limit.as_u64()
                < intrinsic_gas(&transaction.data, false)?
                    .saturating_add(slashing_required_gas(&transaction.data));
        let skip_native_decode = (transaction.receiver == Some(DPOS_CONTRACT_ADDRESS)
            || transaction.receiver == Some(SLASHING_CONTRACT_ADDRESS))
            && (sender_nonce > transaction.nonce
                || !full_gas_affordable
                || slashing_action_unfunded);
        let mut contract_transaction = if skip_native_decode {
            None
        } else if transaction.receiver == Some(DPOS_CONTRACT_ADDRESS) {
            Some(NativeContractTransaction::Dpos(
                decode_dpos_transaction_for_execution(
                    &transaction.data,
                    transaction.sender,
                    block_number,
                    self.rewards_config.fix_claim_all_block_num,
                    self.dpos_cornus_period,
                    self.dpos_phalaenopsis_period,
                ),
            ))
        } else if transaction.receiver == Some(SLASHING_CONTRACT_ADDRESS)
            && self.magnolia_active(block_number)
        {
            Some(NativeContractTransaction::Slashing(
                decode_slashing_transaction(&transaction.data)?,
            ))
        } else if transaction.receiver == Some(SLASHING_CONTRACT_ADDRESS) {
            // Before Magnolia the slashing precompile is not registered.
            // Legacy EVM therefore treats calldata to this address as an
            // ordinary empty-account call: intrinsic gas only, successful
            // value transfer, and no contract method execution.
            None
        } else if !transaction.data.is_empty() || transaction.receiver.is_none() {
            anyhow::bail!(
                "Rust FinalChain::finalize currently supports only native value transfers and selected DPoS/slashing actions"
            );
        } else {
            None
        };
        if let Some(NativeContractTransaction::Dpos(dpos_tx)) = contract_transaction.as_mut() {
            Self::inject_dpos_transaction_value(dpos_tx, transaction.value);
        }
        let dpos_value_transfer_allowed = contract_transaction.as_ref().is_some_and(|tx| {
            matches!(tx, NativeContractTransaction::Dpos(_))
                && (block_number < self.dpos_cornus_period
                    || matches!(tx, NativeContractTransaction::Dpos(dpos_tx) if dpos_transaction_is_payable(dpos_tx)))
        });
        let slashing_value_transfer_allowed = slashing_action_unfunded
            || contract_transaction.as_ref().is_some_and(|contract_tx| {
                matches!(
                    contract_tx,
                    NativeContractTransaction::Slashing(
                        SlashingTransaction::CommitDoubleVotingProof(_)
                            | SlashingTransaction::GetJailBlock(_)
                            | SlashingTransaction::GetJailedValidators
                    )
                )
            });
        let contract_payment_recipient = if dpos_value_transfer_allowed {
            Some(DPOS_CONTRACT_ADDRESS)
        } else if slashing_value_transfer_allowed {
            Some(SLASHING_CONTRACT_ADDRESS)
        } else {
            None
        };
        let contract_nonpayable_value_failure = !value.is_zero()
            && contract_transaction.is_some()
            && contract_payment_recipient.is_none();
        let intrinsic_gas: FinalChainGas = intrinsic_gas(&transaction.data, false)?.into();
        let required_gas = if slashing_action_unfunded {
            slashing_required_gas(&transaction.data).into()
        } else if contract_nonpayable_value_failure {
            FinalChainGas::ZERO
        } else if let Some(contract_transaction) = contract_transaction.as_ref() {
            match contract_transaction {
                NativeContractTransaction::Dpos(dpos_transaction) => {
                    let gas_snapshot =
                        if matches!(dpos_transaction, DposTransaction::ClaimAllRewards { .. }) {
                            dpos_gas_snapshot
                        } else {
                            dpos_snapshot
                        };
                    dpos_transaction_required_gas(
                        dpos_transaction,
                        block_number,
                        self.rewards_config.fix_claim_all_block_num,
                        self.dpos_cornus_period,
                        Some(gas_snapshot),
                    )?
                }
                NativeContractTransaction::Slashing(slashing_transaction) => {
                    match slashing_transaction {
                        SlashingTransaction::CommitDoubleVotingProof(_) => {
                            SLASHING_COMMIT_DOUBLE_VOTING_PROOF_GAS.into()
                        }
                        SlashingTransaction::GetJailBlock(_)
                        | SlashingTransaction::GetJailedValidators => {
                            SLASHING_GET_METHOD_GAS.into()
                        }
                        SlashingTransaction::MethodNotSupported => FinalChainGas::ZERO,
                    }
                }
            }
        } else {
            FinalChainGas::ZERO
        };
        let required_gas = intrinsic_gas
            .checked_add(required_gas)
            .ok_or_else(|| anyhow::anyhow!("required gas overflow"))?;

        let status_code;
        let advance_nonce;
        let gas_used;
        let gas_cost;
        {
            let sender = accounts
                .entry(transaction.sender)
                .or_insert_with(empty_account);
            let sender_balance = *sender.balance.as_u256();
            // Legacy execution treats an unaffordable full gas cap as a failed
            // transaction, but still consumes the affordable portion of the
            // gas budget.  The big-int implementation also has no overflow
            // failure for this comparison: a wrapped/overflowing cap is simply
            // unaffordable.  Keep the full-cap value optional so U256 overflow
            // follows that same path instead of aborting finalization.
            let full_gas_cost = gas_price.checked_mul(U256::from(transaction.gas_limit));
            let full_gas_affordable = full_gas_cost.is_some_and(|cost| sender_balance >= cost);
            if sender.nonce > transaction.nonce || !full_gas_affordable {
                status_code = 0;
                gas_used =
                    affordable_gas(*sender.balance.as_u256(), gas_price, transaction.gas_limit);
                // Cornus advances a sender nonce for every non-stale
                // transaction, including one that cannot afford its full gas
                // cap.  Earlier hardforks retain the legacy no-advance rule.
                advance_nonce =
                    sender.nonce <= transaction.nonce && block_number >= self.dpos_cornus_period;
            } else {
                let full_gas_cost = full_gas_cost
                    .expect("full gas cost must exist when affordability was established");
                if transaction.gas_limit < intrinsic_gas {
                    status_code = 0;
                    gas_used = transaction.gas_limit;
                    // Legacy Cornus advances the sender nonce even when
                    // intrinsic gas validation fails. Earlier periods leave
                    // the nonce unchanged while still consuming the limit.
                    advance_nonce = block_number >= self.dpos_cornus_period;
                } else if contract_payment_recipient.is_some()
                    && !value.is_zero()
                    && sender_balance - full_gas_cost < value
                {
                    // Legacy reserves the complete gas cap before trying the value transfer.
                    status_code = 0;
                    gas_used = transaction.gas_limit;
                    advance_nonce = true;
                } else if transaction.gas_limit < required_gas {
                    status_code = 0;
                    gas_used = intrinsic_gas;
                    advance_nonce = true;
                } else {
                    gas_used = required_gas;
                    status_code = 1;
                    advance_nonce = true;
                }
            }

            gas_cost = transaction
                .gas_price
                .checked_fee(gas_used)
                .ok_or_else(|| anyhow::anyhow!("transaction gas cost overflow"))?;
            if status_code == 1 || advance_nonce {
                let charged_value = if status_code == 0
                    || contract_nonpayable_value_failure
                    || contract_payment_recipient.is_some()
                {
                    U256::zero()
                } else {
                    value
                };
                let total_cost = gas_cost
                    .checked_add(charged_value)
                    .ok_or_else(|| anyhow::anyhow!("transaction total cost overflow"))?;
                if sender_balance < total_cost {
                    anyhow::bail!(
                        "Rust FinalChain::finalize cannot apply underfunded native transfer"
                    );
                }
                sender
                    .balance
                    .replace_after_mutation(sender_balance - total_cost);
                sender.nonce = transaction.nonce.next();
            } else {
                sender
                    .balance
                    .replace_after_mutation(sender_balance.saturating_sub(gas_cost));
            }
        };

        Ok(LegacyNativeAdmission {
            value,
            skip_native_decode,
            contract_transaction,
            contract_payment_recipient,
            contract_nonpayable_value_failure,
            status_code,
            gas_used,
            gas_cost,
        })
    }
}
