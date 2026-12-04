//! Executes legacy native envelopes and produces receipts and ordered gas totals.

use super::legacy_transaction_admission::LegacyNativeAdmission;
use super::*;

impl FinalChain {
    pub(super) fn execute_native_transactions_from_state_with_delayed(
        &self,
        block_number: FinalChainBlockNumber,
        transactions: &[FinalizationTransaction],
        mut accounts: HashMap<[u8; 20], Account>,
        mut dpos_snapshot: DposSnapshot,
        cleanup_slashing: bool,
        delayed: (
            Option<&crate::native_session::frozen_eligibility::FrozenEligibility>,
            bool,
        ),
    ) -> Result<NativeExecution, anyhow::Error> {
        let (delayed_view, pending_context) = delayed;
        let mut receipts = Vec::with_capacity(transactions.len());
        let mut transaction_fees = Vec::with_capacity(transactions.len());
        let mut cumulative_gas_used = FinalChainGas::ZERO;
        let head_block_number = self.last_block_number_typed()?;
        // Legacy RequiredGas counts live delegator membership. Delegation delay
        // applies to eligibility reads, not to DPoS mutation gas accounting.
        let mut dpos_gas_snapshot = dpos_snapshot.clone();
        // Loaded lazily only when a slashing read transaction appears. Once
        // loaded, this remains frozen for the whole block so a proof earlier in
        // the transaction stream is not visible to a later read transaction.
        let mut slashing_read_snapshot = None;
        // Loaded lazily only when a DPoS eligibility read appears. Legacy
        // precompile reads use the delayed reader published after the preceding
        // block, so mutations earlier in this block must remain invisible.
        let mut dpos_eligibility_read_snapshot = None;
        let delayed_snapshot_block = FinalChainBlockNumber::new(
            head_block_number
                .as_u64()
                .saturating_sub(self.dpos_delegation_delay),
        );
        let slashing_validator_snapshot = {
            let snapshots = self
                .dpos_snapshots
                .lock()
                .map_err(|_| anyhow::anyhow!("final-chain DPoS snapshot lock poisoned"))?;
            Some(
                snapshots
                    .get(&delayed_snapshot_block)
                    .cloned()
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "slashing delayed validator snapshot is unavailable at {}",
                            delayed_snapshot_block.as_u64()
                        )
                    })?,
            )
        };

        for transaction in transactions.iter() {
            let sender_was_present = accounts.contains_key(&transaction.sender);

            let LegacyNativeAdmission {
                value,
                skip_native_decode,
                contract_transaction,
                contract_payment_recipient,
                contract_nonpayable_value_failure,
                mut status_code,
                gas_used,
                gas_cost,
            } = self.prepare_legacy_native_transaction(
                block_number,
                transaction,
                &mut accounts,
                &dpos_snapshot,
                &dpos_gas_snapshot,
            )?;
            let mut contract_outcome = None;
            let mut staged_contract_payment: Option<([u8; 20], U256, bool)> = None;
            cumulative_gas_used = cumulative_gas_used
                .checked_add(gas_used)
                .ok_or_else(|| anyhow::anyhow!("cumulative gas used overflow"))?;

            if status_code == 1 {
                if contract_nonpayable_value_failure {
                    status_code = 0;
                } else if let Some(contract_tx) = contract_transaction {
                    let contract_tx_for_gas = contract_tx.clone();
                    let slashing_proof_call = matches!(
                        &contract_tx,
                        NativeContractTransaction::Slashing(
                            SlashingTransaction::CommitDoubleVotingProof(_)
                        )
                    );
                    if let Some(contract_recipient) = contract_payment_recipient
                        && !value.is_zero()
                    {
                        let recipient_existed = accounts.contains_key(&contract_recipient);
                        let sender = accounts
                            .entry(transaction.sender)
                            .or_insert_with(empty_account);
                        let sender_balance = *sender.balance.as_u256();
                        sender.balance.replace_after_mutation(
                            sender_balance
                                .checked_sub(value)
                                .ok_or_else(|| anyhow::anyhow!("contract payment underflow"))?,
                        );
                        let contract = accounts
                            .entry(contract_recipient)
                            .or_insert_with(empty_account);
                        let contract_balance = *contract.balance.as_u256();
                        contract.balance.replace_after_mutation(
                            contract_balance
                                .checked_add(value)
                                .ok_or_else(|| anyhow::anyhow!("contract balance overflow"))?,
                        );
                        staged_contract_payment =
                            Some((contract_recipient, value, recipient_existed));
                    }

                    contract_outcome = Some(match contract_tx {
                        NativeContractTransaction::Dpos(dpos_tx) => {
                            if let Some(outcome) = self
                                .bounded_legacy_claim_all_unpack_failure(block_number, transaction)
                            {
                                outcome
                            } else if FinalChain::is_dpos_mutation_transaction(&dpos_tx) {
                                self.apply_dpos_mutation_transaction(
                                    block_number,
                                    dpos_tx,
                                    &mut dpos_snapshot,
                                    &mut accounts,
                                )?
                            } else {
                                match dpos_tx {
                                    DposTransaction::GetTotalDelegation(read) => {
                                        self.apply_dpos_total_delegation_read(&dpos_snapshot, read)?
                                    }
                                    page_tx @ DposTransaction::GetDelegations(_) => {
                                        self.apply_dpos_delegation_page_read(&dpos_snapshot, page_tx)?
                                    }
                                    singleton_tx @ (DposTransaction::GetValidator(_)
                                    | DposTransaction::GetUndelegationV2(_)) => self
                                        .apply_dpos_fixed_singleton_read(
                                            &dpos_snapshot,
                                            block_number,
                                            singleton_tx,
                                        )?,
                                    page_tx @ (DposTransaction::GetValidators(_)
                                    | DposTransaction::GetValidatorsFor(_)) => self
                                        .apply_dpos_validator_page_read(
                                            &dpos_snapshot,
                                            block_number,
                                            page_tx,
                                        )?,
                                    page_tx @ (DposTransaction::GetUndelegations(_)
                                    | DposTransaction::GetUndelegationsV2(_)) => self
                                        .apply_dpos_undelegation_page_read(
                                            &dpos_snapshot,
                                            block_number,
                                            page_tx,
                                        )?,
                                    DposTransaction::IsValidatorEligible(Err(_))
                                    | DposTransaction::GetValidatorEligibleVotesCount(Err(_)) => {
                                        DposApplyOutcome::contract_failure()
                                    }
                                    eligibility_tx @ (DposTransaction::IsValidatorEligible(Ok(_))
                                    | DposTransaction::GetTotalEligibleVotesCount
                                    | DposTransaction::GetValidatorEligibleVotesCount(
                                        Ok(_),
                                    )) => {
                                        if let Some(view) = delayed_view {
                                            self.apply_physical_eligibility_read(view, delayed_snapshot_block, eligibility_tx)?
                                        } else {
                                        if dpos_eligibility_read_snapshot.is_none() {
                                            let effective_block = head_block_number
                                                .saturating_sub_distance(self.dpos_delegation_delay);
                                            dpos_eligibility_read_snapshot = Some((
                                                self.dpos_snapshot(head_block_number)?,
                                                effective_block,
                                            ));
                                        }
                                        let (snapshot, effective_block) =
                                            dpos_eligibility_read_snapshot.as_ref().ok_or_else(|| {
                                                anyhow::anyhow!("DPoS eligibility snapshot is missing")
                                            })?;
                                        self.apply_dpos_eligibility_read(
                                            snapshot,
                                            *effective_block,
                                            eligibility_tx,
                                        )?
                                        }
                                    }
                                    _ => unreachable!(
                                        "DPoS transaction classifier routed a mutation as a read"
                                    ),
                                }
                            }
                        }
                        NativeContractTransaction::Slashing(slashing_tx) => {
                            let physical = match (&slashing_tx, delayed_view) {
                                (SlashingTransaction::GetJailBlock(Ok(validator)), Some(view)) => {
                                    Some(DposApplyOutcome::success_with_return(
                                        abi_word_from_u64(
                                            view.state.jail_block(*validator)?.unwrap_or_default(),
                                        )
                                        .to_vec(),
                                    ))
                                }
                                (SlashingTransaction::GetJailedValidators, Some(view)) => {
                                    Some(DposApplyOutcome::success_with_return(
                                        encode_abi_address_array(&view.state.jailed_validators()?),
                                    ))
                                }
                                _ => None,
                            };
                            if let Some(outcome) = physical {
                                outcome
                            } else {
                                let needs_read_snapshot = matches!(
                                    &slashing_tx,
                                    SlashingTransaction::GetJailBlock(Ok(_))
                                        | SlashingTransaction::GetJailedValidators
                                );
                                anyhow::ensure!(
                                    !pending_context
                                        || !needs_read_snapshot
                                        || delayed_view.is_some(),
                                    "FINAL_CHAIN_DELAYED_VIEW_REQUIRED"
                                );
                                if needs_read_snapshot && slashing_read_snapshot.is_none() {
                                    // Legacy slashing reads use the delayed reader
                                    // published after the preceding block committed.
                                    slashing_read_snapshot =
                                        Some(self.dpos_snapshot(head_block_number)?);
                                }
                                self.apply_slashing_transaction(
                                    &mut dpos_snapshot,
                                    slashing_validator_snapshot.as_ref(),
                                    slashing_read_snapshot.as_ref(),
                                    block_number,
                                    slashing_tx,
                                )?
                            }
                        }
                    });
                    if let Some(outcome) = contract_outcome.as_mut() {
                        if outcome.status_code == 1 {
                            if let NativeContractTransaction::Dpos(dpos_tx) = &contract_tx_for_gas {
                                update_dpos_claim_gas_snapshot(&mut dpos_gas_snapshot, dpos_tx)?;
                            }
                            if slashing_proof_call {
                                let slashing_account = accounts
                                    .entry(SLASHING_CONTRACT_ADDRESS)
                                    .or_insert_with(empty_account);
                                if slashing_account.nonce.is_zero() {
                                    slashing_account.nonce = FinalChainNonce::from_u64(1);
                                }
                            }
                        }
                        status_code = outcome.status_code;
                        if outcome.status_code == 0
                            && let Some((recipient, staged_value, recipient_existed)) =
                                staged_contract_payment.take()
                        {
                            let sender = accounts
                                .entry(transaction.sender)
                                .or_insert_with(empty_account);
                            let sender_balance = *sender.balance.as_u256();
                            sender.balance.replace_after_mutation(
                                sender_balance.checked_add(staged_value).ok_or_else(|| {
                                    anyhow::anyhow!("contract payment rollback overflow")
                                })?,
                            );
                            let contract = accounts.entry(recipient).or_insert_with(empty_account);
                            let contract_balance = *contract.balance.as_u256();
                            contract.balance.replace_after_mutation(
                                contract_balance.checked_sub(staged_value).ok_or_else(|| {
                                    anyhow::anyhow!("contract payment rollback underflow")
                                })?,
                            );
                            if !recipient_existed {
                                accounts.remove(&recipient);
                            }
                        }
                    }
                } else {
                    let receiver_address = transaction.receiver.ok_or_else(|| {
                        anyhow::anyhow!("native value transfer missing receiver after validation")
                    })?;
                    if !skip_native_decode
                        && (receiver_address == DPOS_CONTRACT_ADDRESS
                            || (receiver_address == SLASHING_CONTRACT_ADDRESS
                                && self.magnolia_active(block_number)))
                    {
                        anyhow::bail!(
                            "Rust FinalChain::finalize unsupported native precompile transaction selector"
                        );
                    }
                    // Legacy EVM does not materialize a previously absent
                    // ordinary-call receiver when no value moves. This matters
                    // for calls to the slashing address before Magnolia, while
                    // the precompile is still unregistered.
                    if !value.is_zero() || accounts.contains_key(&receiver_address) {
                        let receiver = accounts
                            .entry(receiver_address)
                            .or_insert_with(empty_account);
                        let receiver_balance = *receiver.balance.as_u256();
                        receiver.balance.replace_after_mutation(
                            receiver_balance
                                .checked_add(value)
                                .ok_or_else(|| anyhow::anyhow!("receiver balance overflow"))?,
                        );
                    }
                }
            }
            if let Some(contract_outcome) = contract_outcome {
                // Native EOA transaction receipts do not retain contract return
                // bytes. They are intentionally consumed at this publication
                // boundary after read execution has completed successfully.
                let _code_retval = contract_outcome.code_retval;
                // Finalized receipts retain only status and logs. The exact
                // legacy mutation error remains available to call-style users.
                let _contract_error = contract_outcome.contract_error;
                receipts.push(NativeReceipt {
                    status_code: contract_outcome.status_code,
                    gas_used,
                    cumulative_gas_used,
                    logs: contract_outcome.logs,
                    new_contract_address: None,
                });
            } else {
                receipts.push(NativeReceipt {
                    status_code,
                    gas_used,
                    cumulative_gas_used,
                    logs: Vec::new(),
                    new_contract_address: None,
                });
            }
            // EIP-161 removes an account created only to process a failed
            // pre-Cornus transaction when it remains completely empty. Keep
            // Cornus materialization (nonce advancement) intact.
            if !sender_was_present
                && block_number < self.dpos_cornus_period
                && accounts
                    .get(&transaction.sender)
                    .is_some_and(|sender| sender == &empty_account())
            {
                accounts.remove(&transaction.sender);
            }
            transaction_fees.push((transaction.hash, DposTokenAmount::from(gas_cost)));
        }
        if cleanup_slashing {
            cleanup_slashing_jailed_validators(&mut dpos_snapshot, block_number);
        }

        Ok(NativeExecution {
            accounts,
            receipts,
            gas_used: cumulative_gas_used,
            transaction_fees,
            dpos_snapshot,
        })
    }
}
