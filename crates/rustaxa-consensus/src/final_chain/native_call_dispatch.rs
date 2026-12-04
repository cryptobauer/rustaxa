//! Checks native RPC funds and selects DPoS or slashing execution.

use super::*;

impl FinalChain {
    /// Executes one DPoS mutation inside an atomic, non-persisted transaction envelope.
    ///
    /// The requested finalized account and DPoS snapshots are cloned before
    /// execution. Gas-cap and value affordability, intrinsic and action gas,
    /// Cornus payability, payable value transfer, ABI output, typed contract
    /// errors, and logs follow the native precompile path. The clones are
    /// dropped for every result, so calls never publish accounts, DPoS state,
    /// receipts, rewards, end-block effects, or storage writes.
    pub(super) fn dpos_mutation_call(
        &self,
        request: FinalChainCallRequest,
    ) -> Result<FinalChainCallOutcome, anyhow::Error> {
        if let Some(reader) = self.imported_concrete_reader()? {
            let identity = self.finalized_account_identity(request.block_number)?;
            let checkpoint = reader.into_retained_checkpoint(identity)?;
            let reader =
                native_session::ConcreteCheckpointNativeStateRead::new(&checkpoint, identity)?;
            return self.dpos_mutation_call_with_accounts(
                request,
                &mut CheckpointDposCallAccounts::new(&reader),
            );
        }
        let mut accounts = self.account_snapshot_map_at_block(request.block_number)?;
        self.dpos_mutation_call_with_accounts(request, &mut accounts)
    }

    pub(super) fn dpos_mutation_call_with_accounts(
        &self,
        request: FinalChainCallRequest,
        accounts: &mut (impl DposAccountPort + Clone),
    ) -> Result<FinalChainCallOutcome, anyhow::Error> {
        let mut selector = [0u8; 4];
        selector.copy_from_slice(&request.input[..4]);
        let mut dpos_snapshot = self.dpos_snapshot_at_finalized_block(request.block_number)?;
        let gas_price = request.gas_price.as_u256();
        let value = request.value.as_u256();

        let mut balance_after_gas_cap = None;
        if request.sender != [0u8; 20] {
            let sender_balance = call_account_balance(&accounts.account(request.sender)?.balance)?;
            let Some(gas_cap_cost) = gas_price.checked_mul(U256::from(request.gas_limit)) else {
                return Ok(FinalChainCallOutcome {
                    gas_used: affordable_gas(sender_balance, gas_price, request.gas_limit),
                    consensus_err: "insufficient balance to pay for gas".to_string(),
                    ..Default::default()
                });
            };
            if sender_balance < gas_cap_cost {
                return Ok(FinalChainCallOutcome {
                    gas_used: affordable_gas(sender_balance, gas_price, request.gas_limit),
                    consensus_err: "insufficient balance to pay for gas".to_string(),
                    ..Default::default()
                });
            }
            let remaining_balance = sender_balance - gas_cap_cost;
            accounts.subtract_balance(
                request.sender,
                &BigUint::from_bytes_be(&u256_to_big_endian(gas_cap_cost)),
            )?;
            balance_after_gas_cap = Some(remaining_balance);
        }

        let intrinsic_gas: FinalChainGas = intrinsic_gas(&request.input, false)?.into();
        if request.gas_limit < intrinsic_gas {
            return Ok(FinalChainCallOutcome {
                gas_used: request.gas_limit,
                consensus_err: "intrinsic gas too low".to_string(),
                ..Default::default()
            });
        }
        if balance_after_gas_cap.is_some_and(|balance| balance < value) {
            return Ok(FinalChainCallOutcome {
                gas_used: request.gas_limit,
                consensus_err: "insufficient balance for transfer".to_string(),
                ..Default::default()
            });
        }

        let mut dpos_tx = decode_dpos_transaction_for_execution(
            &request.input,
            request.sender,
            request.block_number,
            self.rewards_config.fix_claim_all_block_num,
            self.dpos_cornus_period,
            self.dpos_phalaenopsis_period,
        );
        let value_transfer_allowed =
            request.block_number < self.dpos_cornus_period || dpos_transaction_is_payable(&dpos_tx);
        let action_gas = if !value.is_zero() && !value_transfer_allowed {
            FinalChainGas::ZERO
        } else {
            dpos_transaction_required_gas(
                &dpos_tx,
                request.block_number,
                self.rewards_config.fix_claim_all_block_num,
                self.dpos_cornus_period,
                Some(&dpos_snapshot),
            )?
        };
        let gas_used = intrinsic_gas
            .checked_add(action_gas)
            .ok_or_else(|| anyhow::anyhow!("required call gas overflow"))?;
        if request.gas_limit < gas_used {
            return Ok(FinalChainCallOutcome {
                gas_used: intrinsic_gas,
                code_err: "out of gas".to_string(),
                ..Default::default()
            });
        }

        if matches!(dpos_tx, DposTransaction::UnrecognizedInput) {
            return Ok(FinalChainCallOutcome {
                gas_used: intrinsic_gas,
                code_err: format!("no method with id: 0x{}", selector_hex(selector)),
                ..Default::default()
            });
        }

        if !value.is_zero() && !value_transfer_allowed {
            return Ok(FinalChainCallOutcome {
                gas_used: intrinsic_gas,
                code_err: "Method is not payable".to_string(),
                ..Default::default()
            });
        }

        let malformed_error = match &dpos_tx {
            DposTransaction::MalformedMutation {
                selector: DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR,
            } => None,
            DposTransaction::MalformedMutation { selector } => Some(format!(
                "Rust FinalChain::call malformed DPoS mutation 0x{}",
                selector_hex(*selector)
            )),
            _ => None,
        };

        Self::inject_dpos_transaction_value(&mut dpos_tx, request.value);
        if value_transfer_allowed && !value.is_zero() {
            let amount = BigUint::from_bytes_be(&u256_to_big_endian(value));
            if request.sender != [0u8; 20] {
                accounts.subtract_balance(request.sender, &amount)?;
            }
            let contract_balance =
                call_account_balance(&accounts.account(DPOS_CONTRACT_ADDRESS)?.balance)?;
            contract_balance
                .checked_add(value)
                .ok_or_else(|| anyhow::anyhow!("DPoS contract balance overflow"))?;
            accounts.add_balance(DPOS_CONTRACT_ADDRESS, &amount)?;
        }

        let outcome = self.apply_dpos_mutation_transaction(
            request.block_number,
            dpos_tx,
            &mut dpos_snapshot,
            accounts,
        )?;
        if outcome.status_code == 0 {
            return Ok(FinalChainCallOutcome {
                gas_used,
                code_err: outcome
                    .contract_error
                    .map(|error| error.legacy_message())
                    .or(malformed_error)
                    .unwrap_or_default(),
                ..Default::default()
            });
        }

        Ok(FinalChainCallOutcome {
            code_retval: outcome.code_retval,
            logs: outcome
                .logs
                .into_iter()
                .map(|log| FinalChainCallLog {
                    address: log.address,
                    topics: log.topics,
                    data: log.data,
                })
                .collect(),
            gas_used,
            ..Default::default()
        })
    }

    pub(super) fn slashing_call(
        &self,
        request: FinalChainCallRequest,
    ) -> Result<FinalChainCallOutcome, anyhow::Error> {
        if request.input.len() < 4 {
            return Ok(FinalChainCallOutcome {
                gas_used: rustaxa_types::FinalChainGas::ZERO,
                code_err: "Rust FinalChain::call slashing input is missing selector".to_string(),
                ..Default::default()
            });
        }
        let mut selector = [0u8; 4];
        selector.copy_from_slice(&request.input[..4]);
        let gas_used = match selector {
            SLASHING_GET_JAIL_BLOCK_SELECTOR | SLASHING_GET_JAILED_VALIDATORS_SELECTOR => {
                SLASHING_GET_METHOD_GAS
            }
            SLASHING_COMMIT_DOUBLE_VOTING_PROOF_SELECTOR => SLASHING_COMMIT_DOUBLE_VOTING_PROOF_GAS,
            _ => 0,
        };
        if request.gas_limit.as_u64() < gas_used {
            return Ok(FinalChainCallOutcome {
                gas_used: request.gas_limit,
                code_err: "out of gas".to_string(),
                ..Default::default()
            });
        }
        if self
            .correction_stage_at(request.block_number)
            .slashing_hard_error()
            && selector == SLASHING_COMMIT_DOUBLE_VOTING_PROOF_SELECTOR
        {
            let _ = decode_slashing_transaction(&request.input)?;
        }
        let code_retval = match selector {
            SLASHING_GET_JAIL_BLOCK_SELECTOR => {
                let validator =
                    decode_abi_address_argument(&request.input, "getJailBlock(address)")?;
                match self.imported_eligibility(request.block_number)? {
                    Some((state, _)) => {
                        abi_word_from_u64(state.jail_block(validator)?.unwrap_or_default()).to_vec()
                    }
                    None => encode_slashing_jail_block(
                        &self.dpos_snapshot(request.block_number)?,
                        validator,
                    ),
                }
            }
            SLASHING_GET_JAILED_VALIDATORS_SELECTOR => {
                match self.imported_eligibility(request.block_number)? {
                    Some((state, _)) => encode_abi_address_array(&state.jailed_validators()?),
                    None => encode_slashing_jailed_validators(
                        &self.dpos_snapshot(request.block_number)?,
                    ),
                }
            }
            _ => {
                return Ok(FinalChainCallOutcome {
                    gas_used: gas_used.into(),
                    code_err: format!(
                        "Rust FinalChain::call unsupported slashing selector 0x{}",
                        selector_hex(selector)
                    ),
                    ..Default::default()
                });
            }
        };
        Ok(FinalChainCallOutcome {
            code_retval,
            gas_used: gas_used.into(),
            ..Default::default()
        })
    }

    /// Performs the account and intrinsic-gas checks needed before a read-only call.
    ///
    /// Validation failures are represented as call outcomes because C++ RPC
    /// expects EVM-style errors in `ExecutionResult`, while lock/overflow
    /// failures remain Rust errors.
    pub(super) fn validate_call_funds_and_gas(
        &self,
        request: &FinalChainCallRequest,
        reader: Option<&dyn native_session::FinalChainNativeStateRead>,
    ) -> Result<Option<FinalChainCallOutcome>, anyhow::Error> {
        if request.gas_limit.as_u64() < VALUE_TRANSFER_GAS {
            return Ok(Some(FinalChainCallOutcome {
                gas_used: request.gas_limit,
                code_err: "intrinsic gas too low".to_string(),
                ..Default::default()
            }));
        }

        if request.sender == [0u8; 20] {
            return Ok(None);
        }

        let balance = match reader {
            Some(reader) => call_account_balance(&reader.account(request.sender)?.balance)?,
            None => self
                .account(request.sender)?
                .map(|account| *account.balance.as_u256())
                .unwrap_or_default(),
        };
        let value = request.value.as_u256();
        if balance < value {
            return Ok(Some(FinalChainCallOutcome {
                gas_used: VALUE_TRANSFER_GAS.into(),
                consensus_err: "insufficient balance for transfer".to_string(),
                ..Default::default()
            }));
        }

        let gas_price = request.gas_price.as_u256();
        let gas_cost = gas_price
            .checked_mul(U256::from(request.gas_limit))
            .ok_or_else(|| anyhow::anyhow!("call gas limit cost overflow"))?;
        if balance < gas_cost {
            return Ok(Some(FinalChainCallOutcome {
                gas_used: VALUE_TRANSFER_GAS.into(),
                consensus_err: "insufficient balance to pay for gas".to_string(),
                ..Default::default()
            }));
        }

        Ok(None)
    }

    pub(super) fn dpos_call_required_gas(
        &self,
        request: &FinalChainCallRequest,
        selector: [u8; 4],
    ) -> Result<FinalChainGas, anyhow::Error> {
        if (is_dpos_eligibility_read_selector(selector)
            || is_dpos_fixed_singleton_read_selector(selector)
            || is_dpos_total_delegation_read_selector(selector)
            || is_dpos_delegation_page_read_selector(selector)
            || is_dpos_validator_page_read_selector(selector)
            || is_dpos_undelegation_page_read_selector(selector))
            && request.block_number >= self.dpos_cornus_period
            && !request.value.is_zero()
        {
            return Ok(FinalChainGas::ZERO);
        }
        if is_dpos_mutation_selector(selector) {
            if request.block_number >= self.dpos_cornus_period
                && !request.value.is_zero()
                && !dpos_selector_is_payable(selector)
            {
                return Ok(FinalChainGas::ZERO);
            }
            let dpos_tx = decode_dpos_transaction_for_execution(
                &request.input,
                request.sender,
                request.block_number,
                self.rewards_config.fix_claim_all_block_num,
                self.dpos_cornus_period,
                self.dpos_phalaenopsis_period,
            );
            return dpos_transaction_required_gas(
                &dpos_tx,
                request.block_number,
                self.rewards_config.fix_claim_all_block_num,
                self.dpos_cornus_period,
                match &dpos_tx {
                    DposTransaction::ClaimAllRewards { .. } => {
                        Some(self.dpos_snapshot_at_finalized_block(request.block_number)?)
                    }
                    _ => None,
                }
                .as_ref(),
            );
        }
        let gas = match selector {
            DPOS_IS_VALIDATOR_ELIGIBLE_SELECTOR
            | DPOS_GET_TOTAL_ELIGIBLE_VOTES_SELECTOR
            | DPOS_GET_VALIDATOR_ELIGIBLE_VOTES_SELECTOR => Ok(DPOS_DEFAULT_METHOD_GAS),
            DPOS_GET_VALIDATOR_SELECTOR => Ok(DPOS_GET_METHOD_GAS),
            DPOS_GET_VALIDATORS_SELECTOR => {
                let snapshot = self.dpos_snapshot_at_finalized_block(request.block_number)?;
                let Ok(batch) = decode_abi_u32_argument(&request.input, 4, "getValidators(uint32)")
                else {
                    return Ok(FinalChainGas::ZERO);
                };
                let items = dpos_batch_items_count(
                    snapshot.validator_order.len() as u64,
                    batch,
                    DPOS_GET_VALIDATORS_MAX_COUNT as u64,
                )?;
                items
                    .checked_mul(DPOS_BATCH_GET_REWARDS_GAS)
                    .ok_or_else(|| anyhow::anyhow!("getValidators gas multiplication overflow"))
            }
            DPOS_GET_VALIDATORS_FOR_SELECTOR => {
                self.dpos_snapshot_at_finalized_block(request.block_number)?;
                if decode_dpos_validators_for_read(&request.input).is_err() {
                    return Ok(FinalChainGas::ZERO);
                }
                (DPOS_GET_VALIDATORS_MAX_COUNT as u64)
                    .checked_mul(DPOS_BATCH_GET_REWARDS_GAS)
                    .ok_or_else(|| anyhow::anyhow!("getValidatorsFor gas multiplication overflow"))
            }
            DPOS_GET_TOTAL_DELEGATION_SELECTOR => {
                let snapshot = self.dpos_snapshot_at_finalized_block(request.block_number)?;
                let Ok(delegator) =
                    decode_abi_address_argument(&request.input, "getTotalDelegation(address)")
                else {
                    return Ok(FinalChainGas::ZERO);
                };
                let count = dpos_total_delegation_storage_read_count(&snapshot, delegator)?;
                count
                    .checked_mul(DPOS_BATCH_GET_REWARDS_GAS)
                    .ok_or_else(|| {
                        anyhow::anyhow!("getTotalDelegation gas multiplication overflow")
                    })
            }
            DPOS_GET_DELEGATIONS_SELECTOR => {
                let snapshot = self.dpos_snapshot_at_finalized_block(request.block_number)?;
                let read = match decode_dpos_delegation_page_read(
                    &request.input,
                    "getDelegations(address,uint32)",
                ) {
                    Ok(read) => read,
                    Err(_) => return Ok(FinalChainGas::ZERO),
                };
                let count =
                    dpos_delegations_storage_read_count(&snapshot, read.delegator, read.batch)?;
                count
                    .checked_mul(DPOS_BATCH_GET_REWARDS_GAS)
                    .ok_or_else(|| anyhow::anyhow!("getDelegations gas multiplication overflow"))
            }
            DPOS_GET_UNDELEGATIONS_V2_SELECTOR => {
                if !self.is_on_cornus(request.block_number) {
                    return Ok(FinalChainGas::ZERO);
                }
                let snapshot = self.dpos_snapshot_at_finalized_block(request.block_number)?;
                let Ok(read) = decode_dpos_undelegation_page_read(
                    &request.input,
                    "getUndelegationsV2(address,uint32)",
                ) else {
                    return Ok(FinalChainGas::ZERO);
                };
                let storage_reads = dpos_undelegations_v2_storage_read_count(
                    &snapshot,
                    read.delegator,
                    read.batch,
                )?;
                storage_reads
                    .checked_mul(DPOS_BATCH_GET_REWARDS_GAS)
                    .ok_or_else(|| {
                        anyhow::anyhow!("getUndelegationsV2 gas multiplication overflow")
                    })
            }
            DPOS_GET_UNDELEGATIONS_SELECTOR => {
                let snapshot = self.dpos_snapshot_at_finalized_block(request.block_number)?;
                let Ok(read) = decode_dpos_undelegation_page_read(
                    &request.input,
                    "getUndelegations(address,uint32)",
                ) else {
                    return Ok(FinalChainGas::ZERO);
                };
                let storage_reads =
                    dpos_undelegations_storage_read_count(&snapshot, read.delegator, read.batch)?;
                storage_reads
                    .checked_mul(DPOS_BATCH_GET_REWARDS_GAS)
                    .ok_or_else(|| anyhow::anyhow!("getUndelegations gas multiplication overflow"))
            }
            DPOS_GET_UNDELEGATION_V2_SELECTOR => {
                if self.is_on_cornus(request.block_number) {
                    Ok(DPOS_GET_METHOD_GAS)
                } else {
                    Ok(0)
                }
            }
            _ => Ok(0),
        }?;
        Ok(gas.into())
    }
}
