//! DPoS and slashing calls from a captured trie and the transaction journal.
use super::*;
use crate::native_projection_context::FinalChainNativeInvocationContext;

#[derive(Default)]
pub(in crate::final_chain) struct TrieCalls {
    // Go clears the slashing contract's proof cache when the block commits.
    accepted_proofs: BTreeSet<ConcreteStorageKey>,
    pub(in crate::final_chain) stake_delta: TrieStakeDelta,
    input: trie_registry::InputEffects,
    sequence: u64,
    prepared: Option<PreparedCall>,
    completed: Option<FinalChainNativeInvocationId>,
}

impl TrieCalls {
    pub(super) fn has_outstanding_quote(&self) -> bool {
        self.prepared.is_some()
    }

    pub(super) fn prepare(
        &mut self,
        owner: &FinalChain,
        period: FinalChainBlockNumber,
        request: &FinalChainNativeRequest,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeGasQuote, FinalChainNativeSessionError> {
        if self.prepared.is_some() {
            return Err(FinalChainNativeSessionError::QuoteOutstanding);
        }
        validate_native_request(owner, period, self.sequence, request)?;
        let (gas, kind) = if request.contract == SLASHING_CONTRACT_ADDRESS {
            trie_slashing::prepare(owner, request, state)?
        } else {
            prepare_dpos(owner, request, state)?
        };
        self.input = Default::default();
        let quote = FinalChainNativeGasQuote {
            invocation: request.id,
            required_gas: gas,
        };
        self.completed = None;
        self.prepared = Some(PreparedCall {
            request: request.clone(),
            quote,
            kind,
        });
        Ok(quote)
    }

    pub(super) fn invoke(
        &mut self,
        source: &TrieCallRules<'_>,
        delayed: &frozen_eligibility::FinalizedEligibility,
        request: &FinalChainNativeRequest,
        quote: FinalChainNativeGasQuote,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
        let prepared = self
            .prepared
            .take()
            .ok_or(FinalChainNativeSessionError::NotPrepared)?;
        if prepared.request != *request || prepared.quote != quote {
            return Err(FinalChainNativeSessionError::QuoteMismatch);
        }
        let result = match prepared.kind {
            kind @ PreparedKind::Slashing(_) => trie_slashing::invoke(
                source,
                delayed,
                request,
                kind,
                quote,
                state,
                &mut self.accepted_proofs,
            ),
            kind @ PreparedKind::Query { .. } => {
                trie_views::invoke(source, delayed, request, kind, quote, state)
            }
            PreparedKind::SelectedCustody(DposTransaction::Register(registration)) => {
                trie_registry::register(
                    source,
                    request,
                    registration,
                    quote,
                    state,
                    &mut self.input,
                    &mut self.stake_delta,
                )
            }
            PreparedKind::SelectedCustody(tx @ DposTransaction::SetValidatorInfo { .. }) => {
                trie_registry::info(tx, quote, state)
            }
            kind @ PreparedKind::SelectedCustody(
                DposTransaction::ClaimRewards { .. }
                | DposTransaction::ClaimCommissionRewards { .. }
                | DposTransaction::ClaimAllRewards { .. },
            ) => trie_claims::invoke(source, delayed, request, kind, quote, state),
            kind @ PreparedKind::SelectedCustody(_) => {
                let (result, delta) =
                    trie_custody::invoke(source, delayed, request, kind, quote, state)?;
                self.stake_delta.add(&delta);
                Ok(result)
            }
            PreparedKind::SetCommission(prepared) => {
                let (frequency, delta) = source.commission_limits()?;
                let validator = prepared.validator;
                let result = invoke::invoke_set_commission(
                    prepared,
                    quote,
                    state,
                    request.period,
                    invoke::CommissionPolicy {
                        frequency,
                        delta,
                        extended: source.owner().magnolia_active(request.period),
                    },
                    None,
                )?;
                if matches!(&result,FinalChainNativeInvocationResult::Completed(out) if out.status==FinalChainNativeStatus::Success)
                {
                    trie_registry::require_member(state, validator)?;
                }
                Ok(result)
            }
            terminal => invoke::terminal_result(terminal, quote),
        }?;
        self.sequence = self.sequence.checked_add(1).ok_or_else(|| {
            FinalChainNativeSessionError::Domain("Native sequence overflow".into())
        })?;
        self.completed = Some(request.id);
        Ok(result)
    }

    pub(super) fn input_aliases(
        &self,
        id: FinalChainNativeInvocationId,
    ) -> Result<Vec<FinalChainNativeInputAlias>, FinalChainNativeSessionError> {
        if self.completed != Some(id) {
            return Err(FinalChainNativeSessionError::NotPrepared);
        }
        Ok(self.input.aliases.clone())
    }
    pub(super) fn input_mutations(
        &mut self,
        id: FinalChainNativeInvocationId,
    ) -> Result<Vec<FinalChainNativeInputMutation>, FinalChainNativeSessionError> {
        if self.completed.take() != Some(id) {
            return Err(FinalChainNativeSessionError::NotPrepared);
        }
        Ok(std::mem::take(&mut self.input.mutations))
    }
}

fn prepare_dpos(
    owner: &FinalChain,
    request: &FinalChainNativeRequest,
    state: &dyn FinalChainNativeStateRead,
) -> Result<(FinalChainGas, PreparedKind), FinalChainNativeSessionError> {
    let Some(selector) = request.input.first_chunk::<4>().copied() else {
        return Ok((
            FinalChainGas::ZERO,
            PreparedKind::AbiFailure(format!(
                "data too short ( {:b}ytes) for abi method lookup",
                request.input.len()
            )),
        ));
    };
    match selector {
        DPOS_REGISTER_VALIDATOR_SELECTOR | DPOS_SET_VALIDATOR_INFO_SELECTOR => {
            trie_registry::prepare(owner, request, selector)
        }
        DPOS_CLAIM_REWARDS_SELECTOR
        | DPOS_CLAIM_COMMISSION_REWARDS_SELECTOR
        | DPOS_CLAIM_ALL_REWARDS_SELECTOR
        | DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR => trie_claims::prepare(owner, request, state),
        DPOS_DELEGATE_SELECTOR
        | DPOS_UNDELEGATE_SELECTOR
        | DPOS_UNDELEGATE_V2_SELECTOR
        | DPOS_CONFIRM_UNDELEGATE_SELECTOR
        | DPOS_CONFIRM_UNDELEGATE_V2_SELECTOR
        | DPOS_CANCEL_UNDELEGATE_SELECTOR
        | DPOS_CANCEL_UNDELEGATE_V2_SELECTOR
        | DPOS_REDELEGATE_SELECTOR => trie_custody::prepare(owner, request, state),
        DPOS_GET_TOTAL_ELIGIBLE_VOTES_SELECTOR
        | DPOS_IS_VALIDATOR_ELIGIBLE_SELECTOR
        | DPOS_GET_VALIDATOR_ELIGIBLE_VOTES_SELECTOR
        | DPOS_GET_VALIDATOR_SELECTOR
        | DPOS_GET_DELEGATIONS_SELECTOR
        | DPOS_GET_TOTAL_DELEGATION_SELECTOR
        | DPOS_GET_UNDELEGATIONS_SELECTOR
        | DPOS_GET_UNDELEGATIONS_V2_SELECTOR
        | DPOS_GET_UNDELEGATION_V2_SELECTOR
        | DPOS_GET_VALIDATORS_SELECTOR
        | DPOS_GET_VALIDATORS_FOR_SELECTOR => trie_views::prepare(owner, request, state),
        DPOS_SET_COMMISSION_SELECTOR => {
            let method = DposTransaction::MalformedMutation { selector };
            let admission = owner
                .native_invocation_admission(
                    &method,
                    request.period,
                    request.depth,
                    request.value.value(),
                    request.supplied_gas,
                    None,
                )
                .map_err(custody::map_kernel_error)?;
            use crate::final_chain::native_admission::NativeAdmissionFailure as Failure;
            let kind = match admission.failure {
                Some(Failure::InsufficientGas) => PreparedKind::InsufficientGas,
                Some(Failure::NestedBeforeFix) => PreparedKind::NestedCallRejected,
                Some(Failure::NonPayable) => PreparedKind::NonPayable,
                None if request.input.len() < 68 => {
                    let len = request.input.len() - 4;
                    let needed = if len < 32 { 32 } else { 64 };
                    PreparedKind::AbiFailure(format!(
                        "abi: cannot marshal in to go type: length insufficient {len} require {needed}"
                    ))
                }
                None => {
                    let validator = request.input[16..36].try_into().expect("address width");
                    let commission =
                        u16::from_be_bytes(request.input[66..68].try_into().expect("uint16 width"));
                    let tx = DposTransaction::SetCommission {
                        owner: request.caller,
                        validator,
                        commission,
                    };
                    prepare_commission(
                        tx,
                        validator,
                        request.caller,
                        owner.magnolia_active(request.period),
                        state,
                    )?
                }
            };
            Ok((admission.required_gas, kind))
        }
        _ => {
            let active = selector == DPOS_PHALA_ESCROW_TRANSFER_SELECTOR
                && request.input.len() == 4
                && request.period >= owner.rewards_config.phalaenopsis_period;
            let gas = if active {
                FinalChainGas::new(DPOS_PHALA_ESCROW_TRANSFER_GAS)
            } else {
                FinalChainGas::ZERO
            };
            let kind = if request.supplied_gas < gas {
                PreparedKind::InsufficientGas
            } else if request.period < owner.rewards_config.fix_redelegate_block_num
                && request.depth != 0
            {
                PreparedKind::NestedCallRejected
            } else if active {
                PreparedKind::EscrowTransfer
            } else {
                PreparedKind::AbiFailure(format!("no method with id: 0x{}", selector_hex(selector)))
            };
            Ok((gas, kind))
        }
    }
}

fn prepare_commission(
    transaction: DposTransaction,
    validator: [u8; 20],
    sender: [u8; 20],
    extended: bool,
    state: &dyn FinalChainNativeStateRead,
) -> Result<PreparedKind, FinalChainNativeSessionError> {
    let owner_key = custody::validator_owner_key(validator);
    let owner_read = state.raw_storage(DPOS_CONTRACT_ADDRESS, &owner_key)?;
    let owner = match &owner_read {
        ConcreteRead::Present(bytes) => trie_registry::owner_address(bytes),
        _ => [0; 20],
    };
    if owner != sender {
        return Ok(PreparedKind::AbiFailure(
            DposContractError::WrongOwnerAcc.legacy_message(),
        ));
    }
    if matches!(&transaction, DposTransaction::SetCommission {commission,..} if *commission>DPOS_MAX_COMMISSION)
    {
        return Ok(PreparedKind::AbiFailure(
            DposContractError::CommissionOverflow.legacy_message(),
        ));
    }
    let validator_key = custody::validator_key(validator);
    let validator_read = state.raw_storage(DPOS_CONTRACT_ADDRESS, &validator_key)?;
    if !matches!(&validator_read,ConcreteRead::Present(bytes) if !bytes.is_empty()) {
        return Ok(PreparedKind::AbiFailure(
            DposContractError::NonExistentValidator.legacy_message(),
        ));
    }
    semantic_port::CheckpointJournalCommissionPort::from_reads(
        validator,
        &validator_read,
        &ConcreteRead::Present(owner.to_vec()),
        extended,
    )?;
    Ok(PreparedKind::SetCommission(Box::new(
        PreparedSetCommission {
            transaction,
            validator,
            validator_key,
            validator_read,
            owner_key,
            owner_read,
        },
    )))
}

impl FinalChainFinishedNativeTransition {
    pub(in crate::final_chain) fn replay_trie_invocation(
        &self,
        calls: &mut TrieCalls,
        context: &FinalChainNativeInvocationContext,
        invocation: &FinalChainConcreteInvocation,
    ) -> anyhow::Result<Vec<FinalChainNativeInputAlias>> {
        anyhow::ensure!(
            self.outcome.dpos_snapshot.is_none(),
            "Unexpected trie invocation reads"
        );
        let read = context_replay::ContextRead::new(&context.accounts, &context.raw_reads)?;
        let quote = calls.prepare(&self.owner, self.plan.period, &context.request, &read)?;
        anyhow::ensure!(
            quote.required_gas.as_u64() == invocation.required_gas,
            "Trie invocation gas quote mismatch"
        );
        let result = calls.invoke(
            &self.source.call_rules(),
            &self.delayed.state,
            &context.request,
            quote,
            &read,
        )?;
        read.validate_consumed()?;
        context_replay::compare_invocation_outcome(context, invocation, quote, result)?;
        Ok(calls.input_aliases(context.request.id)?)
    }
}
