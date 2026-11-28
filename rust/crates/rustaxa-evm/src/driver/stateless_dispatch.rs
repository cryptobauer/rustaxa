//! Activation and invocation of stateless precompiles under Taraxa rules.

use super::ExecutionDriverError;
use crate::bls::{BlsPrecompile, BlsRegistry, PreparedBlsCall};
use crate::contracts::{
    CodeExecutionError, CodeExecutionStatus, NativeInvocationResult, NativeStatus,
    StatelessInvocation,
};
use crate::curve_precompiles::{OriginalCurvePrecompile, PreparedCurvePrecompileCall};
use crate::falcon::{FALCON_VERIFY_ADDRESS, PreparedFalconCall};
use crate::modexp::PreparedModexpCall;
use crate::native::NativeFrameOutcome;
use crate::p256::{P256_VERIFY_ADDRESS, PreparedP256Call};
use crate::profile::TaraxaProfile;
use crate::stateless::{OriginalStatelessPrecompile, PreparedStatelessCall};
use rustaxa_types::FinalChainGas;

fn bls_registry(profile: TaraxaProfile) -> Option<BlsRegistry> {
    if profile.cacti() {
        Some(BlsRegistry::Cacti)
    } else if profile.ficus() {
        Some(BlsRegistry::Ficus)
    } else {
        None
    }
}

pub(super) fn is_reviewed_stateless_address(address: [u8; 20], profile: TaraxaProfile) -> bool {
    OriginalStatelessPrecompile::at_address(address).is_some()
        || (address[..19] == [0; 19] && address[19] == 5)
        || OriginalCurvePrecompile::at_address(address).is_some()
        || (profile.cacti() && matches!(address, P256_VERIFY_ADDRESS | FALCON_VERIFY_ADDRESS))
        || bls_registry(profile)
            .is_some_and(|registry| BlsPrecompile::at_address(registry, address).is_some())
}

pub(super) fn invoke_stateless(
    invocation: StatelessInvocation,
    profile: TaraxaProfile,
) -> Result<NativeFrameOutcome, ExecutionDriverError> {
    let expected = invocation.clone();
    let (quote, result) = if OriginalStatelessPrecompile::at_address(invocation.contract).is_some()
    {
        let prepared =
            PreparedStatelessCall::prepare(invocation).map_err(ExecutionDriverError::Stateless)?;
        let quote = prepared.quote();
        let result = prepared.invoke().map_err(ExecutionDriverError::Stateless)?;
        (quote, result)
    } else if invocation.contract[..19] == [0; 19] && invocation.contract[19] == 5 {
        let prepared =
            PreparedModexpCall::prepare(invocation).map_err(ExecutionDriverError::Stateless)?;
        let quote = prepared.quote();
        let result = prepared.invoke().map_err(ExecutionDriverError::Stateless)?;
        (quote, result)
    } else if invocation.contract == FALCON_VERIFY_ADDRESS {
        let prepared = if profile.correction_stage().bounded_falcon_abi() {
            PreparedFalconCall::prepare_bounded(invocation)
        } else {
            PreparedFalconCall::prepare(invocation)
        }
        .map_err(ExecutionDriverError::Stateless)?;
        let quote = prepared.quote();
        let result = prepared.invoke().map_err(ExecutionDriverError::Stateless)?;
        (quote, result)
    } else if invocation.contract == P256_VERIFY_ADDRESS {
        let prepared =
            PreparedP256Call::prepare(invocation).map_err(ExecutionDriverError::Stateless)?;
        let quote = prepared.quote();
        let result = prepared.invoke().map_err(ExecutionDriverError::Stateless)?;
        (quote, result)
    } else if let Some(registry) = bls_registry(profile)
        .filter(|registry| BlsPrecompile::at_address(*registry, invocation.contract).is_some())
    {
        let prepared = PreparedBlsCall::prepare(registry, invocation)
            .map_err(ExecutionDriverError::Stateless)?;
        let quote = prepared.quote();
        let result = prepared.invoke().map_err(ExecutionDriverError::Stateless)?;
        (quote, result)
    } else {
        let prepared = PreparedCurvePrecompileCall::prepare(invocation)
            .map_err(ExecutionDriverError::Stateless)?;
        let quote = prepared.quote();
        let result = prepared.invoke().map_err(ExecutionDriverError::Stateless)?;
        (quote, result)
    };
    result
        .validate(&expected, quote)
        .map_err(ExecutionDriverError::StatelessResult)?;
    let NativeInvocationResult::Completed(outcome) = result else {
        return Ok(NativeFrameOutcome {
            input_aliases: Vec::new(),
            input_mutations: Vec::new(),
            status: CodeExecutionStatus::Failure(CodeExecutionError::OutOfGas),
            required_gas: quote.required_gas,
            gas_left: expected.supplied_gas,
            output: Vec::new(),
        });
    };
    if !outcome.account_mutations.is_empty()
        || !outcome.raw_mutations.is_empty()
        || !outcome.logs.is_empty()
    {
        return Err(ExecutionDriverError::StatelessEffects {
            address: expected.contract,
        });
    }
    Ok(NativeFrameOutcome {
        input_aliases: Vec::new(),
        input_mutations: Vec::new(),
        status: match outcome.status {
            NativeStatus::Success => CodeExecutionStatus::Success,
            NativeStatus::ContractFailure(error) => {
                CodeExecutionStatus::Failure(CodeExecutionError::Native(error))
            }
        },
        required_gas: quote.required_gas,
        gas_left: FinalChainGas::new(expected.supplied_gas.as_u64() - quote.required_gas.as_u64()),
        output: outcome.output,
    })
}
