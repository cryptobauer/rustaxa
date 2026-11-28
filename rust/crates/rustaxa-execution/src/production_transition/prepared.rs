//! Prepares execution results and publishes them with verified certificate evidence.

use anyhow::{Result, ensure};
use rustaxa_consensus::ApplicationTransitionContext;
use rustaxa_consensus::concrete_state_projection::*;
use rustaxa_consensus::final_chain_execution::{
    FinalChainEvmLog, FinalChainEvmLogTopic, FinalChainEvmTransactionResult,
    encode_external_evm_receipt,
};
use rustaxa_consensus::native_projection_context::{
    FinalChainLifecycleAuthority, FinalChainLifecycleEvent, FinalChainLifecycleReceipt,
    FinalChainNativeProjectionContext,
};
use rustaxa_consensus::native_session::{
    FinalChainFinishedNativeTransition, FinalChainPreparedNativeSession,
};
use rustaxa_consensus::rewards_stats::RewardTransactionFact;
use rustaxa_evm::{contracts::*, journal::ExecutionJournal};
use rustaxa_storage::{
    ConcreteObserverAccountChange, ConcreteTransitionBuilder, PreparedConcreteTransition,
};
use rustaxa_types::concrete_state::ConcreteStateIdentity;

use crate::period_kernel::{PeriodState, PeriodTransactionOutput, settlement_delta};
use crate::result_codec::gas_used;

use super::{TransactionPhase, run_transaction_phase};

/// Unpublished output from a real application owner. Drop discards all effects.
pub struct PreparedProductionTransition {
    concrete: PreparedConcreteTransition,
    native: FinalChainFinishedNativeTransition,
    transactions: Vec<PeriodTransactionOutput>,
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
            .map(|t| (&t.transaction, &t.result))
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
        let mut cumulative = 0_u64;
        let mut results = Vec::new();
        for tx in &transition.transactions {
            cumulative = cumulative
                .checked_add(gas_used(&tx.result))
                .ok_or_else(|| anyhow::anyhow!("PRODUCTION_GAS_SUM_OVERFLOW"))?;
            results.push(publication_result(tx, cumulative));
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
        application.publish_verified_transition(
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
        )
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
) -> Result<PreparedProductionTransition> {
    let TransactionPhase {
        mut concrete,
        native,
        transactions,
        system_transactions,
        post_transactions,
        profile,
    } = run_transaction_phase(&mut context, concrete, session)?;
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
    let accounts = concrete.final_accounts()?;
    let post_rewards = concrete.identity()?;
    let projection = FinalChainConcreteStateProjection {
        identity: observation.identity,
        generation: observation
            .generation
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("PRODUCTION_GENERATION_OVERFLOW"))?,
        plan_hash: request.digest(),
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
        transaction_effects: concrete.effects.clone(),
        accounts: concrete.projection_accounts()?,
        storage: concrete.projection_storage(concrete.catalog.iter())?,
        invocations: concrete
            .effects
            .iter()
            .flat_map(|effect| effect.invocations.iter().cloned())
            .collect(),
        rewards_input: native.rewards_input(),
        catalog_hash:
            rustaxa_types::codec::rlp::concrete_lifecycle::concrete_storage_slot_catalog_hash(
                concrete.catalog.iter().copied(),
            ),
    };
    let projection_hash =
        rustaxa_types::codec::rlp::concrete_lifecycle::concrete_state_bytes_digest(
            &rustaxa_consensus::concrete_state_projection::encode_concrete_state_projection(
                &projection,
            ),
        );
    let receipts = transactions
        .iter()
        .map(lifecycle_receipt)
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
    let marker = context.execution_marker()?;
    let concrete = concrete.builder.seal(&marker)?;
    let request_digest = request.digest();
    let verified_certificate = context.into_verified_certificate();
    Ok(PreparedProductionTransition {
        concrete,
        native,
        transactions,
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

fn lifecycle_receipt(output: &PeriodTransactionOutput) -> Result<FinalChainLifecycleReceipt> {
    use FinalChainLifecycleEvent as Domain;
    use rustaxa_evm::journal::JournalLifecycleEvent as Event;
    let receipt = output
        .lifecycle_receipt
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("PRODUCTION_LIFECYCLE_RECEIPT_MISSING"))?;
    let events: Vec<_> = receipt
        .events()
        .iter()
        .map(|event| match *event {
            Event::FrameOpened { parent } => Domain::FrameOpened { parent },
            Event::AccountCreated {
                address,
                frame,
                saved_absent,
            } => Domain::AccountCreated {
                address,
                frame,
                saved_absent,
            },
            Event::NativeStarted { id } => Domain::NativeStarted {
                transaction: id.transaction.as_u32(),
                sequence: id.sequence,
            },
            Event::NativeObserved { id } => Domain::NativeObserved {
                transaction: id.transaction.as_u32(),
                sequence: id.sequence,
            },
            Event::TransactionEnd { observations } => Domain::TransactionEnd { observations },
            Event::AccountReset {
                address,
                creation,
                rollback_frame,
            } => Domain::AccountReset {
                address,
                creation,
                rollback_frame,
            },
        })
        .collect();
    Ok(FinalChainLifecycleReceipt {
        transaction_position: output.transaction.position.as_u32(),
        transaction_hash: output.transaction.hash,
        token: receipt.token_value(),
        event_count: events.len(),
        events,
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
        logs: observation
            .logs
            .iter()
            .map(|log| FinalChainEvmLog {
                address: log.address,
                topics: log
                    .topics
                    .iter()
                    .map(|topic| FinalChainEvmLogTopic { topic: *topic })
                    .collect(),
                data: log.data.clone(),
            })
            .collect(),
        disposition,
        error,
    }
}

pub(super) fn publication_result(
    output: &PeriodTransactionOutput,
    cumulative: u64,
) -> FinalChainEvmTransactionResult {
    let (success, data, logs, address, code_error, consensus_error) = match &output.result {
        TransactionExecutionResult::Executed(r) => (
            matches!(r.status, CodeExecutionStatus::Success),
            r.output.clone(),
            r.logs.clone(),
            r.attempted_contract_address,
            match &r.status {
                CodeExecutionStatus::Success => String::new(),
                CodeExecutionStatus::Failure(e) => format!("{e:?}"),
            },
            String::new(),
        ),
        TransactionExecutionResult::ConsensusFailure(r) => (
            false,
            r.output.clone(),
            Vec::new(),
            r.attempted_contract_address,
            String::new(),
            format!("{:?}", r.error),
        ),
    };
    let mut result = FinalChainEvmTransactionResult {
        position: output.transaction.position,
        hash: output.transaction.hash,
        status: u8::from(success),
        gas_used: gas_used(&output.result).into(),
        cumulative_gas_used: cumulative.into(),
        receipt_rlp: Vec::new(),
        logs: logs
            .into_iter()
            .map(|l| FinalChainEvmLog {
                address: l.address,
                topics: l
                    .topics
                    .into_iter()
                    .map(|topic| FinalChainEvmLogTopic { topic })
                    .collect(),
                data: l.data,
            })
            .collect(),
        new_contract_address: address,
        output: data,
        code_error,
        consensus_error,
    };
    result.receipt_rlp = encode_external_evm_receipt(&result);
    result
}
