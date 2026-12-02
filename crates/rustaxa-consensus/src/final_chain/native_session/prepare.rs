//! Gas quoting and preparation of supported native calls.

use super::*;

impl FinalChainNativeSession<'_> {
    /// Prepares one exact supported native call and returns its gas quote.
    ///
    /// Nonzero value and insufficient-gas paths bind a terminal result before
    /// any raw read. Queries bind the current or frozen delayed session view.
    /// `setCommission` validates and retains its validator and owner observations
    /// during preparation. Selected custody calls defer raw and ordinary-account
    /// reads until invocation so business preflight errors preserve the
    /// reference read order. A selector-only `claimRewards` request binds its
    /// measured ABI failure after gas, depth and nonpayability admission; this
    /// path reads no state and does not admit other malformed claim shapes.
    /// The finite positive claim-all profile authenticates only its count for
    /// gas; invocation authenticates ordered items and both scalar transitions.
    pub fn prepare(
        &mut self,
        request: &FinalChainNativeRequest,
        state: &dyn FinalChainNativeStateRead,
    ) -> std::result::Result<FinalChainNativeGasQuote, FinalChainNativeSessionError> {
        self.completed_input_invocation = None;
        self.input_mutations.clear();
        self.input_aliases.clear();
        if self.aborted {
            return Err(FinalChainNativeSessionError::Aborted);
        }
        if self.finished_rewards {
            return Err(FinalChainNativeSessionError::RewardsAlreadyFinished);
        }
        if self.prepared.is_some() {
            return Err(FinalChainNativeSessionError::QuoteOutstanding);
        }
        self.validate_request(request)?;
        self.synchronize_borrowed_vrf(state)
            .inspect_err(|_| self.aborted = true)?;

        if request.contract == SLASHING_CONTRACT_ADDRESS {
            return self.prepare_slashing(request);
        }

        if (self.origin.is_claim_all_trace()
            || self.origin == NativeSessionOrigin::ClaimAllNonPayable)
            && request.input != DPOS_CLAIM_ALL_REWARDS_SELECTOR
        {
            self.aborted = true;
            return Err(FinalChainNativeSessionError::ClaimsScopeUnsupported);
        }

        // Pinned DPoS RequiredGas returns zero before selector lookup. Run
        // returns this ABI error before depth, value, or native state reads.
        // Go's historical "% b" formatting is a space-prefixed binary length.
        if request.input.len() < 4 {
            let quote = FinalChainNativeGasQuote {
                invocation: request.id,
                required_gas: FinalChainGas::ZERO,
            };
            self.prepared = Some(PreparedCall {
                request: request.clone(),
                quote,
                kind: PreparedKind::AbiFailure(format!(
                    "data too short ( {:b}ytes) for abi method lookup",
                    request.input.len()
                )),
            });
            return Ok(quote);
        }

        if request.input.starts_with(&DPOS_SET_VALIDATOR_INFO_SELECTOR) {
            return self.prepare_validator_info(request);
        }
        if request.input.starts_with(&DPOS_REGISTER_VALIDATOR_SELECTOR) {
            return self.prepare_registration(request);
        }
        if request
            .input
            .starts_with(&DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR)
        {
            let result = self.prepare_legacy_claim_all(request, state);
            if result.is_err() {
                self.aborted = true;
            }
            return result;
        }
        if request.input.starts_with(&DPOS_CLAIM_ALL_REWARDS_SELECTOR) {
            let result = self.prepare_claim_all(request, state);
            if result.is_err() {
                self.aborted = true;
            }
            return result;
        }
        if request.input.starts_with(&DPOS_REDELEGATE_SELECTOR) {
            return self.prepare_redelegate(request);
        }

        let mut transaction = decode_dpos_transaction_for_execution(
            &request.input,
            request.caller,
            request.period,
            self.final_chain.rewards_config.fix_claim_all_block_num,
            self.final_chain.dpos_cornus_period,
            self.final_chain.rewards_config.phalaenopsis_period,
        );
        // The exact escrow selector is absent from the ABI. Its activation and
        // exact-length exception are decided by the shared execution decoder.
        // Failed lookup precedes Cornus payability and never reads native rows.
        if matches!(transaction, DposTransaction::UnrecognizedInput)
            && request
                .input
                .starts_with(&DPOS_PHALA_ESCROW_TRANSFER_SELECTOR)
        {
            let quote = FinalChainNativeGasQuote {
                invocation: request.id,
                required_gas: FinalChainGas::ZERO,
            };
            self.prepared = Some(PreparedCall {
                request: request.clone(),
                quote,
                kind: if request.period < self.final_chain.rewards_config.fix_redelegate_block_num
                    && request.depth != 0
                {
                    PreparedKind::NestedCallRejected
                } else {
                    PreparedKind::AbiFailure(format!(
                        "no method with id: 0x{}",
                        request.input[..4]
                            .iter()
                            .map(|byte| format!("{byte:02x}"))
                            .collect::<String>()
                    ))
                },
            });
            return Ok(quote);
        }
        let validator = match &mut transaction {
            DposTransaction::SetCommission { validator, .. } => Some(*validator),
            DposTransaction::Delegate { amount, .. } => {
                *amount = request.value.value().to_bytes_be();
                None
            }
            DposTransaction::Undelegate { .. }
            | DposTransaction::Redelegate { .. }
            | DposTransaction::ConfirmUndelegate { .. }
            | DposTransaction::CancelUndelegate { .. }
            | DposTransaction::UndelegateV2 { .. }
            | DposTransaction::ConfirmUndelegateV2 { .. }
            | DposTransaction::CancelUndelegateV2 { .. }
            | DposTransaction::ClaimRewards { .. }
            | DposTransaction::ClaimCommissionRewards { .. }
            | DposTransaction::PhalaenopsisEscrowTransfer
            | DposTransaction::MethodNotSupported
            | DposTransaction::SetValidatorInfo { .. } => None,
            DposTransaction::MalformedMutation { selector }
                if request.input.len() == 4
                    && (*selector == DPOS_CLAIM_REWARDS_SELECTOR
                        || (self.final_chain.cacti_active(self.pending_period)
                            && self.final_chain.aspen_part_two_active(self.pending_period))) =>
            {
                None
            }
            transaction if query::is_query(transaction) => {
                let admission = match self.final_chain.native_invocation_admission(
                    transaction,
                    request.period,
                    request.depth,
                    request.value.value(),
                    request.supplied_gas,
                    Some(&self.dpos_state),
                ) {
                    Ok(value) => value,
                    Err(error) => {
                        self.aborted = true;
                        return Err(FinalChainNativeSessionError::Domain(error.to_string()));
                    }
                };
                let quote = FinalChainNativeGasQuote {
                    invocation: request.id,
                    required_gas: admission.required_gas,
                };
                if let Some(failure) = admission.failure {
                    use super::super::native_admission::NativeAdmissionFailure as Failure;
                    self.prepared = Some(PreparedCall {
                        request: request.clone(),
                        quote,
                        kind: match failure {
                            Failure::InsufficientGas => PreparedKind::InsufficientGas,
                            Failure::NestedBeforeFix => PreparedKind::NestedCallRejected,
                            Failure::NonPayable => PreparedKind::NonPayable,
                        },
                    });
                } else {
                    self.prepared = Some(PreparedCall {
                        request: request.clone(),
                        quote,
                        kind: PreparedKind::Query {
                            transaction: (*transaction).clone(),
                            abi_data_len: request.input.len().saturating_sub(4),
                        },
                    });
                }
                return Ok(quote);
            }
            _ => return Err(FinalChainNativeSessionError::UnsupportedOperation),
        };

        let admission = match self.final_chain.native_invocation_admission(
            &transaction,
            request.period,
            request.depth,
            request.value.value(),
            request.supplied_gas,
            None,
        ) {
            Ok(value) => value,
            Err(error) => {
                self.aborted = true;
                return Err(FinalChainNativeSessionError::Domain(error.to_string()));
            }
        };
        let quote = FinalChainNativeGasQuote {
            invocation: request.id,
            required_gas: admission.required_gas,
        };
        if let Some(failure) = admission.failure {
            use super::super::native_admission::NativeAdmissionFailure as Failure;
            self.prepared = Some(PreparedCall {
                request: request.clone(),
                quote,
                kind: match failure {
                    Failure::InsufficientGas => PreparedKind::InsufficientGas,
                    Failure::NestedBeforeFix => PreparedKind::NestedCallRejected,
                    Failure::NonPayable => PreparedKind::NonPayable,
                },
            });
            return Ok(quote);
        }

        let Some(validator) = validator else {
            self.prepared = Some(PreparedCall {
                request: request.clone(),
                quote,
                kind: if matches!(transaction, DposTransaction::PhalaenopsisEscrowTransfer) {
                    PreparedKind::EscrowTransfer
                } else if matches!(transaction, DposTransaction::MethodNotSupported) {
                    PreparedKind::AbiFailure(DposContractError::MethodNotSupported.legacy_message())
                } else if matches!(transaction, DposTransaction::MalformedMutation { .. }) {
                    // Only a recognized selector-only request passed above.
                    // Go quotes the selector before ABI unpack; no state is read.
                    PreparedKind::AbiFailure(
                        "abi: cannot marshal in to go type: length insufficient 0 require 32"
                            .into(),
                    )
                } else {
                    PreparedKind::SelectedCustody(transaction)
                },
            });
            return Ok(quote);
        };
        let validator_key = ConcreteStorageKey(concrete_storage_key(&[&[0, 0], &validator]));
        let owner_key = ConcreteStorageKey(concrete_storage_key(&[&[0, 3], &validator]));
        if self.final_chain.cacti_active(self.pending_period)
            && self.final_chain.aspen_part_two_active(self.pending_period)
            && !self.dpos_state.validator_metadata.contains_key(&validator)
            && !FinalChain::dpos_validator_owned_rows_exist(&self.dpos_state, validator)
        {
            let owner = state.raw_storage(DPOS_CONTRACT_ADDRESS, &owner_key)?;
            if !matches!(&owner, ConcreteRead::Absent | ConcreteRead::Tombstone)
                && !matches!(&owner, ConcreteRead::Present(bytes) if bytes.is_empty())
            {
                self.aborted = true;
                return Err(FinalChainNativeSessionError::RawIntegrity(
                    "setCommission absent owner".into(),
                ));
            }
            self.prepared = Some(PreparedCall {
                request: request.clone(),
                quote,
                kind: PreparedKind::AbiFailure(
                    "This account is not owner of specified validator".into(),
                ),
            });
            return Ok(quote);
        }
        let validation = (|| {
            let validator_read = state.raw_storage(DPOS_CONTRACT_ADDRESS, &validator_key)?;
            let owner_read = state.raw_storage(DPOS_CONTRACT_ADDRESS, &owner_key)?;
            semantic_port::CheckpointJournalCommissionPort::from_authenticated_reads(
                &self.dpos_state,
                validator,
                &validator_read,
                &owner_read,
                &validator_read,
                &owner_read,
                self.final_chain.magnolia_active(self.pending_period),
            )?;
            Ok::<_, FinalChainNativeSessionError>((validator_read, owner_read))
        })();
        let (validator_read, owner_read) = match validation {
            Ok(reads) => reads,
            Err(error) => {
                self.aborted = true;
                return Err(error);
            }
        };

        self.prepared = Some(PreparedCall {
            request: request.clone(),
            quote,
            kind: PreparedKind::SetCommission(Box::new(PreparedSetCommission {
                transaction,
                validator,
                validator_key,
                validator_read,
                owner_key,
                owner_read,
            })),
        });
        Ok(quote)
    }
}
