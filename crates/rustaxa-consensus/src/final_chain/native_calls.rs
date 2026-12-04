//! Runs disposable historical native RPC calls over fixed account state.

use super::*;

impl FinalChain {
    /// Executes the Rust-backed transient call subset for FinalChain.
    ///
    /// DPoS mutations run against caller-owned clones of the requested
    /// finalized account and contract snapshots. Their outputs and logs are
    /// returned to the caller, while all account and DPoS changes are discarded.
    /// EVM-style failures are returned in the outcome so the C++ RPC layer can
    /// preserve its existing `ExecutionResult` handling.
    pub fn call(
        &self,
        request: FinalChainCallRequest,
    ) -> Result<FinalChainCallOutcome, anyhow::Error> {
        self.call_with_account_source(request, None)
    }

    pub(crate) fn dpos_call_uses_historical_accounts(request: &FinalChainCallRequest) -> bool {
        request.receiver == Some(DPOS_CONTRACT_ADDRESS)
            && request
                .input
                .get(..4)
                .and_then(|prefix| <[u8; 4]>::try_from(prefix).ok())
                .is_some_and(is_dpos_mutation_selector)
    }

    pub(crate) fn call_with_dpos_checkpoint(
        &self,
        request: FinalChainCallRequest,
        reader: &native_session::ConcreteCheckpointNativeStateRead<'_>,
    ) -> Result<FinalChainCallOutcome, anyhow::Error> {
        ensure!(
            request.receiver == Some(DPOS_CONTRACT_ADDRESS)
                && reader.identity().period
                    == if Self::dpos_call_uses_historical_accounts(&request) {
                        request.block_number
                    } else {
                        self.last_block_number_typed()?
                    },
            "PRODUCTION_DPOS_CALL_ACCOUNT_SCOPE_MISMATCH"
        );
        self.call_with_account_source(request, Some(reader))
    }

    pub(super) fn call_with_account_source(
        &self,
        request: FinalChainCallRequest,
        reader: Option<&dyn native_session::FinalChainNativeStateRead>,
    ) -> Result<FinalChainCallOutcome, anyhow::Error> {
        if Self::dpos_call_uses_historical_accounts(&request) {
            return match reader {
                Some(reader) => self.dpos_mutation_call_with_accounts(
                    request,
                    &mut CheckpointDposCallAccounts::new(reader),
                ),
                None => self.dpos_mutation_call(request),
            };
        }

        if let Some(outcome) = self.validate_call_funds_and_gas(&request, reader)? {
            return Ok(outcome);
        }

        if request.receiver == Some(SLASHING_CONTRACT_ADDRESS)
            && self.magnolia_active(request.block_number)
        {
            return self.slashing_call(request);
        }

        if request.receiver != Some(DPOS_CONTRACT_ADDRESS) {
            let gas_used = native_call_gas_used(&request);
            if request.gas_limit < gas_used {
                return Ok(FinalChainCallOutcome {
                    gas_used: request.gas_limit,
                    code_err: "out of gas".to_string(),
                    ..Default::default()
                });
            }
            return Ok(FinalChainCallOutcome {
                gas_used,
                ..Default::default()
            });
        }

        if request.input.len() < 4 {
            return Ok(FinalChainCallOutcome {
                gas_used: rustaxa_types::FinalChainGas::ZERO,
                code_err: "Rust FinalChain::call DPoS input is missing selector".to_string(),
                ..Default::default()
            });
        }

        let mut selector = [0u8; 4];
        selector.copy_from_slice(&request.input[..4]);
        if self.imported_state.is_some()
            && let Some(outcome) = self.imported_getter_call(&request)?
        {
            return Ok(outcome);
        }
        let gas_used = self.dpos_call_required_gas(&request, selector)?;
        if request.gas_limit < gas_used {
            return Ok(FinalChainCallOutcome {
                gas_used: request.gas_limit,
                code_err: "out of gas".to_string(),
                ..Default::default()
            });
        }

        if (is_dpos_eligibility_read_selector(selector)
            || is_dpos_fixed_singleton_read_selector(selector)
            || is_dpos_total_delegation_read_selector(selector)
            || is_dpos_delegation_page_read_selector(selector)
            || is_dpos_validator_page_read_selector(selector)
            || is_dpos_undelegation_page_read_selector(selector))
            && request.block_number >= self.dpos_cornus_period
            && !request.value.is_zero()
            && !dpos_selector_is_payable(selector)
        {
            return Ok(FinalChainCallOutcome {
                gas_used,
                code_err: "DPoS method is not payable".to_string(),
                ..Default::default()
            });
        }

        let code_retval = match selector {
            DPOS_IS_VALIDATOR_ELIGIBLE_SELECTOR => {
                let validator = match decode_abi_address_argument(
                    &request.input,
                    "isValidatorEligible(address)",
                ) {
                    Ok(validator) => validator,
                    Err(error) => {
                        return Ok(FinalChainCallOutcome {
                            gas_used,
                            code_err: error.to_string(),
                            ..Default::default()
                        });
                    }
                };
                let (snapshot, effective_block) =
                    self.dpos_eligibility_snapshot(request.block_number)?;
                abi_word_from_bool(self.dpos_validator_is_eligible(
                    &snapshot,
                    effective_block,
                    validator,
                ))
                .to_vec()
            }
            DPOS_GET_TOTAL_ELIGIBLE_VOTES_SELECTOR => {
                let (snapshot, effective_block) =
                    self.dpos_eligibility_snapshot(request.block_number)?;
                abi_word_from_u64(self.dpos_effective_total_vote_count(&snapshot, effective_block)?)
                    .to_vec()
            }
            DPOS_GET_VALIDATOR_ELIGIBLE_VOTES_SELECTOR => {
                let validator = match decode_abi_address_argument(
                    &request.input,
                    "getValidatorEligibleVotesCount(address)",
                ) {
                    Ok(validator) => validator,
                    Err(error) => {
                        return Ok(FinalChainCallOutcome {
                            gas_used,
                            code_err: error.to_string(),
                            ..Default::default()
                        });
                    }
                };
                let (snapshot, effective_block) =
                    self.dpos_eligibility_snapshot(request.block_number)?;
                abi_word_from_u64(self.dpos_effective_vote_count(
                    &snapshot,
                    effective_block,
                    validator,
                ))
                .to_vec()
            }
            DPOS_GET_VALIDATOR_SELECTOR => {
                let validator =
                    match decode_abi_address_argument(&request.input, "getValidator(address)") {
                        Ok(validator) => validator,
                        Err(error) => {
                            return Ok(FinalChainCallOutcome {
                                gas_used,
                                code_err: error.to_string(),
                                ..Default::default()
                            });
                        }
                    };
                match self.encode_dpos_validator(request.block_number, validator)? {
                    Some(output) => output,
                    None => {
                        return Ok(FinalChainCallOutcome {
                            gas_used,
                            code_err: "Validator does not exist".to_string(),
                            ..Default::default()
                        });
                    }
                }
            }
            DPOS_GET_VALIDATORS_SELECTOR => {
                let batch =
                    match decode_abi_u32_argument(&request.input, 4, "getValidators(uint32)") {
                        Ok(batch) => batch,
                        Err(error) => {
                            return Ok(FinalChainCallOutcome {
                                gas_used,
                                code_err: error.to_string(),
                                ..Default::default()
                            });
                        }
                    };
                self.encode_dpos_validators(request.block_number, batch)?
            }
            DPOS_GET_VALIDATORS_FOR_SELECTOR => {
                let read = match decode_dpos_validators_for_read(&request.input) {
                    Ok(read) => read,
                    Err(error) => {
                        return Ok(FinalChainCallOutcome {
                            gas_used,
                            code_err: error.to_string(),
                            ..Default::default()
                        });
                    }
                };
                self.encode_dpos_validators_for(request.block_number, read.owner, read.batch)?
            }
            DPOS_GET_TOTAL_DELEGATION_SELECTOR => {
                let delegator = match decode_abi_address_argument(
                    &request.input,
                    "getTotalDelegation(address)",
                ) {
                    Ok(delegator) => delegator,
                    Err(error) => {
                        return Ok(FinalChainCallOutcome {
                            gas_used,
                            code_err: error.to_string(),
                            ..Default::default()
                        });
                    }
                };
                self.encode_dpos_total_delegation(request.block_number, delegator)?
            }
            DPOS_GET_DELEGATIONS_SELECTOR => {
                let read = match decode_dpos_delegation_page_read(
                    &request.input,
                    "getDelegations(address,uint32)",
                ) {
                    Ok(read) => read,
                    Err(error) => {
                        return Ok(FinalChainCallOutcome {
                            gas_used,
                            code_err: error.to_string(),
                            ..Default::default()
                        });
                    }
                };
                self.encode_dpos_delegations(request.block_number, read.delegator, read.batch)?
            }
            DPOS_GET_UNDELEGATIONS_SELECTOR => {
                let read = match decode_dpos_undelegation_page_read(
                    &request.input,
                    "getUndelegations(address,uint32)",
                ) {
                    Ok(read) => read,
                    Err(error) => {
                        return Ok(FinalChainCallOutcome {
                            gas_used,
                            code_err: error.to_string(),
                            ..Default::default()
                        });
                    }
                };
                self.encode_dpos_undelegations(request.block_number, read.delegator, read.batch)?
            }
            DPOS_GET_UNDELEGATIONS_V2_SELECTOR => {
                if !self.is_on_cornus(request.block_number) {
                    return Ok(FinalChainCallOutcome {
                        gas_used,
                        code_err: "Method not supported".to_string(),
                        ..Default::default()
                    });
                }
                let read = match decode_dpos_undelegation_page_read(
                    &request.input,
                    "getUndelegationsV2(address,uint32)",
                ) {
                    Ok(read) => read,
                    Err(error) => {
                        return Ok(FinalChainCallOutcome {
                            gas_used,
                            code_err: error.to_string(),
                            ..Default::default()
                        });
                    }
                };
                self.encode_dpos_undelegations_v2(request.block_number, read.delegator, read.batch)?
            }
            DPOS_GET_UNDELEGATION_V2_SELECTOR => {
                if !self.is_on_cornus(request.block_number) {
                    return Ok(FinalChainCallOutcome {
                        gas_used,
                        code_err: "Method not supported".to_string(),
                        ..Default::default()
                    });
                }
                let decoded = (|| -> Result<DposUndelegationV2Read, anyhow::Error> {
                    let delegator = decode_abi_address_argument_with_offset(
                        &request.input,
                        4,
                        "getUndelegationV2 delegator",
                    )?;
                    let validator = decode_abi_address_argument_with_offset(
                        &request.input,
                        36,
                        "getUndelegationV2 validator",
                    )?;
                    let id = decode_abi_word_as_u64(&request.input, 68, "getUndelegationV2 id")?;
                    Ok(DposUndelegationV2Read {
                        delegator,
                        validator,
                        id,
                    })
                })();
                let decoded = match decoded {
                    Ok(decoded) => decoded,
                    Err(error) => {
                        return Ok(FinalChainCallOutcome {
                            gas_used,
                            code_err: error.to_string(),
                            ..Default::default()
                        });
                    }
                };
                match self.encode_dpos_undelegation_v2(
                    request.block_number,
                    decoded.delegator,
                    decoded.validator,
                    decoded.id,
                )? {
                    Some(output) => output,
                    None => {
                        return Ok(FinalChainCallOutcome {
                            gas_used,
                            code_err: "Undelegation does not exist".to_string(),
                            ..Default::default()
                        });
                    }
                }
            }
            _ => {
                return Ok(FinalChainCallOutcome {
                    gas_used,
                    code_err: format!(
                        "Rust FinalChain::call unsupported DPoS selector 0x{}",
                        selector_hex(selector)
                    ),
                    ..Default::default()
                });
            }
        };

        Ok(FinalChainCallOutcome {
            code_retval,
            gas_used,
            ..Default::default()
        })
    }
}
