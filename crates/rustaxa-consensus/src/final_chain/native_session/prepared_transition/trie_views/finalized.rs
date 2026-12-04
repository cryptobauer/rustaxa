//! Serve direct calls at the requested finalized header and configured eligibility delay.
use super::*;
use frozen_eligibility::{EligibilityPolicy, FinalizedEligibility};

struct FinalizedStorage(FinalizedEligibility);
impl FinalChainNativeStateRead for FinalizedStorage {
    fn raw_storage(
        &self,
        address: Address,
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        self.0
            .slot(address, key.0)
            .map(|bytes| {
                bytes
                    .map(ConcreteRead::Present)
                    .unwrap_or(ConcreteRead::Absent)
            })
            .map_err(|e| FinalChainNativeStateReadError::Invariant(e.to_string()))
    }
}

impl FinalChain {
    pub(in crate::final_chain) fn imported_getter_call(
        &self,
        request: &FinalChainCallRequest,
    ) -> anyhow::Result<Option<FinalChainCallOutcome>> {
        let p = request.block_number;
        let tx = decode_dpos_transaction_for_execution(
            &request.input,
            request.sender,
            p,
            self.rewards_config.fix_claim_all_block_num,
            self.dpos_cornus_period,
            self.dpos_phalaenopsis_period,
        );
        if !query::is_query(&tx) {
            return Ok(None);
        }
        let failure = |gas_used, code_err| {
            Some(FinalChainCallOutcome {
                gas_used,
                code_err,
                ..Default::default()
            })
        };
        if self.is_on_cornus(p) && !request.value.is_zero() {
            return Ok(failure(
                FinalChainGas::ZERO,
                "DPoS method is not payable".into(),
            ));
        }
        use DposTransaction::*;
        let reader = self
            .imported_concrete_reader()?
            .context("Missing imported DPoS state")?;
        let policy = EligibilityPolicy::from_retained_config(&reader, p, &self.rewards_config)?;
        let eligibility = matches!(
            tx,
            IsValidatorEligible(_) | GetValidatorEligibleVotesCount(_) | GetTotalEligibleVotesCount
        );
        let height = if eligibility { policy.period.into() } else { p };
        let state = FinalizedStorage(FinalizedEligibility::at_header(
            reader,
            &self.storage,
            height,
        )?);
        let view = View(&state);
        let gas_used = required_gas(self, p, &tx, &view)?;
        if request.gas_limit < gas_used {
            return Ok(failure(request.gas_limit, "out of gas".into()));
        }
        if !self.is_on_cornus(p) && matches!(tx, GetUndelegationV2(_) | GetUndelegationsV2(_)) {
            return Ok(failure(
                gas_used,
                DposContractError::MethodNotSupported.legacy_message(),
            ));
        }
        let output = match &tx {
            IsValidatorEligible(Ok(address)) => {
                Some(abi_word_from_bool(state.0.eligible(*address, &policy)?).to_vec())
            }
            GetValidatorEligibleVotesCount(Ok(address)) => {
                Some(abi_word_from_u64(state.0.validator_votes(*address, &policy)?).to_vec())
            }
            GetTotalEligibleVotesCount => {
                Some(abi_word_from_u64(state.0.total_votes(&policy)?).to_vec())
            }
            _ => view.current_output(&tx, self.magnolia_active(p), || Ok(policy.maximum))?,
        };
        let Some(code_retval) = output else {
            let error = match tx {
                IsValidatorEligible(Err(e))
                | GetValidatorEligibleVotesCount(Err(e))
                | GetValidator(Err(e))
                | GetValidators(Err(e))
                | GetValidatorsFor(Err(e))
                | GetDelegations(Err(e))
                | GetTotalDelegation(Err(e))
                | GetUndelegations(Err(e))
                | GetUndelegationsV2(Err(e))
                | GetUndelegationV2(Err(e)) => e,
                GetValidator(Ok(_)) => "Validator does not exist".into(),
                GetUndelegationV2(Ok(_)) => "Undelegation does not exist".into(),
                _ => anyhow::bail!("Missing DPoS query result"),
            };
            return Ok(failure(gas_used, error));
        };
        Ok(Some(FinalChainCallOutcome {
            gas_used,
            code_retval,
            ..Default::default()
        }))
    }
}
