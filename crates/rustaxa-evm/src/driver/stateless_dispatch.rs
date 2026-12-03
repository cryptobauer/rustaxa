//! Activation and invocation of stateless precompiles under the chain rules.

use super::ExecutionDriverError;
use crate::bls::{BlsPrecompile, BlsRegistry, PreparedBlsCall};
use crate::contracts::{
    CodeExecutionError, CodeExecutionStatus, NativeInvocationResult, NativePortError, NativeStatus,
    StatelessGasQuote, StatelessInvocation,
};
use crate::curve_precompiles::{OriginalCurvePrecompile, PreparedCurvePrecompileCall};
use crate::falcon::{FALCON_VERIFY_ADDRESS, PreparedFalconCall};
use crate::modexp::PreparedModexpCall;
use crate::native::NativeFrameOutcome;
use crate::p256::{P256_VERIFY_ADDRESS, PreparedP256Call};
use crate::profile::ExecutionProfile;
use crate::stateless::{OriginalStatelessPrecompile, PreparedStatelessCall};
use rustaxa_types::FinalChainGas;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum StatelessPrecompile {
    Original,
    Modexp,
    Curve(OriginalCurvePrecompile),
    Bls(BlsRegistry),
    P256,
    Falcon,
}

impl StatelessPrecompile {
    pub(super) fn at_address(address: [u8; 20], profile: ExecutionProfile) -> Option<Self> {
        if OriginalStatelessPrecompile::at_address(address).is_some() {
            return Some(Self::Original);
        }
        if address[..19] == [0; 19] && address[19] == 5 {
            return Some(Self::Modexp);
        }
        if let Some(curve) = OriginalCurvePrecompile::at_address(address) {
            return Some(Self::Curve(curve));
        }
        let registry = if profile.cacti() {
            match address {
                P256_VERIFY_ADDRESS => return Some(Self::P256),
                FALCON_VERIFY_ADDRESS => return Some(Self::Falcon),
                _ => BlsRegistry::Cacti,
            }
        } else if profile.ficus() {
            BlsRegistry::Ficus
        } else {
            return None;
        };
        BlsPrecompile::at_address(registry, address).map(|_| Self::Bls(registry))
    }

    fn invoke(
        self,
        invocation: StatelessInvocation,
        profile: ExecutionProfile,
    ) -> Result<(StatelessGasQuote, NativeInvocationResult), NativePortError> {
        match self {
            Self::Original => {
                let call = PreparedStatelessCall::prepare(invocation)?;
                Ok((call.quote(), call.invoke()?))
            }
            Self::Modexp => {
                let call = PreparedModexpCall::prepare(invocation)?;
                Ok((call.quote(), call.invoke()?))
            }
            Self::Curve(_) => {
                let call = PreparedCurvePrecompileCall::prepare(invocation)?;
                Ok((call.quote(), call.invoke()?))
            }
            Self::Bls(registry) => {
                let call = PreparedBlsCall::prepare(registry, invocation)?;
                Ok((call.quote(), call.invoke()?))
            }
            Self::P256 => {
                let call = PreparedP256Call::prepare(invocation)?;
                Ok((call.quote(), call.invoke()?))
            }
            Self::Falcon => {
                let call = if profile.correction_stage().bounded_falcon_abi() {
                    PreparedFalconCall::prepare_bounded(invocation)?
                } else {
                    PreparedFalconCall::prepare(invocation)?
                };
                Ok((call.quote(), call.invoke()?))
            }
        }
    }
}

/// Reports whether the default registry activates a stateless address.
///
/// The instruction phase selects the registry. BLAKE2F is active from Ficus,
/// even though the driver can execute it earlier when an explicit classifier
/// selects it. This check does not classify consensus-owned native addresses.
pub fn is_active_stateless_precompile(address: [u8; 20], profile: ExecutionProfile) -> bool {
    match StatelessPrecompile::at_address(address, profile) {
        Some(StatelessPrecompile::Curve(OriginalCurvePrecompile::Blake2F)) => profile.ficus(),
        Some(_) => true,
        None => false,
    }
}

pub(super) fn invoke_stateless(
    primitive: StatelessPrecompile,
    invocation: StatelessInvocation,
    profile: ExecutionProfile,
) -> Result<NativeFrameOutcome, ExecutionDriverError> {
    let id = invocation.id;
    let supplied_gas = invocation.supplied_gas;
    let address = invocation.contract;
    let (quote, result) = primitive
        .invoke(invocation, profile)
        .map_err(ExecutionDriverError::Stateless)?;
    result
        .validate_gas(&id, supplied_gas, quote)
        .map_err(ExecutionDriverError::StatelessResult)?;
    let NativeInvocationResult::Completed(outcome) = result else {
        return Ok(NativeFrameOutcome {
            input_aliases: Vec::new(),
            input_mutations: Vec::new(),
            status: CodeExecutionStatus::Failure(CodeExecutionError::OutOfGas),
            required_gas: quote.required_gas,
            gas_left: supplied_gas,
            output: Vec::new(),
        });
    };
    if !outcome.account_mutations.is_empty()
        || !outcome.raw_mutations.is_empty()
        || !outcome.logs.is_empty()
    {
        return Err(ExecutionDriverError::StatelessEffects { address });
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
        gas_left: FinalChainGas::new(supplied_gas.as_u64() - quote.required_gas.as_u64()),
        output: outcome.output,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::InstructionPhase;

    #[test]
    fn default_registry_tracks_phase_without_restricting_explicit_blake2f() {
        let californicum = ExecutionProfile::for_phase(InstructionPhase::Californicum);
        let ficus = ExecutionProfile::for_phase(InstructionPhase::Ficus);
        let cacti = ExecutionProfile::for_phase(InstructionPhase::Cacti);
        let address = |low| {
            let mut bytes = [0; 20];
            bytes[19] = low;
            bytes
        };
        for profile in [californicum, ficus, cacti] {
            for low in 1..=8 {
                assert!(is_active_stateless_precompile(address(low), profile));
            }
            assert!(!is_active_stateless_precompile(address(10), profile));
        }
        assert_eq!(
            StatelessPrecompile::at_address(address(9), californicum),
            Some(StatelessPrecompile::Curve(OriginalCurvePrecompile::Blake2F)),
        );
        assert!(!is_active_stateless_precompile(address(9), californicum));
        assert!(is_active_stateless_precompile(address(9), ficus));
        assert!(is_active_stateless_precompile(address(9), cacti));
        assert!(!is_active_stateless_precompile(address(12), californicum));
        assert_eq!(
            StatelessPrecompile::at_address(address(12), ficus),
            Some(StatelessPrecompile::Bls(BlsRegistry::Ficus))
        );
        assert_eq!(
            StatelessPrecompile::at_address(address(12), cacti),
            Some(StatelessPrecompile::Bls(BlsRegistry::Cacti))
        );
        assert!(is_active_stateless_precompile(address(19), ficus));
        assert!(!is_active_stateless_precompile(address(19), cacti));
        for address in [P256_VERIFY_ADDRESS, FALCON_VERIFY_ADDRESS] {
            assert!(!is_active_stateless_precompile(address, ficus));
            assert!(is_active_stateless_precompile(address, cacti));
        }
    }
}
