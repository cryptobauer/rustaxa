//! Staking operations over the authenticated precompile storage overlay.
use super::super::{
    account::{StagedDposAccountPort, transfer_dpos_contract_balance},
    raw::FinalChainNativeRawTrace,
};
use super::*;
use num_bigint::{BigInt, BigUint};
pub(in crate::final_chain::native_session) mod iterable;
pub(in crate::final_chain::native_session) mod rows;
type Address = [u8; 20];
type Trace<'a> = FinalChainNativeRawTrace<'a>;
type NativeResult<T> = Result<T, FinalChainNativeSessionError>;
mod queue;
mod staking;
use super::trie_claims::settlement;
use crate::final_chain::native_predecessor::RetainedDposConfig;
use queue::Queue;
use rows::{Delegation, Rewards, Validator};

pub(super) fn prepare(
    owner: &FinalChain,
    request: &FinalChainNativeRequest,
    _state: &dyn FinalChainNativeStateRead,
) -> NativeResult<(FinalChainGas, PreparedKind)> {
    let mut transaction = decode_dpos_transaction_for_execution(
        &request.input,
        request.caller,
        request.period,
        owner.rewards_config.fix_claim_all_block_num,
        owner.dpos_cornus_period,
        owner.rewards_config.phalaenopsis_period,
    );
    if let DposTransaction::Delegate { amount, .. } = &mut transaction {
        *amount = request.value.value().to_bytes_be();
    }
    let admission = owner
        .native_invocation_admission(
            &transaction,
            request.period,
            request.depth,
            request.value.value(),
            request.supplied_gas,
            None,
        )
        .map_err(custody::map_kernel_error)?;
    use crate::final_chain::native_admission::NativeAdmissionFailure as Failure;
    Ok((
        admission.required_gas,
        match admission.failure {
            Some(Failure::InsufficientGas) => PreparedKind::InsufficientGas,
            Some(Failure::NestedBeforeFix) => PreparedKind::NestedCallRejected,
            Some(Failure::NonPayable) => PreparedKind::NonPayable,
            None => match transaction {
                DposTransaction::MethodNotSupported => {
                    PreparedKind::AbiFailure(DposContractError::MethodNotSupported.legacy_message())
                }
                DposTransaction::MalformedMutation { .. } => {
                    let len = request.input.len() - 4;
                    let required = 32 * (len / 32 + 1);
                    PreparedKind::AbiFailure(format!(
                        "abi: cannot marshal in to go type: length insufficient {len} require {required}"
                    ))
                }
                tx => PreparedKind::SelectedCustody(tx),
            },
        },
    ))
}

struct Call<'a> {
    owner: &'a FinalChain,
    config: RetainedDposConfig,
    period: FinalChainBlockNumber,
    caller: Address,
    trace: Trace<'a>,
    accounts: StagedDposAccountPort<'a>,
    logs: Vec<FinalChainCallLog>,
    delta: TrieStakeDelta,
}
enum Failure {
    Contract(DposContractError),
    Native(FinalChainNativeSessionError),
}
impl From<FinalChainNativeSessionError> for Failure {
    fn from(e: FinalChainNativeSessionError) -> Self {
        Self::Native(e)
    }
}
impl From<DposContractError> for Failure {
    fn from(e: DposContractError) -> Self {
        Self::Contract(e)
    }
}
type CallResult<T> = Result<T, Failure>;

pub(super) fn invoke(
    source: &TrieCallRules<'_>,
    _delayed: &frozen_eligibility::FinalizedEligibility,
    request: &FinalChainNativeRequest,
    kind: PreparedKind,
    quote: FinalChainNativeGasQuote,
    state: &dyn FinalChainNativeStateRead,
) -> NativeResult<(FinalChainNativeInvocationResult, TrieStakeDelta)> {
    let PreparedKind::SelectedCustody(transaction) = kind else {
        return Err(FinalChainNativeSessionError::UnsupportedOperation);
    };
    run(
        source.owner(),
        source.trie_config()?,
        request,
        transaction,
        quote,
        state,
    )
}
fn run(
    owner: &FinalChain,
    config: RetainedDposConfig,
    request: &FinalChainNativeRequest,
    transaction: DposTransaction,
    quote: FinalChainNativeGasQuote,
    state: &dyn FinalChainNativeStateRead,
) -> NativeResult<(FinalChainNativeInvocationResult, TrieStakeDelta)> {
    let mut call = Call {
        owner,
        config,
        period: request.period,
        caller: request.caller,
        trace: Trace::new(state),
        accounts: StagedDposAccountPort::from_state(state),
        logs: Vec::new(),
        delta: TrieStakeDelta::default(),
    };
    let result = match transaction {
        DposTransaction::Delegate {
            validator, amount, ..
        } => call.delegate(validator, &amount),
        DposTransaction::Undelegate {
            validator, amount, ..
        } => call.undelegate(validator, U256::from_big_endian(&amount), false),
        DposTransaction::UndelegateV2 {
            validator, amount, ..
        } => call.undelegate(validator, U256::from_big_endian(&amount), true),
        DposTransaction::Redelegate {
            from, to, amount, ..
        } => call.redelegate(from, to, U256::from_big_endian(&amount)),
        DposTransaction::ConfirmUndelegate { validator, .. } => call.confirm(validator, None),
        DposTransaction::ConfirmUndelegateV2 { validator, id, .. } => {
            call.confirm(validator, Some(id))
        }
        DposTransaction::CancelUndelegate { validator, .. } => call.cancel(validator, None),
        DposTransaction::CancelUndelegateV2 { validator, id, .. } => {
            call.cancel(validator, Some(id))
        }
        _ => return Err(FinalChainNativeSessionError::UnsupportedOperation),
    };
    let (status, output, logs, account_mutations, raw_mutations, delta) = match result {
        Ok(output) => (
            FinalChainNativeStatus::Success,
            output,
            call.logs,
            call.accounts.into_mutations(),
            call.trace.finish(),
            call.delta,
        ),
        Err(Failure::Contract(err)) => (
            FinalChainNativeStatus::ContractFailure {
                error: err.legacy_message(),
            },
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            TrieStakeDelta::default(),
        ),
        Err(Failure::Native(err)) => return Err(err),
    };
    Ok((
        FinalChainNativeInvocationResult::Completed(FinalChainNativeOutcome {
            status,
            output,
            logs,
            account_mutations,
            raw_mutations,
            gas_used: quote.required_gas,
        }),
        delta,
    ))
}

impl Call<'_> {
    fn validator(&mut self, address: Address) -> CallResult<(Validator, Rewards)> {
        let validator = Validator::read(&mut self.trace, address)?
            .ok_or(DposContractError::NonExistentValidator)?;
        let rewards = Rewards::read(&mut self.trace, address)?;
        Ok((validator, rewards))
    }
    fn magnolia(&self) -> bool {
        self.owner.magnolia_active(self.period)
    }
    fn node(
        &mut self,
        address: Address,
        validator: &mut Validator,
        rewards: &mut Rewards,
    ) -> NativeResult<settlement::RewardNode> {
        let period = self.period.as_u64();
        if let Some(node) = settlement::load_node(&mut self.trace, address, period)? {
            return Ok(node);
        }
        settlement::checkpoint(
            &mut self.trace,
            address,
            validator,
            rewards,
            period,
            self.config.validator_maximum_stake,
        )
    }
    fn claim(
        &mut self,
        address: Address,
        delegation: &Delegation,
        node: &settlement::RewardNode,
    ) -> NativeResult<()> {
        settlement::claim(
            &mut self.trace,
            &mut self.accounts,
            &mut self.logs,
            (address, self.caller),
            delegation,
            node,
            self.config.validator_maximum_stake,
        )
    }
    fn change_votes(&mut self, before: U256, after: U256) -> NativeResult<()> {
        let aspen = self.period >= self.owner.rewards_config.aspen_part_one_period;
        self.delta.votes += BigInt::from(self.config.votes(after, aspen)?)
            - BigInt::from(self.config.votes(before, aspen)?);
        Ok(())
    }
    fn log(&mut self, result: anyhow::Result<ReceiptLog>) -> NativeResult<()> {
        let log = result.map_err(custody::map_kernel_error)?;
        self.logs.push(FinalChainCallLog {
            address: log.address,
            topics: log.topics,
            data: log.data,
        });
        Ok(())
    }
    fn queue(&self, validator: Address, id: Option<u64>) -> Queue {
        Queue {
            delegator: self.caller,
            validator,
            id,
        }
    }
    fn checked_queue(&mut self, validator: Address, id: Option<u64>) -> CallResult<Queue> {
        let queue = self.queue(validator, id);
        if !queue.exists(&mut self.trace)? {
            return Err(DposContractError::NonExistentUndelegation.into());
        }
        Ok(queue)
    }
    fn confirm(&mut self, address: Address, id: Option<u64>) -> CallResult<Vec<u8>> {
        let queue = self.checked_queue(address, id)?;
        let (amount, unlock) = queue.get(&mut self.trace)?;
        if unlock > self.period.as_u64() {
            return Err(DposContractError::LockedUndelegation.into());
        }
        queue.remove(&mut self.trace)?;
        if self.magnolia()
            && let Some(mut validator) = Validator::read(&mut self.trace, address)?
        {
            validator.undelegations = validator.undelegations.saturating_sub(1);
            let rewards = Rewards::read(&mut self.trace, address)?;
            if validator.undelegations == 0
                && validator.stake.is_zero()
                && rewards.commission == BigUint::default()
            {
                settlement::delete_validator_rows(&mut self.trace, address)?;
                settlement::decrement(&mut self.trace, address, validator.head)?;
            } else if self.owner.ficus_active_at(self.period) {
                validator.save(&mut self.trace, address, true)?;
            }
        }
        transfer_dpos_contract_balance(
            &mut self.accounts,
            self.caller,
            &BigUint::from_bytes_be(&amount.to_big_endian()),
            "insufficient DPoS account balance",
        )
        .map_err(custody::map_kernel_error)?;
        self.log(match id {
            None => dpos_undelegate_confirmed_log(self.caller, address, amount),
            Some(id) => dpos_undelegate_confirmed_v2_log(self.caller, address, id, amount),
        })?;
        Ok(Vec::new())
    }
    fn cancel(&mut self, address: Address, id: Option<u64>) -> CallResult<Vec<u8>> {
        let queue = self.checked_queue(address, id)?;
        let (mut validator, mut rewards) = self.validator(address)?;
        let (amount, _) = queue.get(&mut self.trace)?;
        queue.remove(&mut self.trace)?;
        let node = self.node(address, &mut validator, &mut rewards)?;
        let delegation = Delegation::read(&mut self.trace, address, self.caller)?;
        validator.undelegations = validator.undelegations.saturating_sub(1);
        self.add_stake(address, &mut validator, &rewards, node, delegation, amount)?;
        self.delta.delegated += BigInt::from(BigUint::from_bytes_be(&amount.to_big_endian()));
        self.log(match id {
            None => dpos_undelegate_canceled_log(self.caller, address, amount),
            Some(id) => dpos_undelegate_canceled_v2_log(self.caller, address, id, amount),
        })?;
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests;
