//! State and native binding checks for corrected simulation and gas estimation.

use rustaxa_types::concrete_state::{ConcreteStateIdentity, ConcreteStateRead};

use super::{
    SimulationError, SimulationResult, simulate_ordinary_inner, simulate_with_native_inner,
};
use crate::{
    contracts::{
        BlockHashRead, ExecutionBlockContext, ExecutionTransaction, NativeExecutionPort,
        NativePortError, TransactionExecutionResult,
    },
    driver::NativeAddressClassifier,
    envelope::EnvelopeRules,
    profile::{CorrectionStage, ExecutionProfile},
};

/// Immutable selection for one corrected simulation and all its gas probes.
///
/// Equality checks these facts. It does not authenticate a native semantic
/// snapshot. The application adapter must verify the finalized root, chain
/// configuration, profile, envelope rules and delayed views independently.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SimulationBinding {
    /// Exact committed period and root selected by the caller.
    pub state: ConcreteStateIdentity,
    /// Fixed block facts, including the chain identifier.
    pub block: ExecutionBlockContext,
    /// Fixed instruction phase and non-Historical correction stage.
    pub profile: ExecutionProfile,
    /// Fixed envelope admission rules.
    pub envelope_rules: EnvelopeRules,
}

/// Native port with independently verified disposable simulation provenance.
///
/// Implementations must own a fresh, unpublished simulation session, selected
/// from the finalized state in the binding. A pending-period session is not
/// sufficient. The owner must authenticate the semantic snapshot and delayed
/// reads before returning this port. Copying the requested binding alone does
/// not meet this contract. This module checks structural equality and the
/// native port's construction-bound stage; it cannot inspect semantic origins.
pub trait CorrectedSimulationNative: NativeExecutionPort {
    /// Returns the independently verified origin facts for this private port.
    fn simulation_binding(&self) -> &SimulationBinding;
}

/// Reusable immutable selection for disposable corrected CALL and CREATE.
///
/// Each invocation creates and drops a fresh journal, native sequence and port.
/// The committed reader must remain immutable for this object's lifetime.
/// Results contain execution facts only and have no publication capability.
/// This API does not select an application, bridge or RPC route.
pub struct CorrectedSimulation<'a, R: ConcreteStateRead + ?Sized> {
    reader: &'a R,
    binding: SimulationBinding,
}

impl<'a, R: ConcreteStateRead + ?Sized> CorrectedSimulation<'a, R> {
    /// Selects one explicit corrected profile and exact committed state.
    ///
    /// Historical profiles fail before reader access. The expected identity
    /// must match the reader's period and root, and the block must select that
    /// period. No account read or native factory runs during construction.
    pub fn new(reader: &'a R, binding: SimulationBinding) -> Result<Self, SimulationError> {
        if binding.profile.correction_stage() == CorrectionStage::Historical {
            return Err(SimulationError::HistoricalCorrectionStage);
        }
        let actual = reader.identity();
        if actual != binding.state {
            return Err(SimulationError::StateIdentityMismatch {
                expected: binding.state,
                actual,
            });
        }
        if binding.state.period != binding.block.period {
            return Err(SimulationError::StatePeriodMismatch {
                state: binding.state,
                requested: binding.block.period,
            });
        }
        Ok(Self { reader, binding })
    }

    /// Returns the fixed selection without any state-write capability.
    pub fn binding(&self) -> &SimulationBinding {
        &self.binding
    }

    fn validate_reader(&self) -> Result<(), SimulationError> {
        let actual = self.reader.identity();
        if actual != self.binding.state {
            return Err(SimulationError::StateIdentityMismatch {
                expected: self.binding.state,
                actual,
            });
        }
        Ok(())
    }

    /// Executes ordinary CALL or CREATE with a new corrected journal.
    ///
    /// Sender nonce substitution, value and gas admission, outputs and code
    /// failures use the same driver as the Historical wrappers.
    pub fn ordinary<B: BlockHashRead, N: NativeAddressClassifier>(
        &self,
        block_hashes: &B,
        native_addresses: &N,
        transaction: &ExecutionTransaction,
    ) -> Result<SimulationResult, SimulationError> {
        self.validate_reader()?;
        simulate_ordinary_inner(
            self.reader,
            self.binding.state,
            block_hashes,
            native_addresses,
            &self.binding.block,
            transaction,
            self.binding.envelope_rules,
            self.binding.profile,
        )
    }

    /// Executes CALL or CREATE with one fresh native simulation port.
    ///
    /// The factory owns origin authentication described by
    /// [`CorrectedSimulationNative`]. Structural binding and exact native stage
    /// checks occur before driver admission, prepare or invoke. A sender read
    /// and unsupported-kind guard precede factory use. All private execution
    /// state is dropped on success, ordinary failure and infrastructure error.
    pub fn with_native<B, A, C, P, F>(
        &self,
        block_hashes: &B,
        all_native_addresses: &A,
        consensus_native_addresses: &C,
        native_factory: F,
        transaction: &ExecutionTransaction,
    ) -> Result<SimulationResult, SimulationError>
    where
        B: BlockHashRead,
        A: NativeAddressClassifier,
        C: NativeAddressClassifier,
        P: CorrectedSimulationNative,
        F: FnOnce(&SimulationBinding) -> Result<P, NativePortError>,
    {
        self.validate_reader()?;
        simulate_with_native_inner(
            self.reader,
            self.binding.state,
            block_hashes,
            all_native_addresses,
            consensus_native_addresses,
            |_| {
                let port = native_factory(&self.binding).map_err(SimulationError::NativeSession)?;
                let expected = self.binding.profile.correction_stage();
                if port.simulation_binding() != &self.binding {
                    return Err(SimulationError::NativeBindingMismatch);
                }
                let actual = port.correction_stage();
                if actual != Some(expected) {
                    return Err(SimulationError::NativeCorrectionStageMismatch {
                        expected,
                        actual,
                    });
                }
                Ok(port)
            },
            &self.binding.block,
            transaction,
            self.binding.envelope_rules,
            self.binding.profile,
        )
    }

    /// Estimates gas with fresh execution state for each candidate.
    ///
    /// Only completed execution outcomes enter the caller's presentation mapper.
    /// Native, reader and other infrastructure errors bypass that mapper and
    /// return [`crate::estimate::EstimateError::Callback`] immediately. The
    /// mapper owns normal consensus/code error text and RPC presentation policy.
    /// The factory must create a new private port for every probe, including
    /// after an earlier failed candidate; mutable sessions cannot be reused.
    pub fn estimate_with_native<B, A, C, P, F, M>(
        &self,
        block_hashes: &B,
        all_native_addresses: &A,
        consensus_native_addresses: &C,
        mut native_factory: F,
        transaction: &ExecutionTransaction,
        mut map_result: M,
    ) -> Result<u64, crate::estimate::EstimateError<SimulationError>>
    where
        B: BlockHashRead,
        A: NativeAddressClassifier,
        C: NativeAddressClassifier,
        P: CorrectedSimulationNative,
        F: FnMut(&SimulationBinding) -> Result<P, NativePortError>,
        M: FnMut(TransactionExecutionResult) -> crate::estimate::EstimateProbe,
    {
        let mut request = transaction.clone();
        crate::estimate::estimate_gas(transaction.gas_limit.as_u64(), |gas| {
            request.gas_limit = gas.into();
            let result = self.with_native(
                block_hashes,
                all_native_addresses,
                consensus_native_addresses,
                &mut native_factory,
                &request,
            )?;
            Ok(map_result(result.execution))
        })
    }
}
