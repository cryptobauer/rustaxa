//! Prepares execution results and publishes them with verified certificate evidence.

use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use rustaxa_consensus::ApplicationTransitionContext;
use rustaxa_consensus::concrete_state_projection::*;
use rustaxa_consensus::final_chain_execution::{
    FinalChainEvmLog, FinalChainEvmLogTopic, FinalChainEvmTransactionResult,
    encode_external_evm_receipt,
};
use rustaxa_consensus::native_projection_context::{
    FinalChainLifecycleAuthority, FinalChainNativeProjectionContext,
};
use rustaxa_consensus::native_session::{
    FinalChainFinishedNativeTransition, FinalChainPreparedNativeSession,
};
use rustaxa_consensus::rewards_stats::RewardTransactionFact;
use rustaxa_evm::{contracts::*, journal::ExecutionJournal};
use rustaxa_storage::application_control::PublicationSignals;
use rustaxa_storage::{
    ConcreteObserverAccountChange, ConcreteTransitionBuilder, PreparedConcreteTransition,
};
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStateIdentity};
use rustaxa_types::validator_signals::consensus::PBFT_ORDERED_WORK;
use rustaxa_types::validator_signals::{Event, capture_enabled, metrics_enabled, record};

use crate::period_kernel::{PeriodState, settlement_delta};
use crate::result_codec::gas_used;

use super::transaction_outcomes::FinalizedOutcomes;
use super::{ProjectionWork, TransactionEffects, TransactionPhase, run_transaction_phase};

mod lifecycle_receipt;
#[cfg(all(test, feature = "production_integration_test"))]
pub(super) use lifecycle_receipt::lifecycle_receipt;
use lifecycle_receipt::lifecycle_receipt_with_state;

/// Unpublished output from a real application owner. Drop discards all effects.
pub struct PreparedProductionTransition {
    concrete: PreparedConcreteTransition,
    native: FinalChainFinishedNativeTransition,
    transactions: Vec<(ExecutionTransaction, TransactionExecutionResult)>,
    accounts: Vec<ConcreteObserverAccountChange>,
    request_digest: [u8; 32],
    verified_certificate: Option<rustaxa_consensus::VerifiedCertificateEvidence>,
    projection: FinalChainConcreteStateProjection,
    system_transactions: Vec<Vec<u8>>,
    native_replay: FinalChainNativeProjectionContext,
    lifecycle: FinalChainLifecycleAuthority,
    marker: Vec<u8>,
}
impl PreparedProductionTransition {
    pub(super) fn into_system_transactions(self) -> Vec<Vec<u8>> {
        self.system_transactions
    }

    pub(crate) fn into_verified(mut self) -> Result<PreparedVerifiedProductionTransition> {
        let evidence = self
            .verified_certificate
            .take()
            .ok_or_else(|| anyhow::anyhow!("PRODUCTION_VERIFIED_CERTIFICATE_EVIDENCE_MISSING"))?;
        ensure!(
            evidence.request_digest() == self.request_digest,
            "PRODUCTION_VERIFIED_CERTIFICATE_REQUEST_MISMATCH"
        );
        Ok(PreparedVerifiedProductionTransition {
            transition: self,
            evidence,
        })
    }

    pub fn next_identity(&self) -> ConcreteStateIdentity {
        self.concrete.next_identity()
    }
    pub fn changed_accounts(&self) -> &[ConcreteObserverAccountChange] {
        &self.accounts
    }
    pub fn results(
        &self,
    ) -> impl Iterator<Item = (&ExecutionTransaction, &TransactionExecutionResult)> {
        self.transactions
            .iter()
            .map(|(transaction, result)| (transaction, result))
    }
    pub fn request_digest(&self) -> [u8; 32] {
        self.request_digest
    }
    pub fn total_reward(&self) -> &rustaxa_types::DposTokenAmount {
        &self.native.rewards().total_reward
    }
}

/// Unpublished complete output with checked certificate evidence.
pub struct PreparedVerifiedProductionTransition {
    transition: PreparedProductionTransition,
    evidence: rustaxa_consensus::VerifiedCertificateEvidence,
}
impl PreparedVerifiedProductionTransition {
    #[cfg(all(test, feature = "production_integration_test"))]
    pub(crate) fn assert_projection_matches(&self, scalar: &Self, count: usize) {
        let actual = &self.transition;
        let expected = &scalar.transition;
        let receipts = |prepared: &Self| {
            let mut cumulative = 0;
            prepared
                .results()
                .map(|(tx, result)| {
                    cumulative += gas_used(result);
                    let output = publication_result(tx, result, cumulative);
                    assert_eq!(output.status, 1);
                    output.receipt_rlp
                })
                .collect::<Vec<_>>()
        };

        assert_eq!(actual.projection.transaction_effects.len(), count);
        assert!(
            actual
                .projection
                .transaction_effects
                .windows(2)
                .all(|pair| { pair[0].intermediate_state != pair[1].intermediate_state })
        );
        assert!(
            actual
                .projection
                .transaction_effects
                .iter()
                .all(|effect| !effect.accounts.is_empty())
        );
        assert_eq!(
            actual.projection.post_rewards_state.root,
            self.next_identity().state_root
        );
        assert_eq!(actual.native_replay.rewards, expected.native_replay.rewards);
        assert!(!actual.native_replay.rewards.boundaries.is_empty());
        assert_eq!(
            encode_concrete_state_projection(&actual.projection),
            encode_concrete_state_projection(&expected.projection)
        );
        assert_eq!(receipts(self), receipts(scalar));
        assert_eq!(actual.marker, expected.marker);
    }

    pub(crate) fn publish(
        self,
        application: &rustaxa_consensus::BoundConsensusApplication,
        authority: &rustaxa_consensus::ProductionOwnerPublicationAuthority,
        stop: u8,
    ) -> Result<ConcreteStateIdentity> {
        let Self {
            transition,
            evidence,
        } = self;
        let period = transition.next_identity().period.as_u64();
        let mut outcomes = FinalizedOutcomes::start();
        let mut cumulative = 0_u64;
        let mut results = Vec::with_capacity(transition.transactions.len());
        for (transaction, result) in transition.transactions {
            if let Some(outcomes) = &mut outcomes {
                outcomes.observe(&transaction, &result);
            }
            cumulative = cumulative
                .checked_add(gas_used(&result))
                .ok_or_else(|| anyhow::anyhow!("PRODUCTION_GAS_SUM_OVERFLOW"))?;
            results.push(publication_result(&transaction, &result, cumulative));
        }
        let pillar = application
            .scheduled_pillar_checkpoint(&evidence)?
            .map(|period| {
                application.with_finalized_execution_state(period.into(), |state| {
                    ensure!(
                        state.period().as_u64() == period,
                        "PRODUCTION_PILLAR_ANCHOR_ABOVE_HEAD"
                    );
                    let identity = state.with_evm_checkpoint(|_, identity| Ok(identity))?;
                    let (bridge_root, bridge_epoch) =
                        crate::production_dag_gas::pillar_bridge_values(state)?;
                    Ok((identity, bridge_root, bridge_epoch))
                })
            })
            .transpose()?;
        let workload = (metrics_enabled() || capture_enabled())
            .then(|| (evidence.request().clone(), evidence.pbft_gas_limit()));
        let mut signals = PublicationSignals::new();
        let publication = application.publish_verified_transition(
            authority,
            evidence,
            transition.concrete,
            transition.native,
            transition.projection,
            &transition.system_transactions,
            pillar,
            (&transition.native_replay, &transition.lifecycle),
            transition.marker,
            results,
            stop,
            &mut signals,
        );
        let durable = signals.is_durable();
        drop(signals);
        if let Some(outcomes) = outcomes {
            outcomes.publish(period, durable);
        }
        if publication.is_ok()
            && let Some((request, gas_limit)) = workload
        {
            let snapshot = request.snapshot();
            let link = snapshot.link();
            PBFT_ORDERED_WORK.set(0, snapshot.dag_blocks().len() as u64);
            PBFT_ORDERED_WORK.set(1, snapshot.transactions().len() as u64);
            PBFT_ORDERED_WORK.set(2, cumulative);
            PBFT_ORDERED_WORK.set(3, gas_limit);
            if capture_enabled() {
                for transaction in snapshot.transactions() {
                    if transaction.hash.0[0] < 16 {
                        record(|| {
                            Event::new("dag", "transaction_ordered")
                                .number("period", link.period)
                                .digest("candidate", link.block_hash.0)
                                .digest("transaction", transaction.hash.0)
                        });
                    }
                }
            }
        }
        publication
    }
    pub fn next_identity(&self) -> ConcreteStateIdentity {
        self.transition.next_identity()
    }
    pub fn changed_accounts(&self) -> &[ConcreteObserverAccountChange] {
        self.transition.changed_accounts()
    }
    pub fn results(
        &self,
    ) -> impl Iterator<Item = (&ExecutionTransaction, &TransactionExecutionResult)> {
        self.transition.results()
    }
    pub fn request_digest(&self) -> [u8; 32] {
        self.transition.request_digest()
    }
    pub fn certificate_digest(&self) -> [u8; 32] {
        self.evidence.certificate_digest()
    }
    pub fn total_reward(&self) -> &rustaxa_types::DposTokenAmount {
        self.transition.total_reward()
    }
}

pub(crate) fn execute(
    mut context: ApplicationTransitionContext<'_>,
    concrete: ConcreteTransitionBuilder<'_>,
    session: FinalChainPreparedNativeSession,
    timing: Option<&mut Option<Duration>>,
) -> Result<PreparedProductionTransition> {
    let started = Instant::now();
    let phase =
        run_transaction_phase(&mut context, concrete, session, TransactionEffects::Collect)?;
    finish_period(context, phase, started, timing)
}

pub(super) fn finish_period(
    context: ApplicationTransitionContext<'_>,
    phase: TransactionPhase<'_>,
    started: Instant,
    timing: Option<&mut Option<Duration>>,
) -> Result<PreparedProductionTransition> {
    let TransactionPhase {
        mut concrete,
        native,
        transactions,
        system_transactions,
        post_transactions,
        profile,
    } = phase;
    let observation = context.concrete_observation();
    let request = context.request();
    let facts = request.context().facts();
    let rewards = context.plan_rewards(
        transactions
            .iter()
            .filter(|t| t.transaction.kind != ExecutionTransactionKind::System)
            .map(|t| RewardTransactionFact {
                hash: ethereum_types::H256(t.transaction.hash),
                gas_price: ethereum_types::U256::from_big_endian(
                    &t.transaction.gas_price.value().to_bytes_be(),
                ),
                gas_used: gas_used(&t.result).into(),
            })
            .collect(),
    )?;
    let mut journal =
        ExecutionJournal::new_with_correction_stage(concrete.view()?, profile.correction_stage());
    let (native, invocations, rewards) = native.finish(rewards, &journal)?;
    journal.apply_native_account_mutations(&crate::native::ordinary_mutations(
        &native.rewards().account_mutations,
    ))?;
    for mutation in crate::native::raw_mutations(&native.rewards().raw_mutations)? {
        ensure!(
            journal.raw_storage(mutation.address, mutation.key)? == mutation.expected,
            "PRODUCTION_REWARD_RAW_SOURCE_MISMATCH"
        );
        journal.set_raw_storage(mutation.address, mutation.key, mutation.operation)?;
    }
    let settled = journal.settle_transaction()?;
    drop(journal);
    concrete.apply_phase(settlement_delta(settled.writes))?;
    let period = facts.period.as_u64();
    if concrete.uses_logical_effects() {
        ensure!(
            concrete.concrete_checkpoints == 2,
            "CERTIFIED_BLOCK_OVERLAY_UNEXPECTED_CHECKPOINT"
        );
    }
    if concrete.uses_logical_effects() {
        tracing::info!(target: "rustaxa::consensus", event = "block_state_work",
            period, projection_version = ?concrete.version, transactions = transactions.len(),
            concrete_checkpoints = concrete.concrete_checkpoints, reverts = concrete.reverts);
    }
    let projection_timer = concrete.projection_work.as_ref().map(ProjectionWork::start);
    let accounts = concrete.read_accounts(std::convert::identity)?;
    let post_rewards = concrete.identity()?;
    let effects = std::mem::take(&mut concrete.effects);
    let version = concrete.version;
    let projection = FinalChainConcreteStateProjection {
        version,
        identity: observation.identity,
        generation: observation
            .generation
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("PRODUCTION_GENERATION_OVERFLOW"))?,
        plan_hash: version.plan_hash(request.digest()),
        prior_state: FinalChainConcreteState {
            period: observation.committed.period.as_u64(),
            root: observation.committed.state_root,
        },
        post_transaction_state: FinalChainConcreteState {
            period: facts.period.as_u64(),
            root: post_transactions.state_root,
        },
        post_rewards_state: FinalChainConcreteState {
            period: post_rewards.period.as_u64(),
            root: post_rewards.state_root,
        },
        accounts: accounts
            .iter()
            .map(|change| FinalChainConcreteAccountProjection {
                address: change.address,
                raw_account_rlp: match &change.account {
                    ConcreteRead::Present(row) => row.physical_rlp.clone(),
                    ConcreteRead::Absent | ConcreteRead::Tombstone => Vec::new(),
                },
            })
            .collect(),
        storage: concrete.projection_storage(concrete.catalog.iter())?,
        invocations: effects
            .iter()
            .flat_map(|effect| effect.invocations.iter().cloned())
            .collect(),
        transaction_effects: effects,
        rewards_input: native.rewards_input(),
        catalog_hash:
            rustaxa_types::codec::rlp::concrete_lifecycle::concrete_storage_slot_catalog_hash(
                concrete.catalog.iter().copied(),
            ),
    };
    let projection_hash = concrete_projection_digest(
        projection.version,
        &rustaxa_consensus::concrete_state_projection::encode_concrete_state_projection(
            &projection,
        ),
    );
    if let Some((mut work, timer)) = concrete.projection_work.take().zip(projection_timer) {
        work.finish(timer, accounts.len(), projection.storage.len());
        work.record(facts.period.as_u64(), projection_hash);
    }
    let receipts = transactions
        .iter()
        .map(|output| {
            lifecycle_receipt_with_state(
                output,
                concrete
                    .uses_logical_effects()
                    .then(|| FinalChainConcreteState {
                        period: concrete.logical_identity.period.as_u64(),
                        root: concrete.logical_identity.state_root,
                    }),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let lifecycle = FinalChainLifecycleAuthority {
        request_id: request.digest(),
        state_api_epoch: facts.state_api_epoch,
        projection_hash,
        receipts,
    };
    let native_replay = FinalChainNativeProjectionContext {
        request_id: request.digest(),
        projection_hash,
        invocations,
        rewards,
        lifecycle: lifecycle.receipts.clone(),
    };
    let marker = context.execution_marker(version)?;
    let concrete = concrete.builder.seal(&marker)?;
    let request_digest = request.digest();
    let verified_certificate = context.into_verified_certificate();
    let elapsed = timing.map(|timing| {
        let elapsed = started.elapsed();
        *timing = Some(elapsed);
        elapsed
    });
    tracing::debug!(target: "rustaxa::consensus", event = "period_execution_completed",
        period = concrete.next_identity().period.as_u64(), transaction_count = transactions.len(),
        elapsed_ms = u64::try_from(elapsed.unwrap_or_else(|| started.elapsed()).as_millis())
            .unwrap_or(u64::MAX), "Prepared period execution");
    Ok(PreparedProductionTransition {
        concrete,
        native,
        transactions: transactions
            .into_iter()
            .map(|output| (output.transaction, output.result))
            .collect(),
        accounts,
        request_digest,
        verified_certificate,
        projection,
        system_transactions,
        native_replay,
        lifecycle,
        marker,
    })
}

pub(super) fn project_native_invocation(
    observation: &ConsensusNativeObservation,
) -> FinalChainConcreteInvocation {
    let invocation = &observation.invocation;
    let call_type = match invocation.kind {
        NativeCallKind::Call => 0,
        NativeCallKind::CallCode => 1,
        NativeCallKind::DelegateCall => 2,
        NativeCallKind::StaticCall => 3,
    };
    let disposition = match observation.disposition {
        ConsensusNativeDisposition::Normal => FINAL_CHAIN_CONCRETE_INVOCATION_NORMAL,
        ConsensusNativeDisposition::OwnFrameReverted => {
            FINAL_CHAIN_CONCRETE_INVOCATION_OWN_FRAME_REVERTED
        }
        ConsensusNativeDisposition::OuterFrameReverted => {
            FINAL_CHAIN_CONCRETE_INVOCATION_PARENT_FRAME_REVERTED
        }
    };
    let error = match &observation.status {
        CodeExecutionStatus::Success => String::new(),
        CodeExecutionStatus::Failure(CodeExecutionError::Native(error)) => error.error.clone(),
        CodeExecutionStatus::Failure(CodeExecutionError::OutOfGas) => "out of gas".into(),
        CodeExecutionStatus::Failure(CodeExecutionError::Revert) => "execution reverted".into(),
        CodeExecutionStatus::Failure(CodeExecutionError::InvalidOpcode(opcode)) => {
            format!("invalid opcode 0x{opcode:02x}")
        }
        CodeExecutionStatus::Failure(other) => format!("{other:?}"),
    };
    FinalChainConcreteInvocation {
        transaction_index: u64::from(invocation.id.transaction.as_u32()),
        sequence: invocation.id.sequence,
        depth: invocation.depth,
        call_type,
        caller: invocation.caller,
        contract: invocation.contract,
        value: invocation.value.value().to_bytes_be(),
        input: invocation.input.clone(),
        output: observation.output.clone(),
        supplied_gas: invocation.supplied_gas.as_u64(),
        required_gas: observation.required_gas.as_u64(),
        gas_used: observation.gas_used.as_u64(),
        logs: observation.logs.iter().map(publication_log).collect(),
        disposition,
        error,
    }
}

pub(super) fn publication_result(
    transaction: &ExecutionTransaction,
    result: &TransactionExecutionResult,
    cumulative: u64,
) -> FinalChainEvmTransactionResult {
    let mut result = transaction_result_fields(transaction, result);
    result.cumulative_gas_used = cumulative.into();
    result.receipt_rlp = encode_external_evm_receipt(&result);
    result
}

/// Maps the fields shared by the StateAPI projection and the FinalChain receipt.
/// Publication adds cumulative gas and encodes the receipt in transaction order.
pub(super) fn transaction_result_fields(
    transaction: &ExecutionTransaction,
    result: &TransactionExecutionResult,
) -> FinalChainEvmTransactionResult {
    let (success, data, logs, address, code_error, consensus_error) = match result {
        TransactionExecutionResult::Executed(r) => (
            matches!(r.status, CodeExecutionStatus::Success),
            r.output.clone(),
            r.logs.as_slice(),
            r.attempted_contract_address,
            match &r.status {
                CodeExecutionStatus::Success => String::new(),
                CodeExecutionStatus::Failure(CodeExecutionError::Revert) => {
                    "execution reverted".into()
                }
                CodeExecutionStatus::Failure(e) => format!("{e:?}"),
            },
            String::new(),
        ),
        TransactionExecutionResult::ConsensusFailure(r) => (
            false,
            r.output.clone(),
            &[][..],
            r.attempted_contract_address,
            String::new(),
            format!("{:?}", r.error),
        ),
    };
    FinalChainEvmTransactionResult {
        position: transaction.position,
        hash: transaction.hash,
        status: u8::from(success),
        gas_used: gas_used(result).into(),
        cumulative_gas_used: 0.into(),
        receipt_rlp: Vec::new(),
        logs: logs.iter().map(publication_log).collect(),
        new_contract_address: address,
        output: data,
        code_error,
        consensus_error,
    }
}

fn publication_log(log: &ExecutionLog) -> FinalChainEvmLog {
    FinalChainEvmLog {
        address: log.address,
        topics: log
            .topics
            .iter()
            .map(|topic| FinalChainEvmLogTopic { topic: *topic })
            .collect(),
        data: log.data.clone(),
    }
}
