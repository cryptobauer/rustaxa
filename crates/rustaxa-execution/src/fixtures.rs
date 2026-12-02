//! Ordered, detached execution over a closed or immutably borrowed concrete owner.
use std::sync::Arc;

use crate::{
    native::ProbeNativeExecutionPort,
    production_transition::{Hashes, Natives, historical_profile},
};
use anyhow::{Result, ensure};
use num_bigint::BigUint;
use rlp::RlpStream;
use rustaxa_consensus::{FinalChain, pbft_execution_validation::*};
use rustaxa_evm::{contracts::ExecutionBlockContext, input::LegacyInputKind};
use rustaxa_storage::{
    BorrowedConcreteExecutionProbe, ConcreteCheckpointReaders, ConcreteExecutionProbe,
    ConcreteExecutionProbeView, ConcreteObserverPhaseDelta,
};
use rustaxa_types::{
    FinalChainGas,
    concrete_state::execution::ConcreteExecutionRead,
    concrete_state::{ConcreteRead, ConcreteReadError, ConcreteStateIdentity},
};

#[cfg(test)]
#[allow(
    dead_code,
    reason = "These tests use a subset of the shared genesis fixtures."
)]
#[path = "../../rustaxa-evm/tests/support/mixed_genesis.rs"]
mod mixed_genesis;
#[cfg(test)]
#[path = "../../rustaxa-storage/src/test_paths.rs"]
mod test_paths;
#[cfg(test)]
fn fixture() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../tests/fixtures/mixed_workload_local_observer.json"
    ))
    .unwrap()
}

#[cfg(test)]
mod fee_tests;
#[cfg(test)]
mod tests;
use crate::result_codec::result_digest;

mod private {
    pub trait Sealed {}
    impl Sealed for rustaxa_storage::ConcreteExecutionProbe {}
    impl Sealed for rustaxa_storage::BorrowedConcreteExecutionProbe<'_> {}
}

/// The two storage capabilities approved for memory-only ordered execution.
/// Implementations cannot supply another backend or expose publication state.
///
/// ```compile_fail,E0277
/// use rustaxa_execution::fixtures::PbftConcreteExecutionProbe;
/// use rustaxa_storage::{ConcreteExecutionProbeView, ConcreteObserverPhaseDelta};
/// use rustaxa_types::concrete_state::{ConcreteReadError, ConcreteStateIdentity};
/// struct Foreign;
/// impl PbftConcreteExecutionProbe for Foreign {
///     fn committed_identity(&self) -> ConcreteStateIdentity { unimplemented!() }
///     fn historical_identity(&self) -> ConcreteStateIdentity { unimplemented!() }
///     fn prepare_observer_phase(&mut self, _: ConcreteObserverPhaseDelta) -> Result<(), ConcreteReadError> { unimplemented!() }
///     fn current_view(&self) -> Result<ConcreteExecutionProbeView<'_>, ConcreteReadError> { unimplemented!() }
/// }
/// ```
pub trait PbftConcreteExecutionProbe: private::Sealed {
    fn committed_identity(&self) -> ConcreteStateIdentity;
    fn historical_identity(&self) -> ConcreteStateIdentity;
    fn prepare_observer_phase(
        &mut self,
        delta: ConcreteObserverPhaseDelta,
    ) -> Result<(), ConcreteReadError>;
    fn current_view(&self) -> Result<ConcreteExecutionProbeView<'_>, ConcreteReadError>;
}

macro_rules! impl_concrete_probe {
    ($probe:ty) => {
        impl PbftConcreteExecutionProbe for $probe {
            fn committed_identity(&self) -> ConcreteStateIdentity {
                <$probe>::committed_identity(self)
            }
            fn historical_identity(&self) -> ConcreteStateIdentity {
                <$probe>::historical_identity(self)
            }
            fn prepare_observer_phase(
                &mut self,
                delta: ConcreteObserverPhaseDelta,
            ) -> Result<(), ConcreteReadError> {
                <$probe>::prepare_observer_phase(self, delta)
            }
            fn current_view(&self) -> Result<ConcreteExecutionProbeView<'_>, ConcreteReadError> {
                <$probe>::current_view(self)
            }
        }
    };
}
impl_concrete_probe!(ConcreteExecutionProbe);
impl_concrete_probe!(BorrowedConcreteExecutionProbe<'_>);

struct ProbeState<'a, C>(&'a mut C);
impl<C: PbftConcreteExecutionProbe> crate::period_kernel::PeriodState for ProbeState<'_, C> {
    type View<'a>
        = ConcreteExecutionProbeView<'a>
    where
        Self: 'a;
    fn view(&self) -> Result<Self::View<'_>> {
        Ok(self.0.current_view()?)
    }
    fn apply_phase(&mut self, delta: ConcreteObserverPhaseDelta) -> Result<()> {
        self.0.prepare_observer_phase(delta)?;
        Ok(())
    }
}

/// Immutable network policy. The qualified owner must authenticate these facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PbftSystemExecutionPolicy {
    bridge: [u8; 20],
    ficus: u64,
    interval: u64,
    delay: u64,
}
impl PbftSystemExecutionPolicy {
    pub fn new(bridge: [u8; 20], ficus: u64, interval: u64, delay: u64) -> Result<Self> {
        ensure!(interval != 0, "PBFT_PROBE_PILLAR_INTERVAL_ZERO");
        Ok(Self {
            bridge,
            ficus,
            interval,
            delay,
        })
    }
    pub fn digest(&self) -> [u8; 32] {
        let mut out = RlpStream::new_list(7);
        out.append(&b"rustaxa-pbft-system-policy".as_slice())
            .append(&1_u8)
            .append(&self.bridge.as_slice())
            .append(&self.ficus)
            .append(&self.interval)
            .append(&self.delay)
            .append(&10_000_000_u64);
        rustaxa_types::keccak256(&out.out()).0
    }
    fn pillar(&self, period: u64) -> Result<bool> {
        let selected = period
            .checked_add(self.delay)
            .ok_or_else(|| anyhow::anyhow!("PBFT_PROBE_PILLAR_PERIOD_OVERFLOW"))?;
        let first = if self.ficus == 0 {
            self.interval
        } else {
            self.ficus
        };
        Ok(selected >= self.ficus && selected >= first && selected % self.interval == 0)
    }
}

/// Validates the source, provenance, configuration, lifecycle and generation.
/// Implementations must acquire current owner facts, not echo request claims.
pub trait PbftProbeOwnerBinding {
    fn validate(&self, context: &PbftExecutionContext) -> Result<Option<PbftExecutionUnavailable>>;
}

pub use crate::period_kernel::PbftExecutionObserver;

/// Runs the complete transaction stream with no publication capability.
/// An owned probe requires a closed writable owner. A borrowed probe and delayed
/// snapshot must come from the same clean lifecycle, which stays borrowed.
/// The caller authenticates schedule enrollment and all owner bindings through
/// `binding`; this function checks local identities before and after execution.
/// A pillar period with deployed bridge code returns `UnsupportedRules`
/// because the probe lacks the historical state for the bridge call. Other
/// periods execute only the signed transactions in the request.
pub fn probe_period(
    chain: &FinalChain,
    concrete: impl PbftConcreteExecutionProbe,
    delayed: Arc<ConcreteCheckpointReaders>,
    request: &PbftExecutionRequest,
    policy: &PbftSystemExecutionPolicy,
    binding: &impl PbftProbeOwnerBinding,
) -> Result<PbftExecutionValidation> {
    probe_period_with_observer(chain, concrete, delayed, request, policy, binding, &mut ())
}

/// Runs the same probe with passive transaction diagnostics. The trusted caller
/// must keep the observer free of owner mutations. Both entries use identical
/// execution and owner checks, including the check after a failed attempt.
pub fn probe_period_with_observer(
    chain: &FinalChain,
    concrete: impl PbftConcreteExecutionProbe,
    delayed: Arc<ConcreteCheckpointReaders>,
    request: &PbftExecutionRequest,
    policy: &PbftSystemExecutionPolicy,
    binding: &impl PbftProbeOwnerBinding,
    observer: &mut impl PbftExecutionObserver,
) -> Result<PbftExecutionValidation> {
    if let Some(reason) = binding.validate(request.context())? {
        return Ok(PbftExecutionValidation::Unavailable {
            request_digest: request.digest(),
            reason,
        });
    }
    let result = probe_period_inner(chain, concrete, delayed, request, policy, binding, observer);
    if let Some(reason) = binding.validate(request.context())? {
        return Ok(PbftExecutionValidation::Unavailable {
            request_digest: request.digest(),
            reason,
        });
    }
    result
}

fn probe_period_inner(
    chain: &FinalChain,
    mut concrete: impl PbftConcreteExecutionProbe,
    delayed: Arc<ConcreteCheckpointReaders>,
    request: &PbftExecutionRequest,
    policy: &PbftSystemExecutionPolicy,
    binding: &impl PbftProbeOwnerBinding,
    observer: &mut impl PbftExecutionObserver,
) -> Result<PbftExecutionValidation> {
    let unavailable = |reason| PbftExecutionValidation::Unavailable {
        request_digest: request.digest(),
        reason,
    };
    if let Some(reason) = binding.validate(request.context())? {
        return Ok(unavailable(reason));
    }
    let facts = request.context().facts();
    if policy.digest() != facts.system_policy_digest
        || chain.pbft_execution_instruction_phase(facts.period) != facts.instruction_phase
        || chain.pbft_execution_cornus(facts.period) != facts.cornus
        || chain.pbft_execution_block_gas_limit() != FinalChainGas::new(facts.gas_limit)
        || chain.correction_stage_at(facts.period) != request.context().correction_stage()
    {
        return Ok(unavailable(PbftExecutionUnavailable::UnsupportedRules));
    }
    if concrete.committed_identity() != facts.prior
        || concrete.historical_identity() != facts.prior
        || delayed.committed_identity() != facts.prior
        || chain.last_block_number_typed()? != facts.prior.period
    {
        return Ok(unavailable(PbftExecutionUnavailable::StateChanged));
    }
    if chain.pending_delayed_identity(facts.period, facts.prior.period)? != facts.delayed
        || !delayed.retained_identities().contains(&facts.delayed)
    {
        return Ok(unavailable(
            PbftExecutionUnavailable::DelayedStateUnavailable,
        ));
    }
    let profile = historical_profile(facts.instruction_phase)
        .with_correction_stage(request.context().correction_stage());
    let pillar = policy.pillar(facts.period.as_u64())?;
    let bridge = concrete.current_view()?.account(policy.bridge)?;
    if pillar && matches!(bridge, ConcreteRead::Present(row) if row.account.code_size != 0) {
        // This probe lacks the historical native state for shouldFinalizeEpoch().
        return Ok(unavailable(PbftExecutionUnavailable::UnsupportedRules));
    }
    crate::period_kernel::prepare_native_code(&mut ProbeState(&mut concrete), |empty| {
        chain.native_code_updates(facts.period, empty)
    })?;
    let native = chain.begin_native_execution_probe(
        request.digest(),
        facts.state_api_epoch,
        facts.concrete_generation,
        facts.period,
        facts.prior.period,
        request.context().correction_stage(),
        Arc::clone(&delayed),
    )?;
    let mut native = ProbeNativeExecutionPort::new(native);
    let block = ExecutionBlockContext {
        period: facts.period,
        author: facts.author,
        timestamp: facts.timestamp,
        gas_limit: facts.gas_limit.into(),
        chain_id: facts.schedule.chain_id(),
        difficulty: BigUint::default(),
    };
    let classifier = |period, address| chain.native_contract_kind(period, address).is_some();
    let completed = crate::period_kernel::execute_transaction_stream(
        &mut ProbeState(&mut concrete),
        &mut native,
        &block,
        profile,
        facts.cornus,
        chain.pre_magnolia_fee_reward_period(facts.period),
        request
            .snapshot()
            .transactions()
            .iter()
            .map(|t| (t.rlp.as_slice(), LegacyInputKind::Signed)),
        &Hashes(|number| chain.block_hash(number)),
        &Natives(classifier, profile, true),
        &Natives(classifier, profile, false),
        observer,
    )?;
    let completed = match completed {
        crate::period_kernel::PeriodKernelOutcome::Completed(completed) => completed,
        crate::period_kernel::PeriodKernelOutcome::MalformedProof {
            transaction_position,
            native_sequence,
            message,
        } => {
            if let Some(reason) = binding.validate(request.context())? {
                return Ok(unavailable(reason));
            }
            return Ok(PbftExecutionValidation::Invalid {
                request_digest: request.digest(),
                transaction_position,
                native_sequence,
                cause: PbftExecutionHardError::MalformedNestedSlashingProof(message),
            });
        }
    };
    native.validate_context()?;
    if let Some(reason) = binding.validate(request.context())? {
        return Ok(unavailable(reason));
    }
    ensure!(
        chain.last_block_number_typed()? == facts.prior.period
            && delayed.committed_identity() == facts.prior,
        "PBFT_PROBE_CONTEXT_CHANGED"
    );
    Ok(PbftExecutionValidation::Valid {
        request_digest: request.digest(),
        executed_transactions: completed.len() as u64,
        system_transactions: Vec::new(),
        results_digest: result_digest(
            request.digest(),
            completed
                .iter()
                .map(|tx| (&tx.transaction, &tx.result, tx.state)),
        ),
    })
}

/// Applies the post-checkpoint fee phase, including a zero-amount touch.
/// The transaction phase must already be settled in this detached probe.
pub fn apply_probe_transaction_fee(
    concrete: &mut impl PbftConcreteExecutionProbe,
    author: [u8; 20],
    price: &BigUint,
    gas: u64,
    stage: rustaxa_evm::profile::CorrectionStage,
) -> Result<()> {
    crate::period_kernel::apply_transaction_fee(
        &mut ProbeState(concrete),
        author,
        price,
        gas,
        stage,
    )
}
