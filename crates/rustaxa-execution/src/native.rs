//! Real native domain conversion for detached pending-period execution.

use rustaxa_consensus::native_projection_context::{
    FinalChainNativeInvocationContext, FinalChainNativeRewardsContext,
};
use rustaxa_consensus::native_session::{
    FinalChainFinishedNativeTransition, FinalChainImportedNativeSimulation,
    FinalChainNativeExecutionProbe, FinalChainNativeGasQuote, FinalChainNativeInvocationId,
    FinalChainNativeInvocationResult, FinalChainNativeRequest, FinalChainNativeSessionError,
    FinalChainNativeSimulation, FinalChainNativeStateRead, FinalChainPreparedNativeSession,
};
use rustaxa_evm::contracts::{
    NativeExecutionPort, NativeGasQuote, NativeInvocation, NativeInvocationId,
    NativeInvocationResult, NativeJournalRead, NativePortError,
};

use rustaxa_evm::simulation::{CorrectedSimulationNative, SimulationBinding};

mod conversion;
mod read_recording;
#[cfg(test)]
mod tests;

use conversion::{
    consensus_id, consensus_request, native_alias, native_id, native_input_mutation,
    native_outcome, native_port_error,
};
pub(crate) use conversion::{ordinary_mutations, raw_mutations};
use read_recording::{RecordedReads, RecordingRead};

struct PendingInvocation {
    request: FinalChainNativeRequest,
    quote: NativeGasQuote,
    reads: RecordedReads,
}

trait NativeBackend {
    fn correction_stage(&self) -> rustaxa_evm::profile::CorrectionStage;
    fn validate_context(&mut self) -> Result<(), FinalChainNativeSessionError>;
    fn prepare(
        &mut self,
        request: &FinalChainNativeRequest,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeGasQuote, FinalChainNativeSessionError>;
    fn invoke(
        &mut self,
        request: &FinalChainNativeRequest,
        quote: FinalChainNativeGasQuote,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError>;
    fn input_aliases(
        &mut self,
        id: FinalChainNativeInvocationId,
    ) -> Result<
        Vec<rustaxa_consensus::native_session::FinalChainNativeInputAlias>,
        FinalChainNativeSessionError,
    >;
    fn input_mutations(
        &mut self,
        id: FinalChainNativeInvocationId,
    ) -> Result<
        Vec<rustaxa_consensus::native_session::FinalChainNativeInputMutation>,
        FinalChainNativeSessionError,
    >;
}

struct NativePortCore<B> {
    backend: B,
    pending: Option<PendingInvocation>,
    failed: bool,
    invocation_contexts: Option<Vec<FinalChainNativeInvocationContext>>,
}

impl<B: NativeBackend> NativePortCore<B> {
    fn new(backend: B) -> Self {
        Self {
            backend,
            pending: None,
            failed: false,
            invocation_contexts: None,
        }
    }

    fn validate_context(&mut self) -> Result<(), NativePortError> {
        self.checked(|this| this.backend.validate_context().map_err(native_port_error))
    }
    fn checked<T>(
        &mut self,
        action: impl FnOnce(&mut Self) -> Result<T, NativePortError>,
    ) -> Result<T, NativePortError> {
        if self.failed {
            return Err(native_port_error(FinalChainNativeSessionError::Aborted));
        }
        let result = action(self);
        if result.is_err() {
            self.failed = true;
            self.pending = None;
        }
        result
    }
}

/// Native port with private pending-period state and no publication authority.
/// The caller must drop the complete candidate on a driver hard error.
///
/// Corrected simulation requires a port bound to an authenticated checkpoint.
/// A plain probe cannot supply that binding.
///
/// ```compile_fail,E0277
/// use rustaxa_evm::simulation::CorrectedSimulationNative;
/// use rustaxa_execution::native::ProbeNativeExecutionPort;
///
/// fn require_binding<P: CorrectedSimulationNative>() {}
/// require_binding::<ProbeNativeExecutionPort<'_>>();
/// ```
pub struct ProbeNativeExecutionPort<'a> {
    core: NativePortCore<ProbeBackend<'a>>,
}

impl<'a> ProbeNativeExecutionPort<'a> {
    /// Takes a qualified detached native probe.
    pub fn new(probe: FinalChainNativeExecutionProbe<'a>) -> Self {
        Self {
            core: NativePortCore::new(ProbeBackend::Pending(probe)),
        }
    }

    /// Uses a detached historical session without adding source qualification.
    /// The caller must bind native and delayed physical sources separately.
    /// This constructor does not qualify the pending-period bridge policy.
    pub fn historical(probe: FinalChainNativeSimulation<'a>) -> Self {
        Self {
            core: NativePortCore::new(ProbeBackend::Historical(probe)),
        }
    }

    pub(crate) fn imported(probe: FinalChainImportedNativeSimulation<'a>) -> Self {
        Self {
            core: NativePortCore::new(ProbeBackend::Imported(probe)),
        }
    }

    /// Rechecks the detached owner's descriptor and scheduler before use.
    pub fn validate_context(&mut self) -> Result<(), NativePortError> {
        self.core.validate_context()
    }
}

/// A disposable native port with a required corrected simulation binding.
pub(crate) struct CorrectedNativeSimulationPort<'a> {
    port: ProbeNativeExecutionPort<'a>,
    binding: SimulationBinding,
}

impl<'a> CorrectedNativeSimulationPort<'a> {
    pub(crate) fn from_port(
        port: ProbeNativeExecutionPort<'a>,
        binding: SimulationBinding,
    ) -> Self {
        Self { port, binding }
    }
}

impl CorrectedSimulationNative for CorrectedNativeSimulationPort<'_> {
    fn simulation_binding(&self) -> &SimulationBinding {
        &self.binding
    }
}

impl NativeExecutionPort for CorrectedNativeSimulationPort<'_> {
    fn correction_stage(&self) -> Option<rustaxa_evm::profile::CorrectionStage> {
        self.port.correction_stage()
    }
    fn input_aliases(
        &mut self,
        id: NativeInvocationId,
    ) -> Result<Vec<rustaxa_evm::contracts::NativeInputAlias>, NativePortError> {
        self.port.input_aliases(id)
    }
    fn input_mutations(
        &mut self,
        id: NativeInvocationId,
    ) -> Result<Vec<rustaxa_evm::contracts::NativeInputMutation>, NativePortError> {
        self.port.input_mutations(id)
    }
    fn prepare(
        &mut self,
        invocation: &NativeInvocation,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeGasQuote, NativePortError> {
        self.port.prepare(invocation, journal)
    }
    fn invoke(
        &mut self,
        invocation: &NativeInvocation,
        quote: NativeGasQuote,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeInvocationResult, NativePortError> {
        self.port.invoke(invocation, quote, journal)
    }
}

pub(crate) struct PreparedNativeExecutionPort {
    core: NativePortCore<FinalChainPreparedNativeSession>,
}

impl PreparedNativeExecutionPort {
    pub(crate) fn new(session: FinalChainPreparedNativeSession) -> Self {
        let mut core = NativePortCore::new(session);
        core.invocation_contexts = Some(Vec::new());
        Self { core }
    }

    pub(crate) fn validate_context(&mut self) -> Result<(), NativePortError> {
        self.core.validate_context()
    }

    pub(crate) fn finish(
        self,
        plan: rustaxa_consensus::final_chain_execution::FinalChainPreparedExternalEvmRewardsStatsPlan,
        journal: &dyn NativeJournalRead,
    ) -> Result<
        (
            FinalChainFinishedNativeTransition,
            Vec<FinalChainNativeInvocationContext>,
            FinalChainNativeRewardsContext,
        ),
        NativePortError,
    > {
        if self.core.failed {
            return Err(native_port_error(FinalChainNativeSessionError::Aborted));
        }
        if self.core.pending.is_some() {
            return Err(native_port_error(
                FinalChainNativeSessionError::QuoteOutstanding,
            ));
        }
        let read = RecordingRead::new(journal, RecordedReads::default());
        let transition = self
            .core
            .backend
            .finish_rewards(plan, &read)
            .map_err(native_port_error)?;
        let reads = read.into_reads();
        let reward = transition.rewards();
        let context = FinalChainNativeRewardsContext {
            boundaries: reward.boundaries.clone(),
            accounts: reads.accounts.into_iter().collect(),
            raw_reads: RecordedReads::raw_reads(reads.raw),
            ordinary_mutations: reward.account_mutations.clone(),
            raw_mutations: reward.raw_mutations.clone(),
        };
        Ok((
            transition,
            self.core.invocation_contexts.unwrap_or_default(),
            context,
        ))
    }
}

#[expect(
    clippy::large_enum_variant,
    reason = "Each port owns one inline session for the full probe or simulation"
)]
enum ProbeBackend<'a> {
    Pending(FinalChainNativeExecutionProbe<'a>),
    Historical(FinalChainNativeSimulation<'a>),
    Imported(FinalChainImportedNativeSimulation<'a>),
}

impl NativeBackend for ProbeBackend<'_> {
    fn validate_context(&mut self) -> Result<(), FinalChainNativeSessionError> {
        match self {
            Self::Pending(probe) => probe.validate_context(),
            Self::Historical(_) | Self::Imported(_) => Ok(()),
        }
    }
    fn correction_stage(&self) -> rustaxa_evm::profile::CorrectionStage {
        match self {
            Self::Pending(probe) => probe.correction_stage(),
            Self::Historical(probe) => probe.correction_stage(),
            Self::Imported(probe) => probe.correction_stage(),
        }
    }
    fn prepare(
        &mut self,
        request: &FinalChainNativeRequest,
        read: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeGasQuote, FinalChainNativeSessionError> {
        match self {
            Self::Pending(probe) => probe.prepare(request, read),
            Self::Historical(probe) => probe.prepare(request, read),
            Self::Imported(probe) => probe.prepare(request, read),
        }
    }
    fn invoke(
        &mut self,
        request: &FinalChainNativeRequest,
        quote: FinalChainNativeGasQuote,
        read: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
        match self {
            Self::Pending(probe) => probe.invoke(request, quote, read),
            Self::Historical(probe) => probe.invoke(request, quote, read),
            Self::Imported(probe) => probe.invoke(request, quote, read),
        }
    }
    fn input_aliases(
        &mut self,
        id: FinalChainNativeInvocationId,
    ) -> Result<
        Vec<rustaxa_consensus::native_session::FinalChainNativeInputAlias>,
        FinalChainNativeSessionError,
    > {
        match self {
            Self::Pending(probe) => probe.input_aliases(id),
            Self::Historical(probe) => probe.input_aliases(id),
            Self::Imported(probe) => probe.input_aliases(id),
        }
    }
    fn input_mutations(
        &mut self,
        id: FinalChainNativeInvocationId,
    ) -> Result<
        Vec<rustaxa_consensus::native_session::FinalChainNativeInputMutation>,
        FinalChainNativeSessionError,
    > {
        match self {
            Self::Pending(probe) => probe.input_mutations(id),
            Self::Historical(probe) => probe.input_mutations(id),
            Self::Imported(probe) => probe.input_mutations(id),
        }
    }
}

impl NativeBackend for FinalChainPreparedNativeSession {
    fn correction_stage(&self) -> rustaxa_evm::profile::CorrectionStage {
        self.correction_stage()
    }
    fn validate_context(&mut self) -> Result<(), FinalChainNativeSessionError> {
        self.validate_context()
    }
    fn prepare(
        &mut self,
        request: &FinalChainNativeRequest,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeGasQuote, FinalChainNativeSessionError> {
        self.prepare(request, state)
    }
    fn invoke(
        &mut self,
        request: &FinalChainNativeRequest,
        quote: FinalChainNativeGasQuote,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
        self.invoke(request, quote, state)
    }
    fn input_aliases(
        &mut self,
        id: FinalChainNativeInvocationId,
    ) -> Result<
        Vec<rustaxa_consensus::native_session::FinalChainNativeInputAlias>,
        FinalChainNativeSessionError,
    > {
        self.input_aliases(id)
    }
    fn input_mutations(
        &mut self,
        id: FinalChainNativeInvocationId,
    ) -> Result<
        Vec<rustaxa_consensus::native_session::FinalChainNativeInputMutation>,
        FinalChainNativeSessionError,
    > {
        self.input_mutations(id)
    }
}

impl<B: NativeBackend> NativeExecutionPort for NativePortCore<B> {
    fn correction_stage(&self) -> Option<rustaxa_evm::profile::CorrectionStage> {
        Some(self.backend.correction_stage())
    }

    fn input_aliases(
        &mut self,
        id: NativeInvocationId,
    ) -> Result<Vec<rustaxa_evm::contracts::NativeInputAlias>, NativePortError> {
        self.checked(|this| {
            this.backend
                .input_aliases(consensus_id(id))
                .map(|rows| rows.into_iter().map(native_alias).collect())
                .map_err(native_port_error)
        })
    }

    fn input_mutations(
        &mut self,
        id: NativeInvocationId,
    ) -> Result<Vec<rustaxa_evm::contracts::NativeInputMutation>, NativePortError> {
        self.checked(|this| {
            this.backend
                .input_mutations(consensus_id(id))
                .map(|rows| rows.into_iter().map(native_input_mutation).collect())
                .map_err(native_port_error)
        })
    }

    fn prepare(
        &mut self,
        invocation: &NativeInvocation,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeGasQuote, NativePortError> {
        self.checked(|this| {
            if this.pending.is_some() {
                return Err(native_port_error(
                    FinalChainNativeSessionError::QuoteOutstanding,
                ));
            }
            let request = consensus_request(invocation);
            let read = RecordingRead::new(journal, RecordedReads::default());
            let quote = this
                .backend
                .prepare(&request, &read)
                .map_err(native_port_error)?;
            let quote = NativeGasQuote {
                invocation: native_id(quote.invocation),
                required_gas: quote.required_gas,
            };
            this.pending = Some(PendingInvocation {
                request,
                quote,
                reads: read.into_reads(),
            });
            Ok(quote)
        })
    }

    fn invoke(
        &mut self,
        invocation: &NativeInvocation,
        quote: NativeGasQuote,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeInvocationResult, NativePortError> {
        self.checked(|this| {
            let request = consensus_request(invocation);
            let pending = this
                .pending
                .take()
                .ok_or_else(|| native_port_error(FinalChainNativeSessionError::NotPrepared))?;
            if pending.request != request || pending.quote != quote {
                return Err(NativePortError::QuoteMismatch);
            }
            let read = RecordingRead::new(journal, pending.reads);
            read.validate_previous().map_err(|error| {
                native_port_error(FinalChainNativeSessionError::StateRead(error))
            })?;
            let result = this
                .backend
                .invoke(
                    &request,
                    FinalChainNativeGasQuote {
                        invocation: consensus_id(quote.invocation),
                        required_gas: quote.required_gas,
                    },
                    &read,
                )
                .map_err(native_port_error)?;
            if let Some(contexts) = &mut this.invocation_contexts {
                let (ordinary_mutations, raw_mutations) = match &result {
                    FinalChainNativeInvocationResult::InsufficientGas { .. } => {
                        (Vec::new(), Vec::new())
                    }
                    FinalChainNativeInvocationResult::Completed(outcome) => (
                        outcome.account_mutations.clone(),
                        outcome.raw_mutations.clone(),
                    ),
                };
                let reads = read.into_reads();
                contexts.push(FinalChainNativeInvocationContext {
                    request,
                    accounts: reads.accounts.into_iter().collect(),
                    raw_reads: RecordedReads::raw_reads(reads.raw),
                    ordinary_mutations,
                    raw_mutations,
                });
            }
            match result {
                FinalChainNativeInvocationResult::InsufficientGas { required_gas } => {
                    Ok(NativeInvocationResult::InsufficientGas { required_gas })
                }
                FinalChainNativeInvocationResult::Completed(outcome) => {
                    Ok(NativeInvocationResult::Completed(native_outcome(outcome)?))
                }
            }
        })
    }
}

impl NativeExecutionPort for ProbeNativeExecutionPort<'_> {
    fn correction_stage(&self) -> Option<rustaxa_evm::profile::CorrectionStage> {
        self.core.correction_stage()
    }
    fn input_aliases(
        &mut self,
        id: NativeInvocationId,
    ) -> Result<Vec<rustaxa_evm::contracts::NativeInputAlias>, NativePortError> {
        self.core.input_aliases(id)
    }
    fn input_mutations(
        &mut self,
        id: NativeInvocationId,
    ) -> Result<Vec<rustaxa_evm::contracts::NativeInputMutation>, NativePortError> {
        self.core.input_mutations(id)
    }
    fn prepare(
        &mut self,
        invocation: &NativeInvocation,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeGasQuote, NativePortError> {
        self.core.prepare(invocation, journal)
    }
    fn invoke(
        &mut self,
        invocation: &NativeInvocation,
        quote: NativeGasQuote,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeInvocationResult, NativePortError> {
        self.core.invoke(invocation, quote, journal)
    }
}

impl NativeExecutionPort for PreparedNativeExecutionPort {
    fn correction_stage(&self) -> Option<rustaxa_evm::profile::CorrectionStage> {
        self.core.correction_stage()
    }
    fn input_aliases(
        &mut self,
        id: NativeInvocationId,
    ) -> Result<Vec<rustaxa_evm::contracts::NativeInputAlias>, NativePortError> {
        self.core.input_aliases(id)
    }
    fn input_mutations(
        &mut self,
        id: NativeInvocationId,
    ) -> Result<Vec<rustaxa_evm::contracts::NativeInputMutation>, NativePortError> {
        self.core.input_mutations(id)
    }
    fn prepare(
        &mut self,
        invocation: &NativeInvocation,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeGasQuote, NativePortError> {
        self.core.prepare(invocation, journal)
    }
    fn invoke(
        &mut self,
        invocation: &NativeInvocation,
        quote: NativeGasQuote,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeInvocationResult, NativePortError> {
        self.core.invoke(invocation, quote, journal)
    }
}
