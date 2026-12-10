//! Real owner computation. Prepared results expose no publication capability.

use crate::{native::PreparedNativeExecutionPort, period_kernel::*};
use anyhow::{Result, ensure};
use rustaxa_consensus::ApplicationTransitionContext;
use rustaxa_consensus::concrete_state_projection::*;
use rustaxa_consensus::final_chain_execution::{
    FinalChainSystemTransactionPlanFact, plan_external_evm_system_transactions,
};
use rustaxa_consensus::native_session::FinalChainPreparedNativeSession;
use rustaxa_evm::{
    contracts::*,
    driver::{NativeAddressClassifier, is_active_stateless_precompile},
    input::LegacyInputKind,
    profile::{ExecutionProfile, InstructionPhase},
};
use rustaxa_storage::{
    ConcreteAccountMutation, ConcreteObserverAccountChange, ConcreteObserverPhaseDelta,
    ConcreteTransitionBuilder,
};
use rustaxa_types::concrete_lifecycle::ConcreteStorageSlot;
use rustaxa_types::concrete_state::ConcreteStorageKey;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
use rustaxa_types::{
    FinalChainBlockNumber,
    concrete_state::{ConcreteRead, ConcreteStateIdentity},
};
use std::collections::BTreeSet;

mod block_overlay;
mod block_view;
mod prepared;
mod projection_signals;
#[cfg(all(test, feature = "production_integration_test"))]
pub(crate) mod projection_test;
#[cfg(all(test, feature = "production_integration_test"))]
mod reference_execution;
#[cfg(test)]
mod tests;
mod transaction_outcomes;

use block_overlay::BlockOverlay;
use block_view::ProductionView;
pub(crate) use prepared::execute;
pub use prepared::{PreparedProductionTransition, PreparedVerifiedProductionTransition};
use prepared::{project_native_invocation, transaction_result_fields};
use projection_signals::ProjectionWork;
#[cfg(all(test, feature = "production_integration_test"))]
pub(crate) use reference_execution::with_test_execution;
pub(crate) use transaction_outcomes::record_recovered_outcomes;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TransactionEffects {
    Collect,
    Omit,
}

struct ProductionState<'a> {
    builder: ConcreteTransitionBuilder<'a>,
    touched: BTreeSet<[u8; 20]>,
    dirty: BTreeSet<[u8; 20]>,
    overlay: Option<BlockOverlay>,
    version: FinalChainConcreteProjectionVersion,
    logical_identity: ConcreteStateIdentity,
    concrete_checkpoints: usize,
    reverts: usize,
    catalog: BTreeSet<ConcreteStorageSlot>,
    effects: Vec<FinalChainConcreteTransactionEffect>,
    transaction_effects: TransactionEffects,
    projection_work: Option<ProjectionWork>,
}
impl PeriodState for ProductionState<'_> {
    type View<'a>
        = ProductionView<'a>
    where
        Self: 'a;
    fn view(&self) -> Result<Self::View<'_>> {
        let prior = self.builder.current_view()?;
        Ok(match &self.overlay {
            Some(overlay) => ProductionView::Overlay(overlay.view(prior, self.logical_identity)),
            None => ProductionView::Concrete(prior),
        })
    }
    fn apply_phase(&mut self, delta: ConcreteObserverPhaseDelta) -> Result<()> {
        let addresses = delta
            .accounts
            .iter()
            .map(|mutation| match mutation {
                ConcreteAccountMutation::Upsert { address, .. }
                | ConcreteAccountMutation::Delete { address } => *address,
            })
            .chain(delta.storage.iter().map(|slot| slot.address));
        if self.uses_logical_effects() {
            self.dirty.extend(addresses.clone());
        }
        self.touched.extend(addresses);
        self.catalog.extend(
            delta
                .storage
                .iter()
                .filter(|s| s.address[..19] == [0; 19] && matches!(s.address[19], 0xfe | 0xee))
                .map(|s| ConcreteStorageSlot {
                    address: s.address,
                    key: s.key.0,
                }),
        );
        if let Some(overlay) = &mut self.overlay {
            overlay.apply(delta, self.builder.current_view()?)?;
        } else {
            self.builder.apply_phase(delta)?;
            self.concrete_checkpoints += 1;
        }
        Ok(())
    }
    fn records_lifecycle(&self) -> bool {
        true
    }
    fn transaction_completed(&mut self, output: &PeriodTransactionOutput) -> Result<()> {
        if self.transaction_effects == TransactionEffects::Omit {
            return Ok(());
        }
        let timer = self.projection_work.as_ref().map(ProjectionWork::start);
        let result = transaction_result_fields(&output.transaction, &output.result);
        let intermediate = if self.uses_logical_effects() {
            self.logical_identity
        } else {
            output.state
        };
        let transaction_rlp = projection_transaction(&output.transaction)?;
        let execution_result_rlp = encode_concrete_execution_result(&result);
        #[cfg(all(test, feature = "production_integration_test"))]
        projection_test::edit_intermediate_version(
            output.transaction.hash,
            self.overlay.is_some(),
            &mut self.builder,
        );
        let project = |change: ConcreteObserverAccountChange| FinalChainConcreteAccountProjection {
            address: change.address,
            raw_account_rlp: match change.account {
                ConcreteRead::Present(row) => row.physical_rlp,
                ConcreteRead::Absent | ConcreteRead::Tombstone => Vec::new(),
            },
        };
        let accounts = if self.uses_logical_effects() {
            let dirty = std::mem::take(&mut self.dirty);
            let view = self.view()?;
            dirty
                .into_iter()
                .map(|address| {
                    let mut row = project(ConcreteObserverAccountChange {
                        address,
                        account: view.account(address)?,
                    });
                    row.raw_account_rlp = encode_logical_transaction_account(&row.raw_account_rlp)?;
                    Ok(row)
                })
                .collect::<Result<Vec<_>>>()?
        } else {
            self.read_accounts(project)?
        };
        let effect = FinalChainConcreteTransactionEffect {
            index: self.effects.len() as u64,
            transaction_rlp,
            execution_result_rlp,
            intermediate_state: FinalChainConcreteState {
                period: intermediate.period.as_u64(),
                root: intermediate.state_root,
            },
            accounts,
            storage: self.projection_storage(output.raw_slots.iter())?,
            invocations: output
                .native
                .iter()
                .map(project_native_invocation)
                .collect(),
        };
        if let Some((work, timer)) = self.projection_work.as_mut().zip(timer) {
            work.finish(timer, effect.accounts.len(), effect.storage.len());
        }
        if self.uses_logical_effects()
            && matches!(&output.result, TransactionExecutionResult::Executed(executed)
                if matches!(executed.status, CodeExecutionStatus::Failure(CodeExecutionError::Revert)))
        {
            self.reverts += 1;
        }
        #[cfg(all(test, feature = "production_integration_test"))]
        projection_test::save_intermediate_effect(&effect);
        self.effects.push(effect);
        Ok(())
    }
}
impl ProductionState<'_> {
    fn uses_logical_effects(&self) -> bool {
        self.version == FinalChainConcreteProjectionVersion::LogicalEffects
    }

    fn projection_storage<'a>(
        &self,
        slots: impl Iterator<Item = &'a ConcreteStorageSlot>,
    ) -> Result<Vec<FinalChainConcreteStorageProjection>> {
        let view = self.view()?;
        slots
            .map(|s| {
                Ok(FinalChainConcreteStorageProjection {
                    contract: s.address,
                    key: s.key,
                    value: match view.native_storage(s.address, ConcreteStorageKey(s.key))? {
                        ConcreteRead::Present(v) => v,
                        _ => Vec::new(),
                    },
                })
            })
            .collect()
    }
    fn read_accounts<T>(
        &mut self,
        project: impl Fn(ConcreteObserverAccountChange) -> T,
    ) -> Result<Vec<T>> {
        let view = self.builder.current_view()?;
        let use_cache = self.transaction_effects == TransactionEffects::Collect;
        #[cfg(all(test, feature = "production_integration_test"))]
        let use_cache = use_cache && !projection_test::scalar();
        if use_cache {
            let (rows, reused) = view
                .project_accounts(self.touched.iter().copied(), |address, account| {
                    project(ConcreteObserverAccountChange { address, account })
                })?;
            #[cfg(all(test, feature = "production_integration_test"))]
            projection_test::record_reuse(reused);
            if let Some(work) = &mut self.projection_work {
                work.reuse(reused);
            }
            return Ok(rows);
        }
        self.touched
            .iter()
            .map(|address| {
                Ok(project(ConcreteObserverAccountChange {
                    address: *address,
                    account: view.account(*address)?,
                }))
            })
            .collect()
    }
}

#[derive(Debug)]
pub struct ProductionTransitionHardError {
    pub position: u64,
    pub native_sequence: Option<u64>,
    pub message: String,
}
impl std::fmt::Display for ProductionTransitionHardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "PRODUCTION_TRANSITION_MALFORMED_PROOF at {}: {}",
            self.position, self.message
        )
    }
}
impl std::error::Error for ProductionTransitionHardError {}

fn bridge_system_transactions(
    context: &mut ApplicationTransitionContext<'_>,
) -> Result<Vec<Vec<u8>>> {
    use rustaxa_evm::{envelope::EnvelopeRules, simulation::SimulationBinding};
    use rustaxa_types::SYSTEM_ACCOUNT;
    const SHOULD_FINALIZE_EPOCH: [u8; 4] = [0x56, 0x70, 0x41, 0xcd];
    let Some(simulation) = context.take_bridge_simulation() else {
        return Ok(Vec::new());
    };
    let (bridge, readers, phase, cornus) = context.bridge_simulation_inputs();
    let request = context.request();
    let facts = request.context().facts();
    let prior = facts.prior;
    let header = context.bridge_simulation_header()?;
    let header = rlp::Rlp::new(&header);
    ensure!(
        header.val_at::<u64>(7)? == prior.period.as_u64()
            && header.val_at::<ethereum_types::H256>(3)?.0 == prior.state_root,
        "PRODUCTION_BRIDGE_CHECKPOINT_HEADER_MISMATCH"
    );
    let transaction = ExecutionTransaction {
        position: 0_u32.into(),
        hash: [0; 32],
        sender: [0; 20],
        receiver: Some(bridge),
        nonce: Default::default(),
        gas_price: ExecutionGasPrice::new(1_u8.into()),
        gas_limit: 10_000_000.into(),
        value: ExecutionValue::new(Default::default()),
        input: SHOULD_FINALIZE_EPOCH.to_vec(),
        canonical_rlp: None,
        kind: ExecutionTransactionKind::Call,
    };
    let execution = crate::production_dag_gas::simulate_at_checkpoint(
        readers,
        SimulationBinding {
            state: prior,
            block: ExecutionBlockContext {
                period: prior.period,
                timestamp: header.val_at(10)?,
                author: header.val_at::<ethereum_types::H160>(2)?.0,
                gas_limit: header.val_at::<u64>(8)?.into(),
                chain_id: facts.schedule.chain_id(),
                difficulty: Default::default(),
            },
            profile: historical_profile(phase)
                .with_correction_stage(facts.schedule.correction_stage(prior.period)),
            envelope_rules: EnvelopeRules { cornus },
        },
        simulation,
        |number| context.block_hash(number),
        |period, address| context.is_native(period, address),
        &transaction,
    )
    .map_err(crate::production_dag_gas::FinalizedSimulationError::during_bridge_system_read)?;
    let data = match execution {
        TransactionExecutionResult::Executed(result) => result.output,
        TransactionExecutionResult::ConsensusFailure(result) => result.output,
    };
    ensure!(data.len() <= 32, "PRODUCTION_BRIDGE_SYSTEM_BOOL_WIDTH");
    if data.iter().all(|byte| *byte == 0) {
        return Ok(Vec::new());
    }
    let nonce = match readers.account_at(prior, SYSTEM_ACCOUNT)? {
        ConcreteRead::Present(row) => row.account.nonce,
        ConcreteRead::Absent | ConcreteRead::Tombstone => Default::default(),
    };
    Ok(
        plan_external_evm_system_transactions(FinalChainSystemTransactionPlanFact {
            request_id: request.digest(),
            period: facts.period,
            is_pillar_block_period: true,
            bridge_contract_address: bridge,
            bridge_contract_found: true,
            bridge_contract_has_code: true,
            should_finalize_epoch: true,
            system_account_nonce: nonce,
            block_gas_limit: facts.gas_limit.into(),
        })?
        .transactions,
    )
}

struct TransactionPhase<'store> {
    concrete: ProductionState<'store>,
    native: PreparedNativeExecutionPort,
    transactions: Vec<PeriodTransactionOutput>,
    system_transactions: Vec<Vec<u8>>,
    post_transactions: ConcreteStateIdentity,
    profile: ExecutionProfile,
}

fn run_transaction_phase<'store>(
    context: &mut ApplicationTransitionContext<'_>,
    concrete: ConcreteTransitionBuilder<'store>,
    session: FinalChainPreparedNativeSession,
    transaction_effects: TransactionEffects,
) -> Result<TransactionPhase<'store>> {
    let version = match transaction_effects {
        TransactionEffects::Collect => {
            #[cfg(all(test, feature = "production_integration_test"))]
            let reference = reference_execution::current();
            #[cfg(not(all(test, feature = "production_integration_test")))]
            let reference = FinalChainConcreteProjectionVersion::LogicalEffects;
            reference
        }
        TransactionEffects::Omit => FinalChainConcreteProjectionVersion::TrieRoots,
    };
    let system_transactions = bridge_system_transactions(context)?;
    let observation = context.concrete_observation();
    let catalog = rustaxa_types::codec::rlp::concrete_lifecycle::decode_concrete_storage_catalog(
        &observation.catalog_rlp,
    )?;
    let request = context.request();
    let facts = request.context().facts();
    let mut concrete = ProductionState {
        builder: concrete,
        dirty: BTreeSet::new(),
        version,
        overlay: (version == FinalChainConcreteProjectionVersion::LogicalEffects)
            .then(BlockOverlay::default),
        logical_identity: ConcreteStateIdentity {
            period: facts.period,
            state_root: observation.committed.state_root,
        },
        concrete_checkpoints: 0,
        reverts: 0,
        touched: BTreeSet::new(),
        catalog: catalog.into_iter().collect(),
        effects: Vec::new(),
        transaction_effects,
        projection_work: ProjectionWork::for_capture(),
    };
    let profile = historical_profile(facts.instruction_phase)
        .with_correction_stage(request.context().correction_stage());
    ensure!(
        session.correction_stage() == profile.correction_stage(),
        "PRODUCTION_NATIVE_RULE_MISMATCH"
    );
    prepare_native_code(&mut concrete, |empty| context.code_updates(empty))?;
    let block = ExecutionBlockContext {
        period: facts.period,
        author: facts.author,
        timestamp: facts.timestamp,
        gas_limit: facts.gas_limit.into(),
        chain_id: facts.schedule.chain_id(),
        difficulty: Default::default(),
    };
    let mut native = PreparedNativeExecutionPort::new(session);
    let transactions = match execute_transaction_stream(
        &mut concrete,
        &mut native,
        &block,
        profile,
        facts.cornus,
        context.credit_fees(),
        snapshot_signed_inputs(request.snapshot()).chain(
            system_transactions
                .iter()
                .map(|t| PeriodInput::Raw(t.as_slice(), LegacyInputKind::System)),
        ),
        &Hashes(|number| context.block_hash(number)),
        &Natives(
            |period, address| context.is_native(period, address),
            profile,
            true,
        ),
        &Natives(
            |period, address| context.is_native(period, address),
            profile,
            false,
        ),
        &mut (),
    )? {
        PeriodKernelOutcome::Completed(results) => results,
        PeriodKernelOutcome::MalformedProof {
            transaction_position,
            native_sequence,
            message,
        } => {
            return Err(ProductionTransitionHardError {
                position: transaction_position,
                native_sequence,
                message,
            }
            .into());
        }
    };
    if let Some(mut overlay) = concrete.overlay.take() {
        let stats = overlay.counters();
        ensure!(
            concrete.concrete_checkpoints == 0,
            "CERTIFIED_BLOCK_OVERLAY_UNEXPECTED_CHECKPOINT"
        );
        let delta = overlay.take_delta();
        let dirty_accounts = delta.phase.accounts.len();
        let slot_writes = delta.phase.storage.len();
        concrete.builder.apply_initial_overlay(delta)?;
        concrete.concrete_checkpoints += 1;
        tracing::info!(target: "rustaxa::consensus", event = "block_overlay_work",
            period = facts.period.as_u64(), dirty_accounts, slot_writes, counters = ?stats);
    }
    let post_transactions = concrete.identity()?;
    native.validate_context()?;
    Ok(TransactionPhase {
        concrete,
        native,
        transactions,
        system_transactions,
        post_transactions,
        profile,
    })
}

/// Verifies ordered transactions. Imported candidates must also complete reward
/// settlement and seal the next trie root before the owner can authorize a vote.
pub(crate) fn check_candidate_transactions(
    mut context: ApplicationTransitionContext<'_>,
    mut concrete: ConcreteTransitionBuilder<'_>,
    session: FinalChainPreparedNativeSession,
) -> Result<rustaxa_consensus::pbft_execution_validation::PbftExecutionValidation> {
    use crate::result_codec::result_digest;
    use rustaxa_consensus::pbft_execution_validation::{
        PbftExecutionHardError, PbftExecutionValidation,
    };
    concrete.enable_phase_proof_reuse();
    let started = std::time::Instant::now();
    let request_digest = context.request().digest();
    let phase =
        match run_transaction_phase(&mut context, concrete, session, TransactionEffects::Omit) {
            Ok(phase) => phase,
            Err(error) => {
                let bad = error.downcast::<ProductionTransitionHardError>()?;
                return Ok(PbftExecutionValidation::Invalid {
                    request_digest,
                    transaction_position: bad.position,
                    native_sequence: bad.native_sequence,
                    cause: PbftExecutionHardError::MalformedNestedSlashingProof(bad.message),
                });
            }
        };
    let executed_transactions = u64::try_from(phase.transactions.len())?;
    let results_digest = result_digest(
        request_digest,
        phase
            .transactions
            .iter()
            .map(|tx| (&tx.transaction, &tx.result, tx.state)),
    );
    let system_transactions = if context.concrete_observation().imported_anchor.is_some() {
        let prepared = prepared::finish_period(context, phase, started, None)?;
        prepared.into_system_transactions()
    } else {
        phase.system_transactions
    };
    Ok(PbftExecutionValidation::Valid {
        request_digest,
        executed_transactions,
        system_transactions,
        results_digest,
    })
}

pub(crate) fn historical_profile(
    phase: rustaxa_consensus::pbft_execution_validation::PbftInstructionPhase,
) -> ExecutionProfile {
    use rustaxa_consensus::pbft_execution_validation::PbftInstructionPhase;
    ExecutionProfile::for_phase(match phase {
        PbftInstructionPhase::Californicum => InstructionPhase::Californicum,
        PbftInstructionPhase::Ficus => InstructionPhase::Ficus,
        PbftInstructionPhase::Cacti => InstructionPhase::Cacti,
    })
}

pub(crate) struct Hashes<F>(pub(crate) F);
impl<F: Fn(FinalChainBlockNumber) -> Result<Option<Vec<u8>>>> BlockHashRead for Hashes<F> {
    fn block_hash(&self, n: FinalChainBlockNumber) -> Result<[u8; 32], BlockHashReadError> {
        (self.0)(n)
            .map_err(|e| BlockHashReadError::Io(e.to_string()))?
            .ok_or(BlockHashReadError::HistoryUnavailable(n))?
            .try_into()
            .map_err(|_| BlockHashReadError::Corrupt("block hash width".into()))
    }
}
pub(crate) struct Natives<F>(pub(crate) F, pub(crate) ExecutionProfile, pub(crate) bool);
impl<F: Fn(FinalChainBlockNumber, [u8; 20]) -> bool> NativeAddressClassifier for Natives<F> {
    fn is_native_address(&self, p: FinalChainBlockNumber, a: [u8; 20]) -> bool {
        (self.0)(p, a) || self.2 && is_active_stateless_precompile(a, self.1)
    }
}

fn projection_transaction(transaction: &ExecutionTransaction) -> Result<Vec<u8>> {
    let price = rustaxa_types::FinalChainGasPrice::try_from_be_slice(
        &transaction.gas_price.value().to_bytes_be(),
    );
    let value = rustaxa_types::FinalChainTransactionValue::try_from_be_slice(
        &transaction.value.value().to_bytes_be(),
    );
    let (Ok(price), Ok(value)) = (price, value) else {
        anyhow::bail!("PRODUCTION_PUBLICATION_TRANSACTION_WIDTH_UNAVAILABLE")
    };
    Ok(encode_concrete_evm_transaction_fields(
        transaction.sender,
        price,
        transaction.receiver,
        &transaction.nonce,
        value,
        transaction.gas_limit,
        &transaction.input,
    ))
}
