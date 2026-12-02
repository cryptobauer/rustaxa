//! Replays an individual native precompile invocation from its concrete facts.

use super::*;

impl FinalChain {
    pub(super) fn replay_concrete_precompile_invocation(
        &self,
        block_number: FinalChainBlockNumber,
        invocation: &FinalChainConcreteInvocation,
        state: ConcreteNativeReplayState<'_>,
    ) -> Result<(), anyhow::Error> {
        let ConcreteNativeReplayState {
            dpos_snapshot,
            dpos_gas_snapshot,
            accounts,
            head_block_number,
            dpos_eligibility_read_snapshot,
            slashing_validator_snapshot,
            slashing_read_snapshot,
        } = state;

        anyhow::ensure!(
            invocation.call_type <= 3,
            "FINAL_CHAIN_CONCRETE_INVOCATION_CALL_TYPE_INVALID"
        );
        anyhow::ensure!(
            (invocation.disposition == FINAL_CHAIN_CONCRETE_INVOCATION_NORMAL
                && invocation.error.is_empty())
                || (invocation.disposition
                    == FINAL_CHAIN_CONCRETE_INVOCATION_OWN_FRAME_REVERTED
                    && !invocation.error.is_empty())
                || invocation.disposition
                    == crate::concrete_state_projection::FINAL_CHAIN_CONCRETE_INVOCATION_PARENT_FRAME_REVERTED,
            "FINAL_CHAIN_CONCRETE_INVOCATION_DISPOSITION_ERROR_MISMATCH"
        );
        let expected_logs = invocation
            .logs
            .iter()
            .map(|log| ReceiptLog {
                address: log.address,
                topics: log.topics.iter().map(|topic| topic.topic).collect(),
                data: log.data.clone(),
            })
            .collect::<Vec<_>>();
        let outcome = if invocation.contract == DPOS_CONTRACT_ADDRESS {
            let mut transaction = decode_dpos_transaction_for_execution(
                &invocation.input,
                invocation.caller,
                block_number,
                self.rewards_config.fix_claim_all_block_num,
                self.dpos_cornus_period,
                self.dpos_phalaenopsis_period,
            );
            let shared_admission = native_admission::supports_shared_admission(&transaction);
            let admission = if shared_admission {
                Some(self.native_invocation_admission(
                    &transaction,
                    block_number,
                    invocation.depth,
                    &BigUint::from_bytes_be(&invocation.value),
                    invocation.supplied_gas.into(),
                    Some(dpos_snapshot),
                )?)
            } else {
                None
            };
            // Recognized terminal failures must not narrow value merely to
            // reject it. Payable kernel arguments retain their full numeric value.
            if shared_admission {
                if let DposTransaction::Delegate { amount, .. } = &mut transaction {
                    *amount = BigUint::from_bytes_be(&invocation.value).to_bytes_be();
                }
            } else {
                Self::inject_dpos_transaction_value(
                    &mut transaction,
                    rustaxa_types::FinalChainTransactionValue::try_from_be_slice(
                        &invocation.value,
                    )?,
                );
            }
            let required = match &admission {
                Some(admission) => admission.required_gas,
                None => dpos_transaction_required_gas(
                    &transaction,
                    block_number,
                    self.rewards_config.fix_claim_all_block_num,
                    self.dpos_cornus_period,
                    if matches!(transaction, DposTransaction::ClaimAllRewards { .. }) {
                        Some(&*dpos_gas_snapshot)
                    } else {
                        Some(&*dpos_snapshot)
                    },
                )?,
            };
            anyhow::ensure!(
                invocation.required_gas == required.as_u64(),
                "FINAL_CHAIN_CONCRETE_INVOCATION_REQUIRED_GAS_MISMATCH"
            );
            let transaction_for_gas = transaction.clone();
            let outcome = if let Some(failure) = admission.and_then(|value| value.failure) {
                DposApplyOutcome::mutation_contract_failure(DposContractError::LegacyMessage(
                    failure.message().to_owned(),
                ))
            } else if invocation.supplied_gas < invocation.required_gas {
                DposApplyOutcome::contract_failure()
            } else if Self::is_dpos_mutation_transaction(&transaction) {
                self.apply_dpos_mutation_transaction(
                    block_number,
                    transaction,
                    dpos_snapshot,
                    accounts,
                )?
            } else {
                match transaction {
                    DposTransaction::GetTotalDelegation(read) => {
                        self.apply_dpos_total_delegation_read(dpos_snapshot, read)?
                    }
                    page @ DposTransaction::GetDelegations(_) => {
                        self.apply_dpos_delegation_page_read(dpos_snapshot, page)?
                    }
                    singleton @ (DposTransaction::GetValidator(_)
                    | DposTransaction::GetUndelegationV2(_)) => self
                        .apply_dpos_fixed_singleton_read(dpos_snapshot, block_number, singleton)?,
                    page @ (DposTransaction::GetValidators(_)
                    | DposTransaction::GetValidatorsFor(_)) => {
                        self.apply_dpos_validator_page_read(dpos_snapshot, block_number, page)?
                    }
                    page @ (DposTransaction::GetUndelegations(_)
                    | DposTransaction::GetUndelegationsV2(_)) => {
                        self.apply_dpos_undelegation_page_read(dpos_snapshot, block_number, page)?
                    }
                    DposTransaction::IsValidatorEligible(Err(_))
                    | DposTransaction::GetValidatorEligibleVotesCount(Err(_)) => {
                        DposApplyOutcome::contract_failure()
                    }
                    eligibility @ (DposTransaction::IsValidatorEligible(Ok(_))
                    | DposTransaction::GetTotalEligibleVotesCount
                    | DposTransaction::GetValidatorEligibleVotesCount(Ok(_))) => {
                        if dpos_eligibility_read_snapshot.is_none() {
                            let effective_block = head_block_number
                                .saturating_sub_distance(self.dpos_delegation_delay);
                            *dpos_eligibility_read_snapshot =
                                Some((self.dpos_snapshot(head_block_number)?, effective_block));
                        }
                        let (snapshot, effective_block) =
                            dpos_eligibility_read_snapshot.as_ref().ok_or_else(|| {
                                anyhow::anyhow!("DPoS eligibility snapshot is missing")
                            })?;
                        self.apply_dpos_eligibility_read(snapshot, *effective_block, eligibility)?
                    }
                    _ => anyhow::bail!("FINAL_CHAIN_CONCRETE_DPOS_INVOCATION_CLASS_INVALID"),
                }
            };
            if outcome.status_code == 1 && Self::is_dpos_mutation_transaction(&transaction_for_gas)
            {
                update_dpos_claim_gas_snapshot(dpos_gas_snapshot, &transaction_for_gas)?;
            }
            outcome
        } else if self.correction_stage_at(block_number).slashing_hard_error()
            && invocation.supplied_gas < slashing_required_gas(&invocation.input)
        {
            anyhow::ensure!(
                invocation.required_gas == slashing_required_gas(&invocation.input),
                "FINAL_CHAIN_CONCRETE_INVOCATION_REQUIRED_GAS_MISMATCH"
            );
            DposApplyOutcome::contract_failure()
        } else {
            let transaction = decode_slashing_transaction(&invocation.input)?;
            let required_gas = match transaction {
                SlashingTransaction::CommitDoubleVotingProof(_) => {
                    SLASHING_COMMIT_DOUBLE_VOTING_PROOF_GAS
                }
                SlashingTransaction::GetJailBlock(_) | SlashingTransaction::GetJailedValidators => {
                    SLASHING_GET_METHOD_GAS
                }
                SlashingTransaction::MethodNotSupported => 0,
            };
            anyhow::ensure!(
                invocation.required_gas == required_gas,
                "FINAL_CHAIN_CONCRETE_INVOCATION_REQUIRED_GAS_MISMATCH"
            );
            if invocation.supplied_gas < invocation.required_gas {
                DposApplyOutcome::contract_failure()
            } else {
                let needs_read_snapshot = matches!(
                    &transaction,
                    SlashingTransaction::GetJailBlock(Ok(_))
                        | SlashingTransaction::GetJailedValidators
                );
                if needs_read_snapshot && slashing_read_snapshot.is_none() {
                    *slashing_read_snapshot = Some(self.dpos_snapshot(head_block_number)?);
                }
                self.apply_slashing_transaction(
                    dpos_snapshot,
                    slashing_validator_snapshot,
                    slashing_read_snapshot.as_ref(),
                    block_number,
                    transaction,
                )?
            }
        };
        anyhow::ensure!(
            outcome.status_code == u8::from(invocation.error.is_empty()),
            "FINAL_CHAIN_CONCRETE_INVOCATION_STATUS_MISMATCH"
        );
        if let Some(error) = &outcome.contract_error {
            anyhow::ensure!(
                error.legacy_message() == invocation.error,
                "FINAL_CHAIN_CONCRETE_INVOCATION_ERROR_MISMATCH"
            );
        }
        anyhow::ensure!(
            outcome.code_retval == invocation.output,
            "FINAL_CHAIN_CONCRETE_INVOCATION_OUTPUT_MISMATCH"
        );
        anyhow::ensure!(
            outcome.logs == expected_logs,
            "FINAL_CHAIN_CONCRETE_INVOCATION_LOG_MISMATCH"
        );
        anyhow::ensure!(
            invocation.gas_used
                == if invocation.required_gas <= invocation.supplied_gas {
                    invocation.required_gas
                } else {
                    0
                },
            "FINAL_CHAIN_CONCRETE_INVOCATION_GAS_USED_MISMATCH"
        );
        Ok(())
    }
}
