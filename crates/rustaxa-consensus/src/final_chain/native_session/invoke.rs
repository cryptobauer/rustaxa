//! Execution of exact prepared native calls.

use super::*;

impl FinalChainNativeSession<'_> {
    /// Invokes the one exact prepared call.
    ///
    /// A mismatched request or quote leaves the valid preparation available for
    /// its original invocation. Normal terminal results consume the quote and
    /// sequence. Admitted execution runs the selected existing kernel against a
    /// cloned DPoS snapshot and invocation-local account overlay. The session
    /// advances semantic state only after exact ordered raw serialization
    /// succeeds; infrastructure or integrity failure poisons the session.
    pub fn invoke(
        &mut self,
        request: &FinalChainNativeRequest,
        quote: FinalChainNativeGasQuote,
        state: &dyn FinalChainNativeStateRead,
    ) -> std::result::Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
        if self.aborted {
            return Err(FinalChainNativeSessionError::Aborted);
        }
        if self.finished_rewards {
            return Err(FinalChainNativeSessionError::RewardsAlreadyFinished);
        }
        let Some(prepared) = self.prepared.as_ref() else {
            return Err(FinalChainNativeSessionError::NotPrepared);
        };
        if prepared.request != *request || prepared.quote != quote {
            return Err(FinalChainNativeSessionError::QuoteMismatch);
        }
        let Some(next_sequence) = self.next_sequence.checked_add(1) else {
            self.prepared = None;
            self.aborted = true;
            return Err(FinalChainNativeSessionError::Domain(
                "native invocation sequence overflow".to_owned(),
            ));
        };
        let prepared = prepared.clone();
        let invoke_admitted = !matches!(&prepared.kind, PreparedKind::InsufficientGas);
        if invoke_admitted {
            state.observe_stage(FinalChainNativeStageEvent::Phase {
                prepare: false,
                begin: true,
            });
        }

        let result = match prepared.kind {
            PreparedKind::Slashing(input) => self.invoke_slashing(&input, quote, state),
            terminal @ (PreparedKind::AbiFailure(_)
            | PreparedKind::NestedCallRejected
            | PreparedKind::NonPayable
            | PreparedKind::InsufficientGas
            | PreparedKind::EscrowTransfer) => terminal_result(terminal, quote),
            PreparedKind::SetCommission(prepared) => invoke_set_commission(
                prepared,
                quote,
                state,
                self.pending_period,
                CommissionPolicy {
                    frequency: self.final_chain.dpos_commission_change_frequency,
                    delta: self.final_chain.dpos_commission_change_delta,
                    extended: self.final_chain.magnolia_active(self.pending_period),
                },
                Some(&mut self.dpos_state),
            ),
            PreparedKind::LegacyClaimAll(prepared) => {
                self.invoke_legacy_claim_all(prepared, quote, state, request)
            }
            PreparedKind::ClaimAll(prepared) => self.invoke_claim_all(prepared, quote, state),
            PreparedKind::CurrentClaimAll(prepared) => {
                self.invoke_current_claim_all(prepared, quote, state)
            }
            PreparedKind::SelectedCustody(transaction) => {
                if matches!(transaction, DposTransaction::Register(_)) {
                    self.invoke_registration(transaction, quote, state, request)
                } else if matches!(transaction, DposTransaction::SetValidatorInfo { .. }) {
                    self.invoke_validator_info(transaction, quote, state)
                } else if claims::is_claim(&transaction) {
                    self.invoke_selected_claim(transaction, quote, state)
                } else {
                    self.invoke_selected_custody(transaction, quote, state)
                }
            }
            PreparedKind::Query {
                transaction,
                abi_data_len,
            } => self.invoke_query(transaction, abi_data_len, quote, state),
        };
        if invoke_admitted {
            state.observe_stage(FinalChainNativeStageEvent::Phase {
                prepare: false,
                begin: false,
            });
        }
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                self.prepared = None;
                self.aborted = true;
                return Err(error);
            }
        };
        self.prepared = None;
        if self.origin == NativeSessionOrigin::CurrentHistoricalTrace
            && let FinalChainNativeInvocationResult::Completed(outcome) = &result
        {
            self.trace_readers
                .borrow_mut()
                .record(&outcome.raw_mutations);
        }
        self.next_sequence = next_sequence;
        self.completed_input_invocation = Some(request.id);
        Ok(result)
    }
}

pub(super) struct CommissionPolicy {
    pub(super) frequency: u32,
    pub(super) delta: u16,
    pub(super) extended: bool,
}

pub(super) fn invoke_set_commission(
    prepared: Box<PreparedSetCommission>,
    quote: FinalChainNativeGasQuote,
    state: &dyn FinalChainNativeStateRead,
    period: FinalChainBlockNumber,
    policy: CommissionPolicy,
    snapshot: Option<&mut DposSnapshot>,
) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
    let current_validator = state.raw_storage(DPOS_CONTRACT_ADDRESS, &prepared.validator_key)?;
    let current_owner = state.raw_storage(DPOS_CONTRACT_ADDRESS, &prepared.owner_key)?;
    state.observe_stage(FinalChainNativeStageEvent::RawRead {
        address: DPOS_CONTRACT_ADDRESS,
        key: prepared.validator_key,
        value: &current_validator,
        semantic: true,
    });
    state.observe_stage(FinalChainNativeStageEvent::RawRead {
        address: DPOS_CONTRACT_ADDRESS,
        key: prepared.owner_key,
        value: &current_owner,
        semantic: true,
    });
    let DposTransaction::SetCommission {
        owner,
        validator,
        commission,
    } = prepared.transaction
    else {
        return Err(FinalChainNativeSessionError::Domain(
            "setCommission preparation retained another transaction".to_owned(),
        ));
    };
    if validator != prepared.validator {
        return Err(FinalChainNativeSessionError::RawIntegrity(
            "setCommission prepared validator identity changed".to_owned(),
        ));
    }
    let mut port = if let Some(snapshot) = snapshot.as_deref() {
        semantic_port::CheckpointJournalCommissionPort::from_authenticated_reads(
            snapshot,
            validator,
            &prepared.validator_read,
            &prepared.owner_read,
            &current_validator,
            &current_owner,
            policy.extended,
        )?
    } else {
        if prepared.validator_read != current_validator || prepared.owner_read != current_owner {
            return Err(FinalChainNativeSessionError::RawIntegrity(
                "setCommission raw observations changed after preparation".into(),
            ));
        }
        let normalized = match &current_owner {
            ConcreteRead::Present(bytes) => {
                prepared_transition::trie_registry::owner_address(bytes)
            }
            _ => [0; 20],
        };
        semantic_port::CheckpointJournalCommissionPort::from_reads(
            validator,
            &current_validator,
            &ConcreteRead::Present(normalized.to_vec()),
            policy.extended,
        )?
    };
    let outcome = semantic_port::apply_set_commission(
        &mut port,
        owner,
        commission,
        period,
        policy.frequency,
        policy.delta,
    )
    .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
    let status = if outcome.status_code == 1 {
        FinalChainNativeStatus::Success
    } else {
        FinalChainNativeStatus::ContractFailure {
            error: outcome
                .contract_error
                .as_ref()
                .map(DposContractError::legacy_message)
                .unwrap_or_default(),
        }
    };
    let mut raw_mutations = Vec::new();
    if outcome.status_code == 1 {
        let update = port.take_authenticated_update().ok_or_else(|| {
            FinalChainNativeSessionError::Domain(
                "setCommission kernel produced no authenticated update".to_owned(),
            )
        })?;
        let replacement = match snapshot {
            Some(snapshot) => {
                semantic_port::apply_authenticated_checkpoint_to_snapshot(snapshot, update)
                    .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?
            }
            None => update.replacement,
        };
        if replacement.is_empty() {
            return Err(FinalChainNativeSessionError::Domain(
                "setCommission serializer produced an empty put".to_owned(),
            ));
        }
        let mutation = FinalChainNativeRawMutation {
            address: DPOS_CONTRACT_ADDRESS,
            key: prepared.validator_key,
            expected: prepared.validator_read,
            operation: FinalChainNativeRawOperation::Put(
                FinalChainNativeRawValue::new(replacement)
                    .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?,
            ),
        };
        state.observe_stage(FinalChainNativeStageEvent::RawWrite(&mutation));
        raw_mutations.push(mutation);
    } else if port.take_authenticated_update().is_some() {
        return Err(FinalChainNativeSessionError::Domain(
            "setCommission failed kernel produced an authenticated update".to_owned(),
        ));
    }
    Ok(FinalChainNativeInvocationResult::Completed(
        FinalChainNativeOutcome {
            status,
            gas_used: quote.required_gas,
            output: outcome.code_retval,
            account_mutations: Vec::new(),
            raw_mutations,
            logs: outcome
                .logs
                .into_iter()
                .map(|log| FinalChainCallLog {
                    address: log.address,
                    topics: log.topics,
                    data: log.data,
                })
                .collect(),
        },
    ))
}

pub(super) fn terminal_result(
    kind: PreparedKind,
    quote: FinalChainNativeGasQuote,
) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
    match kind {
        PreparedKind::AbiFailure(error) => Ok(FinalChainNativeInvocationResult::Completed(
            FinalChainNativeOutcome {
                status: FinalChainNativeStatus::ContractFailure { error },
                gas_used: quote.required_gas,
                output: Vec::new(),
                account_mutations: Vec::new(),
                raw_mutations: Vec::new(),
                logs: Vec::new(),
            },
        )),
        PreparedKind::NestedCallRejected => Ok(FinalChainNativeInvocationResult::Completed(
            FinalChainNativeOutcome {
                status: FinalChainNativeStatus::ContractFailure {
                    error: "only top-level calls are allowed".to_owned(),
                },
                gas_used: quote.required_gas,
                output: Vec::new(),
                account_mutations: Vec::new(),
                raw_mutations: Vec::new(),
                logs: Vec::new(),
            },
        )),
        PreparedKind::NonPayable => Ok(FinalChainNativeInvocationResult::Completed(
            FinalChainNativeOutcome {
                status: FinalChainNativeStatus::ContractFailure {
                    error: "Method is not payable".to_owned(),
                },
                gas_used: FinalChainGas::ZERO,
                output: Vec::new(),
                account_mutations: Vec::new(),
                raw_mutations: Vec::new(),
                logs: Vec::new(),
            },
        )),
        PreparedKind::InsufficientGas => Ok(FinalChainNativeInvocationResult::InsufficientGas {
            required_gas: quote.required_gas,
        }),
        PreparedKind::EscrowTransfer => {
            // The frame already owns value transfer. This pure shared
            // kernel does not consult readers or modify either snapshot.
            let outcome = FinalChain::apply_dpos_escrow_transfer();
            Ok(FinalChainNativeInvocationResult::Completed(
                FinalChainNativeOutcome {
                    status: FinalChainNativeStatus::Success,
                    gas_used: quote.required_gas,
                    output: outcome.code_retval,
                    account_mutations: Vec::new(),
                    raw_mutations: Vec::new(),
                    logs: outcome
                        .logs
                        .into_iter()
                        .map(|log| FinalChainCallLog {
                            address: log.address,
                            topics: log.topics,
                            data: log.data,
                        })
                        .collect(),
                },
            ))
        }
        _ => Err(FinalChainNativeSessionError::UnsupportedOperation),
    }
}
