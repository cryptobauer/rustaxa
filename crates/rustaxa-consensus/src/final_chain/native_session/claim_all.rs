//! Finite noarg claim-all execution over canonical P1 and H1/P0 trace topologies.
//!
//! Positive P1 admission permits HistoricalSimulation1 and PendingPeriod2,
//! with the reward graph bound to that selected execution block.
//! Gas preparation authenticates only the caller's LE32 count. Invocation binds
//! that observation and materializes ordered item rows before executing two
//! scalar claims on shared private account, semantic and raw views. The first
//! pays a positive reward; the second pays zero but still writes its checkpoint.
//! Broader topologies and business failures are admission errors, never receipts
//! with a silently discarded irreversible prefix. No effect escapes on error.
//! Underfunded first calls qualify the complete preloaded semantic profile and
//! select a read-free gas terminal. Go's lazy counter/supply reads are carried
//! by that authenticated source boundary, not repeated as journal callbacks.
//! HistoricalTrace1 loads exact zero-reward P0, changes only private execution
//! context, and admits native gas178728 at transaction0. Its scalar steps read
//! no ordinary accounts and emit no balances/logs. General trace queries and
//! other caps remain closed.
//! The separate HistoricalTraceBoundary1 origin admits the six measured native
//! gas values0/1/68728/89999/90000/90001 on that same P0 source. Underfunded
//! calls bind an InsufficientGas terminal after one count read; funded calls
//! share the zero-payout scalar path. The178728-only origin stays distinct.
//! The separate ClaimAllNonPayable origin qualifies positive P1 at construction
//! and admits only value1 at the six measured caps, with zero quote gas and no
//! native callbacks. Its disposable terminal returns the Cornus nonpayable
//! failure; ordinary transfer rollback remains with the EVM owner.
use super::account::{DposAccountPort, StagedDposAccountPort};
use super::custody::{
    delegator_validators_prefix, iterable_count_key, iterable_item_key, map_kernel_error,
};
use super::raw::FinalChainNativeRawTrace;
use super::*;

/// Private gas authority and ordered semantic traversal retained by preparation.
/// Item rows are intentionally not read until invocation. Exact request/quote
/// identity remains owned by the enclosing prepared call.
#[derive(Clone)]
pub(super) struct PreparedClaimAll {
    caller: [u8; 20],
    validators: [[u8; 20]; 2],
    count_key: ConcreteStorageKey,
    count_read: ConcreteRead<Vec<u8>>,
}

#[derive(Clone)]
pub(super) struct PreparedCurrentClaimAll {
    caller: [u8; 20],
    validators: Vec<[u8; 20]>,
    count_key: ConcreteStorageKey,
    count_read: ConcreteRead<Vec<u8>>,
}

/// Exact legacy page and raw count bound to the enclosing prepared request.
#[derive(Clone)]
pub(super) struct PreparedLegacyClaimAll {
    caller: [u8; 20],
    validators: Vec<[u8; 20]>,
    count_key: ConcreteStorageKey,
    count_read: ConcreteRead<Vec<u8>>,
    start: usize,
    end: usize,
}

fn scope<T>() -> Result<T, FinalChainNativeSessionError> {
    Err(FinalChainNativeSessionError::ClaimsScopeUnsupported)
}

mod legacy;
mod qualify;

impl FinalChainNativeSession<'_> {
    /// Binds the measured direct, first-in-session noarg request and count quote.
    /// Origin/period is exactly historical1, pending2 or qualified trace1/P0,
    /// with no cross-pair admission. Reads only the exact present count;
    /// excluded shapes poison preparation
    /// through the caller, while unavailable/mismatched rows remain hard errors.
    pub(super) fn prepare_claim_all(
        &mut self,
        request: &FinalChainNativeRequest,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeGasQuote, FinalChainNativeSessionError> {
        if self.final_chain.cacti_active(self.pending_period)
            && self.final_chain.aspen_part_two_active(self.pending_period)
            && !self.origin.is_claim_all_trace()
            && self.origin != NativeSessionOrigin::ClaimAllNonPayable
        {
            return self.prepare_current_claim_all(request, state);
        }
        if self.origin == NativeSessionOrigin::ClaimAllNonPayable {
            return self.prepare_nonpayable_claim_all(request);
        }
        if !matches!(
            (self.origin, self.pending_period.as_u64()),
            (NativeSessionOrigin::PendingPeriod, 2)
                | (NativeSessionOrigin::HistoricalSimulation, 1)
                | (NativeSessionOrigin::HistoricalTrace, 1)
                | (NativeSessionOrigin::HistoricalTraceBoundary, 1)
        ) || self.next_sequence != 0
            || (self.origin == NativeSessionOrigin::HistoricalTrace
                && request.supplied_gas.as_u64() != 178728)
            || (self.origin == NativeSessionOrigin::HistoricalTraceBoundary
                && !matches!(
                    request.supplied_gas.as_u64(),
                    0 | 1 | 68728 | 89999 | 90000 | 90001
                ))
            || (matches!(
                self.origin,
                NativeSessionOrigin::HistoricalTrace | NativeSessionOrigin::HistoricalTraceBoundary
            ) && request.id.transaction != FinalChainTransactionPosition::new(0))
            || request.input != DPOS_CLAIM_ALL_REWARDS_SELECTOR
            || request.depth != 0
            || request.kind != FinalChainNativeCallKind::Call
            || request.is_static
            || request.value.value() != &BigUint::default()
            || self.pending_period < self.final_chain.rewards_config.fix_claim_all_block_num
            || self.pending_period < self.final_chain.rewards_config.aspen_part_one_period
            || !self.final_chain.magnolia_active(self.pending_period)
            || !self.final_chain.ficus_active_at(self.pending_period)
            || self.final_chain.aspen_part_two_active(self.pending_period)
            || self.final_chain.dpos_validator_maximum_stake.as_u256() != U256::from(1_000_000)
        {
            return scope();
        }
        let Some(rows) = self.dpos_state.delegator_validators.get(&request.caller) else {
            return scope();
        };
        let Ok(validators) = <[[u8; 20]; 2]>::try_from(rows.as_slice()) else {
            return scope();
        };
        if validators[0] == validators[1] || rows != &self.dpos_state.validator_order {
            return scope();
        }
        if self.origin.is_claim_all_trace() {
            self.qualify_claim_all(request.caller, validators, self.pending_period.as_u64())?;
        }
        let count_key = iterable_count_key(&delegator_validators_prefix(request.caller));
        let count_read = state.raw_storage(DPOS_CONTRACT_ADDRESS, &count_key)?;
        if count_read != ConcreteRead::Present(2u32.to_le_bytes().to_vec()) {
            return Err(FinalChainNativeSessionError::RawIntegrity(
                "claim-all count".into(),
            ));
        }
        let quote = FinalChainNativeGasQuote {
            invocation: request.id,
            required_gas: 90_000.into(),
        };
        let prepared = PreparedClaimAll {
            caller: request.caller,
            validators,
            count_key,
            count_read,
        };
        let kind = if request.supplied_gas.as_u64() < quote.required_gas.as_u64() {
            self.qualify_underfunded_claim_all(&prepared)?;
            PreparedKind::InsufficientGas
        } else {
            PreparedKind::ClaimAll(prepared)
        };
        self.prepared = Some(PreparedCall {
            request: request.clone(),
            quote,
            kind,
        });
        Ok(quote)
    }

    fn prepare_current_claim_all(
        &mut self,
        request: &FinalChainNativeRequest,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeGasQuote, FinalChainNativeSessionError> {
        let transaction = DposTransaction::ClaimAllRewards {
            delegator: request.caller,
            batch: None,
        };
        let admission = self
            .final_chain
            .native_invocation_admission(
                &transaction,
                request.period,
                request.depth,
                request.value.value(),
                request.supplied_gas,
                Some(&self.dpos_state),
            )
            .map_err(map_kernel_error)?;
        let quote = FinalChainNativeGasQuote {
            invocation: request.id,
            required_gas: admission.required_gas,
        };
        let kind = if matches!(
            admission.failure,
            Some(super::super::native_admission::NativeAdmissionFailure::NonPayable)
        ) {
            PreparedKind::NonPayable
        } else {
            let validators = self
                .dpos_state
                .delegator_validators
                .get(&request.caller)
                .cloned()
                .unwrap_or_default();
            let count_key = iterable_count_key(&delegator_validators_prefix(request.caller));
            let count_read = state.raw_storage(DPOS_CONTRACT_ADDRESS, &count_key)?;
            let count = u32::try_from(validators.len())
                .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
            let matches = match &count_read {
                ConcreteRead::Present(bytes) => {
                    bytes == &count.to_le_bytes() || (count == 0 && bytes.is_empty())
                }
                ConcreteRead::Absent | ConcreteRead::Tombstone => count == 0,
            };
            if !matches {
                return Err(FinalChainNativeSessionError::RawIntegrity(
                    "current claim-all count".into(),
                ));
            }
            if admission.failure.is_some() {
                PreparedKind::InsufficientGas
            } else {
                PreparedKind::CurrentClaimAll(PreparedCurrentClaimAll {
                    caller: request.caller,
                    validators,
                    count_key,
                    count_read,
                })
            }
        };
        self.prepared = Some(PreparedCall {
            request: request.clone(),
            quote,
            kind,
        });
        Ok(quote)
    }

    pub(super) fn invoke_current_claim_all(
        &mut self,
        prepared: PreparedCurrentClaimAll,
        quote: FinalChainNativeGasQuote,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
        if state.raw_storage(DPOS_CONTRACT_ADDRESS, &prepared.count_key)? != prepared.count_read {
            return Err(FinalChainNativeSessionError::RawIntegrity(
                "current claim-all bound count".into(),
            ));
        }
        if !self.dpos_state.delegation_ledger_history_complete
            || !self.dpos_state.redelegate_same_validator_history_complete
        {
            return scope();
        }
        validate_dpos_principal_ledger(&self.dpos_state).map_err(map_kernel_error)?;
        let prefix = delegator_validators_prefix(prepared.caller);
        let mut unique = BTreeSet::new();
        for (index, validator) in prepared.validators.iter().enumerate() {
            if !unique.insert(*validator)
                || state.raw_storage(
                    DPOS_CONTRACT_ADDRESS,
                    &iterable_item_key(&prefix, index as u32 + 1),
                )? != ConcreteRead::Present(validator.to_vec())
            {
                return Err(FinalChainNativeSessionError::RawIntegrity(
                    "current claim-all ordered item".into(),
                ));
            }
        }
        let mut next = self.dpos_state.clone();
        let mut accounts = StagedDposAccountPort::from_state(state);
        let mut trace = FinalChainNativeRawTrace::new(state);
        let mut logs = Vec::new();
        for validator in prepared.validators {
            let before = next.clone();
            let outcome = self
                .final_chain
                .apply_dpos_delegator_reward_claim_for_contract(
                    &mut next,
                    &mut accounts,
                    validator,
                    prepared.caller,
                )
                .map_err(map_kernel_error)?;
            if outcome.status_code != 1 {
                return Err(FinalChainNativeSessionError::RawIntegrity(
                    "claim-all semantic membership is incomplete".into(),
                ));
            }
            self.serialize_delegator_claim(prepared.caller, validator, &before, &next, &mut trace)?;
            logs.extend(outcome.logs.into_iter().map(|log| FinalChainCallLog {
                address: log.address,
                topics: log.topics,
                data: log.data,
            }));
        }
        self.dpos_state = next;
        Ok(FinalChainNativeInvocationResult::Completed(
            FinalChainNativeOutcome {
                status: FinalChainNativeStatus::Success,
                gas_used: quote.required_gas,
                output: Vec::new(),
                account_mutations: accounts.into_mutations(),
                raw_mutations: trace.finish(),
                logs,
            },
        ))
    }

    /// Runs the two snapshotted scalar steps on one private evolving overlay.
    /// Count and item disagreement, infrastructure failure, or an unexpected
    /// kernel result returns an error; the caller aborts the complete session.
    /// Only a fully qualified success publishes one outcome and semantic view.
    pub(super) fn invoke_claim_all(
        &mut self,
        prepared: PreparedClaimAll,
        quote: FinalChainNativeGasQuote,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
        if state.raw_storage(DPOS_CONTRACT_ADDRESS, &prepared.count_key)? != prepared.count_read
            || self
                .dpos_state
                .delegator_validators
                .get(&prepared.caller)
                .map(Vec::as_slice)
                != Some(prepared.validators.as_slice())
        {
            return Err(FinalChainNativeSessionError::RawIntegrity(
                "claim-all bound count/order".into(),
            ));
        }
        let prefix = delegator_validators_prefix(prepared.caller);
        for (index, validator) in prepared.validators.into_iter().enumerate() {
            let key = iterable_item_key(&prefix, index as u32 + 1);
            if state.raw_storage(DPOS_CONTRACT_ADDRESS, &key)?
                != ConcreteRead::Present(validator.to_vec())
            {
                return Err(FinalChainNativeSessionError::RawIntegrity(
                    "claim-all ordered item".into(),
                ));
            }
        }
        self.qualify_claim_all(
            prepared.caller,
            prepared.validators,
            self.pending_period.as_u64(),
        )?;
        let zero_trace = self.origin.is_claim_all_trace();
        let mut accounts = StagedDposAccountPort::from_state(state);
        if !zero_trace
            && (!accounts
                .account_exists_probe(prepared.caller)
                .map_err(map_kernel_error)?
                || !accounts
                    .account_exists_probe(DPOS_CONTRACT_ADDRESS)
                    .map_err(map_kernel_error)?)
        {
            return scope();
        }
        let mut next = self.dpos_state.clone();
        let mut trace = FinalChainNativeRawTrace::new(state);
        let mut logs = Vec::new();
        for (index, validator) in prepared.validators.into_iter().enumerate() {
            let before = next.clone();
            let outcome = self
                .final_chain
                .apply_dpos_delegator_reward_claim_for_contract(
                    &mut next,
                    &mut accounts,
                    validator,
                    prepared.caller,
                )
                .map_err(map_kernel_error)?;
            // These log roles also bind the selected positive/zero arithmetic.
            // No unsupported business result may discard a prior raw prefix.
            if outcome.status_code != 1
                || !outcome.code_retval.is_empty()
                || outcome.logs.len() != if index == 0 && !zero_trace { 1 } else { 0 }
            {
                return scope();
            }
            self.serialize_delegator_claim(prepared.caller, validator, &before, &next, &mut trace)?;
            logs.extend(outcome.logs.into_iter().map(|log| FinalChainCallLog {
                address: log.address,
                topics: log.topics,
                data: log.data,
            }));
        }
        let account_mutations = accounts.into_mutations();
        if zero_trace && !account_mutations.is_empty() {
            return scope();
        }
        self.dpos_state = next;
        Ok(FinalChainNativeInvocationResult::Completed(
            FinalChainNativeOutcome {
                status: FinalChainNativeStatus::Success,
                gas_used: quote.required_gas,
                output: Vec::new(),
                account_mutations,
                raw_mutations: trace.finish(),
                logs,
            },
        ))
    }
}
