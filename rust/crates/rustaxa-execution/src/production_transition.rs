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
    driver::NativeAddressClassifier,
    input::LegacyInputKind,
    profile::{TaraxaPhase, TaraxaProfile},
};
use rustaxa_storage::{
    ConcreteAccountMutation, ConcreteExecutionProbeView, ConcreteObserverAccountChange,
    ConcreteObserverPhaseDelta, ConcreteTransitionBuilder,
};
use rustaxa_types::concrete_lifecycle::ConcreteStorageSlot;
use rustaxa_types::concrete_state::ConcreteStorageKey;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
use rustaxa_types::{
    FinalChainBlockNumber,
    concrete_state::{ConcreteRead, ConcreteStateIdentity},
};
use std::collections::BTreeSet;

mod prepared;

pub(crate) use prepared::execute;
pub use prepared::{PreparedProductionTransition, PreparedVerifiedProductionTransition};
use prepared::{project_native_invocation, publication_result};

struct ProductionState<'a> {
    builder: ConcreteTransitionBuilder<'a>,
    touched: BTreeSet<[u8; 20]>,
    catalog: BTreeSet<ConcreteStorageSlot>,
    effects: Vec<FinalChainConcreteTransactionEffect>,
}
impl PeriodState for ProductionState<'_> {
    type View<'a>
        = ConcreteExecutionProbeView<'a>
    where
        Self: 'a;
    fn view(&self) -> Result<Self::View<'_>> {
        Ok(self.builder.current_view()?)
    }
    fn apply_phase(&mut self, delta: ConcreteObserverPhaseDelta) -> Result<()> {
        let addresses: Vec<_> = delta
            .accounts
            .iter()
            .map(|mutation| match mutation {
                ConcreteAccountMutation::Upsert { address, .. }
                | ConcreteAccountMutation::Delete { address } => *address,
            })
            .chain(delta.storage.iter().map(|mutation| mutation.address))
            .collect();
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
        self.builder.apply_phase(delta)?;
        self.touched.extend(addresses);
        Ok(())
    }
    fn identity(&self) -> Result<ConcreteStateIdentity> {
        Ok(self.view()?.identity())
    }
    fn records_lifecycle(&self) -> bool {
        true
    }
    fn transaction_completed(&mut self, output: &PeriodTransactionOutput) -> Result<()> {
        let result = publication_result(output, 0);
        self.effects.push(FinalChainConcreteTransactionEffect {
            index: self.effects.len() as u64,
            transaction_rlp: projection_transaction(&output.transaction)?,
            execution_result_rlp: encode_concrete_execution_result(&result),
            intermediate_state: FinalChainConcreteState {
                period: output.state.period.as_u64(),
                root: output.state.state_root,
            },
            accounts: self.projection_accounts()?,
            storage: self.projection_storage(output.raw_slots.iter())?,
            invocations: output
                .native
                .iter()
                .map(project_native_invocation)
                .collect(),
        });
        Ok(())
    }
}
impl ProductionState<'_> {
    fn projection_accounts(&self) -> Result<Vec<FinalChainConcreteAccountProjection>> {
        self.final_accounts()?
            .into_iter()
            .map(|a| {
                Ok(FinalChainConcreteAccountProjection {
                    address: a.address,
                    raw_account_rlp: match a.account {
                        ConcreteRead::Present(row) => row.physical_rlp,
                        _ => Vec::new(),
                    },
                })
            })
            .collect()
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
                    value: match view.storage(s.address, ConcreteStorageKey(s.key))? {
                        ConcreteRead::Present(v) => v,
                        _ => Vec::new(),
                    },
                })
            })
            .collect()
    }
    fn final_accounts(&self) -> Result<Vec<ConcreteObserverAccountChange>> {
        let view = self.view()?;
        self.touched
            .iter()
            .map(|address| {
                Ok(ConcreteObserverAccountChange {
                    address: *address,
                    account: view.account(*address)?,
                })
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
    use rustaxa_types::TARAXA_SYSTEM_ACCOUNT;
    use tiny_keccak::{Hasher, Keccak};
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
    let mut hash = Keccak::v256();
    hash.update(b"shouldFinalizeEpoch()");
    let mut selector = [0; 32];
    hash.finalize(&mut selector);
    let transaction = ExecutionTransaction {
        position: 0_u32.into(),
        hash: [0; 32],
        sender: [0; 20],
        receiver: Some(bridge),
        nonce: Default::default(),
        gas_price: ExecutionGasPrice::new(1_u8.into()),
        gas_limit: 10_000_000.into(),
        value: ExecutionValue::new(Default::default()),
        input: selector[..4].to_vec(),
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
    .map_err(|error| anyhow::anyhow!("PRODUCTION_BRIDGE_SYSTEM_READ: {error}"))?;
    let data = match execution {
        TransactionExecutionResult::Executed(result) => result.output,
        TransactionExecutionResult::ConsensusFailure(result) => result.output,
    };
    ensure!(data.len() <= 32, "PRODUCTION_BRIDGE_SYSTEM_BOOL_WIDTH");
    if data.iter().all(|byte| *byte == 0) {
        return Ok(Vec::new());
    }
    let nonce = match readers.account_at(prior, TARAXA_SYSTEM_ACCOUNT)? {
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
    profile: TaraxaProfile,
}

fn run_transaction_phase<'store>(
    context: &mut ApplicationTransitionContext<'_>,
    concrete: ConcreteTransitionBuilder<'store>,
    session: FinalChainPreparedNativeSession,
) -> Result<TransactionPhase<'store>> {
    let system_transactions = bridge_system_transactions(context)?;
    let observation = context.concrete_observation();
    let catalog = rustaxa_types::codec::rlp::concrete_lifecycle::decode_concrete_storage_catalog(
        &observation.catalog_rlp,
    )?;
    let mut concrete = ProductionState {
        builder: concrete,
        touched: BTreeSet::new(),
        catalog: catalog.into_iter().collect(),
        effects: Vec::new(),
    };
    let request = context.request();
    let facts = request.context().facts();
    let profile = historical_profile(facts.instruction_phase)
        .with_correction_stage(request.context().correction_stage());
    ensure!(
        session.correction_stage() == profile.correction_stage(),
        "PRODUCTION_NATIVE_RULE_MISMATCH"
    );
    let mut dpos = [0; 20];
    dpos[19] = 0xfe;
    let empty = !matches!(concrete.view()?.account(dpos)?, ConcreteRead::Present(ref row) if row.account.code_size != 0);
    prepare_native_code(
        &mut concrete,
        context
            .code_updates(empty)
            .into_iter()
            .map(|u| NativeCodeUpdate {
                address: u.address,
                code: u.code.to_vec(),
            }),
    )?;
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
        request
            .snapshot()
            .transactions()
            .iter()
            .map(|t| (t.rlp.as_slice(), LegacyInputKind::Signed))
            .chain(
                system_transactions
                    .iter()
                    .map(|t| (t.as_slice(), LegacyInputKind::System)),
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

/// Checks only transaction execution. The detached builder and native ports are
/// dropped before the report leaves its owner scope. This report cannot publish.
pub(crate) fn check_candidate_transactions(
    mut context: ApplicationTransitionContext<'_>,
    concrete: ConcreteTransitionBuilder<'_>,
    session: FinalChainPreparedNativeSession,
) -> Result<rustaxa_consensus::pbft_execution_validation::PbftExecutionValidation> {
    use rustaxa_consensus::pbft_execution_validation::{
        PbftExecutionHardError, PbftExecutionValidation,
    };
    let request_digest = context.request().digest();
    let phase = match run_transaction_phase(&mut context, concrete, session) {
        Ok(phase) => phase,
        Err(error) => {
            let bad = match error.downcast::<ProductionTransitionHardError>() {
                Ok(bad) => bad,
                Err(error) => return Err(error),
            };
            return Ok(PbftExecutionValidation::Invalid {
                request_digest,
                transaction_position: bad.position,
                native_sequence: bad.native_sequence,
                cause: PbftExecutionHardError::MalformedNestedSlashingProof(bad.message),
            });
        }
    };
    let mut results = rlp::RlpStream::new_list(4);
    results
        .append(&b"rustaxa-pbft-probe-results".as_slice())
        .append(&1_u8)
        .append(&request_digest.as_slice())
        .begin_list(phase.transactions.len());
    for transaction in &phase.transactions {
        crate::period_probe::append_result(
            &mut results,
            &transaction.transaction,
            &transaction.result,
            transaction.state,
        );
    }
    let executed_transactions = u64::try_from(phase.transactions.len())?;
    use tiny_keccak::{Hasher, Keccak};
    let mut hash = Keccak::v256();
    let mut results_digest = [0; 32];
    hash.update(&results.out());
    hash.finalize(&mut results_digest);
    Ok(PbftExecutionValidation::Valid {
        request_digest,
        executed_transactions,
        system_transactions: phase.system_transactions,
        results_digest,
    })
}

pub(crate) fn historical_profile(
    phase: rustaxa_consensus::pbft_execution_validation::PbftInstructionPhase,
) -> TaraxaProfile {
    use rustaxa_consensus::pbft_execution_validation::PbftInstructionPhase;
    TaraxaProfile::for_phase(match phase {
        PbftInstructionPhase::Californicum => TaraxaPhase::Californicum,
        PbftInstructionPhase::Ficus => TaraxaPhase::Ficus,
        PbftInstructionPhase::Cacti => TaraxaPhase::Cacti,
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
pub(crate) struct Natives<F>(pub(crate) F, pub(crate) TaraxaProfile, pub(crate) bool);
impl<F: Fn(FinalChainBlockNumber, [u8; 20]) -> bool> NativeAddressClassifier for Natives<F> {
    fn is_native_address(&self, p: FinalChainBlockNumber, a: [u8; 20]) -> bool {
        use rustaxa_evm::bls::{BlsPrecompile, BlsRegistry};
        (self.0)(p, a)
            || self.2
                && ((a[..19] == [0; 19]
                    && (matches!(a[19], 1..=8) || self.1.ficus() && a[19] == 9))
                    || self.1.ficus()
                        && BlsPrecompile::at_address(
                            if self.1.cacti() {
                                BlsRegistry::Cacti
                            } else {
                                BlsRegistry::Ficus
                            },
                            a,
                        )
                        .is_some()
                    || self.1.cacti()
                        && matches!(
                            a,
                            rustaxa_evm::p256::P256_VERIFY_ADDRESS
                                | rustaxa_evm::falcon::FALCON_VERIFY_ADDRESS
                        ))
    }
}

fn projection_transaction(transaction: &ExecutionTransaction) -> Result<Vec<u8>> {
    let price = transaction.gas_price.value().to_bytes_be();
    let value = transaction.value.value().to_bytes_be();
    ensure!(
        price.len() <= 32 && value.len() <= 32,
        "PRODUCTION_PUBLICATION_TRANSACTION_WIDTH_UNAVAILABLE"
    );
    let mut out = rlp::RlpStream::new_list(7);
    out.append(&transaction.sender.as_slice())
        .append(&ethereum_types::U256::from_big_endian(&price));
    match transaction.receiver {
        Some(receiver) => {
            out.append(&receiver.as_slice());
        }
        None => {
            out.append_empty_data();
        }
    }
    out.append(&transaction.nonce.to_bytes())
        .append(&ethereum_types::U256::from_big_endian(&value))
        .append(&transaction.gas_limit.as_u64())
        .append(&transaction.input);
    Ok(out.out().to_vec())
}
