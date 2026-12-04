//! DPoS getters over the invocation's journal and frozen eligibility view.
use super::*;
use crate::final_chain::native_admission::NativeAdmissionFailure;
use anyhow::{Context, ensure};

mod delegation;
mod finalized;
mod undelegation;
mod validator;

type Address = [u8; 20];
struct View<'a>(&'a dyn FinalChainNativeStateRead);

impl View<'_> {
    fn slot(&self, key: ConcreteStorageKey) -> anyhow::Result<Option<Vec<u8>>> {
        Ok(match self.0.raw_storage(DPOS_CONTRACT_ADDRESS, &key)? {
            ConcreteRead::Present(bytes) if !bytes.is_empty() => Some(bytes),
            ConcreteRead::Present(_) | ConcreteRead::Absent | ConcreteRead::Tombstone => None,
        })
    }
    fn required(&self, key: ConcreteStorageKey) -> anyhow::Result<Vec<u8>> {
        self.slot(key)?
            .with_context(|| format!("Missing indexed DPoS row {:?}", key.0))
    }
    fn count(&self, prefix: &[u8]) -> anyhow::Result<u32> {
        self.slot(custody::iterable_count_key(prefix))?
            .map(|v| {
                v.try_into()
                    .map(u32::from_le_bytes)
                    .map_err(|_| anyhow::anyhow!("Invalid DPoS iterable count"))
            })
            .transpose()
            .map(Option::unwrap_or_default)
    }
    fn item<const N: usize>(&self, prefix: &[u8], position: u32) -> anyhow::Result<[u8; N]> {
        self.required(custody::iterable_item_key(prefix, position))?
            .try_into()
            .map_err(|_| anyhow::anyhow!("Invalid DPoS iterable item width"))
    }
    fn addresses(
        &self,
        prefix: &[u8],
        batch: u32,
        size: u32,
    ) -> anyhow::Result<(Vec<Address>, bool)> {
        let count = self.count(prefix)?;
        let start = batch.wrapping_mul(size);
        let end = start.wrapping_add(size);
        let addresses = (start..end.min(count))
            .map(|idx| self.item(prefix, idx + 1))
            .collect::<anyhow::Result<_>>()?;
        Ok((addresses, start >= count || end >= count))
    }
    fn tuple<'a>(&self, bytes: &'a [u8], name: &str) -> anyhow::Result<Rlp<'a>> {
        let row = exact_rlp(bytes, name)?;
        ensure!(
            row.is_list() && row.item_count()? == 2,
            "Invalid DPoS {name} record"
        );
        Ok(row)
    }
}

pub(super) fn prepare(
    owner: &FinalChain,
    request: &FinalChainNativeRequest,
    state: &dyn FinalChainNativeStateRead,
) -> Result<(FinalChainGas, PreparedKind), FinalChainNativeSessionError> {
    let tx = decode_dpos_transaction_for_execution(
        &request.input,
        request.caller,
        request.period,
        owner.rewards_config.fix_claim_all_block_num,
        owner.dpos_cornus_period,
        owner.rewards_config.phalaenopsis_period,
    );
    let admission = owner
        .native_invocation_admission_with_gas(
            &tx,
            request.period,
            request.depth,
            request.value.value(),
            request.supplied_gas,
            || required_gas(owner, request.period, &tx, &View(state)),
        )
        .map_err(|e| FinalChainNativeSessionError::Domain(e.to_string()))?;
    let kind = match admission.failure {
        Some(NativeAdmissionFailure::InsufficientGas) => PreparedKind::InsufficientGas,
        Some(NativeAdmissionFailure::NestedBeforeFix) => PreparedKind::NestedCallRejected,
        Some(NativeAdmissionFailure::NonPayable) => PreparedKind::NonPayable,
        None if !owner.is_on_cornus(request.period)
            && matches!(
                tx,
                DposTransaction::GetUndelegationV2(_) | DposTransaction::GetUndelegationsV2(_)
            ) =>
        {
            PreparedKind::AbiFailure(DposContractError::MethodNotSupported.legacy_message())
        }
        None => PreparedKind::Query {
            transaction: tx,
            abi_data_len: request.input.len().saturating_sub(4),
        },
    };
    Ok((admission.required_gas, kind))
}

fn required_gas(
    owner: &FinalChain,
    period: FinalChainBlockNumber,
    tx: &DposTransaction,
    view: &View<'_>,
) -> anyhow::Result<FinalChainGas> {
    use DposTransaction::*;
    let batched = |prefix: &[u8], batch, size| {
        dpos_batch_items_count(u64::from(view.count(prefix)?), batch, size as u64)
    };
    let reads = match tx {
        GetValidators(Ok(batch)) => batched(&[0, 5], *batch, DPOS_GET_VALIDATORS_MAX_COUNT)?,
        GetTotalDelegation(Ok(delegator)) => {
            u64::from(view.count(&custody::delegator_validators_prefix(*delegator))?)
        }
        GetDelegations(Ok(r)) => batched(
            &custody::delegator_validators_prefix(r.delegator),
            r.batch,
            DPOS_GET_DELEGATIONS_MAX_COUNT,
        )?,
        GetUndelegations(Ok(r)) => batched(
            &custody::undelegation_v1_validators_prefix(r.delegator),
            r.batch,
            DPOS_GET_UNDELEGATIONS_MAX_COUNT,
        )?,
        GetUndelegationsV2(Ok(r)) if owner.is_on_cornus(period) => view.v2_gas_reads(r)?,
        _ => {
            return dpos_transaction_required_gas(
                tx,
                period,
                owner.rewards_config.fix_claim_all_block_num,
                owner.dpos_cornus_period,
                None,
            );
        }
    };
    Ok((reads * DPOS_BATCH_GET_REWARDS_GAS).into())
}

pub(super) fn invoke(
    source: &TrieCallRules<'_>,
    delayed: &frozen_eligibility::FinalizedEligibility,
    request: &FinalChainNativeRequest,
    kind: PreparedKind,
    quote: FinalChainNativeGasQuote,
    state: &dyn FinalChainNativeStateRead,
) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
    let PreparedKind::Query {
        transaction: tx,
        abi_data_len,
    } = kind
    else {
        return invoke::terminal_result(kind, quote);
    };
    use DposTransaction::*;
    if matches!(
        &tx,
        IsValidatorEligible(Ok(_))
            | GetValidatorEligibleVotesCount(Ok(_))
            | GetTotalEligibleVotesCount
    ) {
        return query::delayed_eligibility_result(
            &source.trie_eligibility_policy()?,
            delayed,
            &tx,
            quote,
        );
    }
    let output = View(state)
        .current_output(&tx, source.owner().magnolia_active(request.period), || {
            Ok(source.trie_config()?.validator_maximum_stake)
        })
        .map_err(|e| FinalChainNativeSessionError::Domain(e.to_string()))?;
    let Some(output) = output else {
        return invoke::terminal_result(
            PreparedKind::AbiFailure(
                query::query_failure_diagnostic(&tx, abi_data_len)
                    .ok_or(FinalChainNativeSessionError::UnsupportedOperation)?,
            ),
            quote,
        );
    };
    Ok(FinalChainNativeInvocationResult::Completed(
        FinalChainNativeOutcome {
            status: FinalChainNativeStatus::Success,
            gas_used: quote.required_gas,
            output,
            account_mutations: vec![],
            raw_mutations: vec![],
            logs: vec![],
        },
    ))
}

fn static_page(rows: Vec<Vec<u8>>, end: bool) -> Vec<u8> {
    let mut out = abi_word_from_u64(64).to_vec();
    out.extend(abi_word_from_bool(end));
    out.extend(abi_word_from_u64(rows.len() as u64));
    for row in rows {
        out.extend(row);
    }
    out
}

impl View<'_> {
    fn current_output(
        &self,
        tx: &DposTransaction,
        extended: bool,
        maximum: impl FnOnce() -> anyhow::Result<U256>,
    ) -> anyhow::Result<Option<Vec<u8>>> {
        use DposTransaction::*;
        match tx {
            GetValidator(Ok(v)) => self.validator(*v, extended),
            GetValidators(Ok(batch)) => self.validators(None, *batch, extended).map(Some),
            GetValidatorsFor(Ok(r)) => self.validators(Some(r.owner), r.batch, extended).map(Some),
            GetTotalDelegation(Ok(d)) => self.total_delegation(*d).map(Some),
            GetDelegations(Ok(r)) => self.delegations(r, maximum()?, extended).map(Some),
            GetUndelegations(Ok(r)) => self.undelegations(r).map(Some),
            GetUndelegationsV2(Ok(r)) => self.undelegations_v2(r).map(Some),
            GetUndelegationV2(Ok(r)) => self.undelegation(r.delegator, r.validator, Some(r.id)),
            _ => Ok(None),
        }
    }
}
