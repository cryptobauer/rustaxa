//! Executes DPoS reward claims from authenticated Taraxa rows.
use super::trie_custody::rows::{Delegation, Rewards, Validator};
use super::*;
use account::StagedDposAccountPort;
use raw::FinalChainNativeRawTrace;
mod admission;
pub(in crate::final_chain::native_session) mod settlement;
pub(in crate::final_chain::native_session) use admission::prepare;
type NativeResult<T> = Result<T, FinalChainNativeSessionError>;

pub(super) fn invoke(
    source: &TrieCallRules<'_>,
    _delayed: &frozen_eligibility::FinalizedEligibility,
    request: &FinalChainNativeRequest,
    kind: PreparedKind,
    quote: FinalChainNativeGasQuote,
    state: &dyn FinalChainNativeStateRead,
) -> NativeResult<FinalChainNativeInvocationResult> {
    let PreparedKind::SelectedCustody(transaction) = kind else {
        return invoke::terminal_result(kind, quote);
    };
    execute(
        source.owner(),
        source.trie_config()?.validator_maximum_stake,
        request,
        &transaction,
        quote,
        state,
    )
}

pub(in crate::final_chain::native_session) fn execute(
    owner: &FinalChain,
    scale: U256,
    request: &FinalChainNativeRequest,
    transaction: &DposTransaction,
    quote: FinalChainNativeGasQuote,
    state: &dyn FinalChainNativeStateRead,
) -> NativeResult<FinalChainNativeInvocationResult> {
    let mut claims = Claims {
        trace: FinalChainNativeRawTrace::new(state),
        accounts: StagedDposAccountPort::from_state(state),
        logs: Vec::new(),
        period: request.period.as_u64(),
        magnolia: owner.magnolia_active(request.period),
        scale,
    };
    let mut output = Vec::new();
    let error = match *transaction {
        DposTransaction::ClaimRewards {
            delegator,
            validator,
        } => claims.delegator(validator, delegator)?,
        DposTransaction::ClaimCommissionRewards {
            owner: recipient,
            validator,
        } => claims.commission(
            validator,
            recipient,
            request.period >= owner.dpos_phalaenopsis_period,
        )?,
        DposTransaction::ClaimAllRewards { delegator, batch } => {
            let addresses = claims.members(delegator, batch)?;
            if let Some(batch) = batch {
                output = abi_word_from_bool(
                    dpos_claim_all_rewards_batch_is_end(addresses.1 as usize, batch)
                        .map_err(custody::map_kernel_error)?,
                )
                .to_vec();
            }
            let mut error = None;
            for validator in addresses.0 {
                if let Some(source) = claims.delegator(validator, delegator)? {
                    error = Some(DposContractError::ClaimAllValidator {
                        source: Box::new(source),
                        validator,
                    });
                    break;
                }
            }
            error
        }
        _ => return Err(FinalChainNativeSessionError::UnsupportedOperation),
    };
    let status = if let Some(error) = error {
        output.clear();
        FinalChainNativeStatus::ContractFailure {
            error: error.legacy_message(),
        }
    } else {
        FinalChainNativeStatus::Success
    };
    Ok(FinalChainNativeInvocationResult::Completed(
        FinalChainNativeOutcome {
            status,
            gas_used: quote.required_gas,
            output,
            raw_mutations: claims.trace.finish(),
            account_mutations: claims.accounts.into_mutations(),
            logs: claims.logs,
        },
    ))
}

struct Claims<'a> {
    trace: FinalChainNativeRawTrace<'a>,
    accounts: StagedDposAccountPort<'a>,
    logs: Vec<FinalChainCallLog>,
    period: u64,
    magnolia: bool,
    scale: U256,
}

impl Claims<'_> {
    fn delegator(
        &mut self,
        validator: [u8; 20],
        recipient: [u8; 20],
    ) -> NativeResult<Option<DposContractError>> {
        let Some(mut delegation) = Delegation::read(&mut self.trace, validator, recipient)? else {
            return Ok(Some(DposContractError::NonExistentDelegation));
        };
        let mut current =
            if let Some(node) = settlement::load_node(&mut self.trace, validator, self.period)? {
                node
            } else {
                let Some(mut row) = Validator::read(&mut self.trace, validator)? else {
                    return Ok(Some(DposContractError::NonExistentValidator));
                };
                let mut rewards = Rewards::read(&mut self.trace, validator)?;
                let node = settlement::checkpoint(
                    &mut self.trace,
                    validator,
                    &mut row,
                    &mut rewards,
                    self.period,
                    self.scale,
                )?;
                row.save(&mut self.trace, validator, self.magnolia)?;
                rewards.save(&mut self.trace, validator)?;
                node
            };
        settlement::claim(
            &mut self.trace,
            &mut self.accounts,
            &mut self.logs,
            (validator, recipient),
            &delegation,
            &current,
            self.scale,
        )?;
        delegation.cursor = self.period;
        delegation.save(&mut self.trace, validator, recipient)?;
        current.count = current.count.wrapping_add(1);
        settlement::save_node(&mut self.trace, validator, self.period, &current)?;
        Ok(None)
    }

    fn commission(
        &mut self,
        validator: [u8; 20],
        recipient: [u8; 20],
        phalaenopsis: bool,
    ) -> NativeResult<Option<DposContractError>> {
        let owner = self.trace.current(
            DPOS_CONTRACT_ADDRESS,
            custody::validator_owner_key(validator),
        )?;
        let saved_owner = match owner {
            ConcreteRead::Present(bytes) => stored_address(&bytes),
            _ => [0; 20],
        };
        if saved_owner != recipient {
            return Ok(Some(DposContractError::WrongOwnerAcc));
        }
        let Some(row) = Validator::read(&mut self.trace, validator)? else {
            return Ok(Some(DposContractError::NonExistentValidator));
        };
        let mut rewards = Rewards::read(&mut self.trace, validator)?;
        settlement::payout(
            &mut self.accounts,
            &mut self.logs,
            recipient,
            validator,
            &rewards.commission,
            true,
        )?;
        rewards.commission = BigUint::default();
        if row.stake.is_zero() && (!self.magnolia || row.undelegations == 0) {
            settlement::delete_validator_rows(&mut self.trace, validator)?;
            settlement::decrement(&mut self.trace, validator, row.head)?;
        } else if !row.stake.is_zero() || phalaenopsis {
            rewards.save(&mut self.trace, validator)?;
        }
        Ok(None)
    }

    fn members(
        &mut self,
        delegator: [u8; 20],
        batch: Option<u32>,
    ) -> NativeResult<(Vec<[u8; 20]>, u32)> {
        let prefix = custody::delegator_validators_prefix(delegator);
        let count = admission::count(
            self.trace
                .current(DPOS_CONTRACT_ADDRESS, custody::iterable_count_key(&prefix))?,
        )?;
        let size = DPOS_CLAIM_ALL_REWARDS_MAX_COUNT as u32;
        let (start, limit) = batch.map_or((0, count), |page| (page.wrapping_mul(size), size));
        let mut addresses = Vec::new();
        if start < count {
            let end = start.wrapping_add(limit);
            // Go allocates a full page and skips its uint32 read loop when the end wraps.
            if end < start {
                return Ok((vec![[0; 20]; limit as usize], count));
            }
            for index in start..end.min(count) {
                let ConcreteRead::Present(value) = self.trace.current(
                    DPOS_CONTRACT_ADDRESS,
                    custody::iterable_item_key(&prefix, index + 1),
                )?
                else {
                    return Err(raw_integrity("claim-all iterable", "missing address"));
                };
                if value.is_empty() {
                    return Err(raw_integrity("claim-all iterable", "empty address"));
                }
                addresses.push(stored_address(&value));
            }
        }
        Ok((addresses, count))
    }
}

fn stored_address(bytes: &[u8]) -> [u8; 20] {
    let mut value = [0; 20];
    let n = bytes.len().min(value.len());
    value[20 - n..].copy_from_slice(&bytes[bytes.len() - n..]);
    value
}
