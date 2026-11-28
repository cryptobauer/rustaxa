//! Finite-fixture adapter between the EVM native port and a staged FinalChain session.
//!
//! This helper is deliberately test-only. It records the exact current-journal
//! facts actually consumed by each prepared/invoked consensus-native call and by
//! the terminal rewards phase. It neither publishes FinalChain state nor grants
//! lifecycle authority. Stateless precompiles remain owned by the EVM driver.

use std::{cell::RefCell, collections::BTreeMap};

use rustaxa_consensus::{
    final_chain_execution::FinalChainPreparedExternalEvmRewardsStatsPlan,
    native_projection_context::{
        FinalChainNativeInvocationContext, FinalChainNativeRawRead, FinalChainNativeRewardsContext,
    },
    native_session::{
        FinalChainNativeAccount, FinalChainNativeCallKind, FinalChainNativeGasQuote,
        FinalChainNativeInvocationId, FinalChainNativeInvocationResult,
        FinalChainNativeOrdinaryMutation, FinalChainNativeOutcome, FinalChainNativeRawMutation,
        FinalChainNativeRawOperation, FinalChainNativeRequest, FinalChainNativeRewardsOutcome,
        FinalChainNativeSession, FinalChainNativeSessionError, FinalChainNativeSimulation,
        FinalChainNativeStateRead, FinalChainNativeStateReadError, FinalChainNativeStatus,
        FinalChainNativeValue,
    },
};
use rustaxa_evm::contracts::{
    ExecutionBalance, ExecutionLog, NativeCallKind, NativeContractFailure, NativeExecutionPort,
    NativeGasQuote, NativeInvocation, NativeInvocationId, NativeInvocationResult,
    NativeJournalRead, NativeJournalReadError, NativeOrdinaryAccountMutation, NativeOutcome,
    NativePortError, NativeRawMutation, NativeRawOperation, NativeRawValue, NativeStatus,
};
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};

type RawIdentity = ([u8; 20], ConcreteStorageKey);

#[path = "mixed_native/projection.rs"]
mod projection;
#[path = "mixed_native/recording_read.rs"]
mod recording_read;

use projection::{
    consensus_id, consensus_request, native_id, native_outcome, native_port_error, rewards_outcome,
    state_read_error,
};
use recording_read::{RecordedReads, RecordingRead};

/// Test-only adapter owning a disposable historical FinalChain simulation.
///
/// Reuses the same domain conversion and journal reader as period execution,
/// but exposes no terminal rewards, replay-context extraction or publication.
#[allow(dead_code)] // Shared helper is compiled by period-only fixtures too.
pub struct SimulationNativeExecutionPort<'a> {
    simulation: FinalChainNativeSimulation<'a>,
}

#[allow(dead_code)]
impl<'a> SimulationNativeExecutionPort<'a> {
    /// Consumes a fresh historical simulation authenticated by the fixture owner.
    pub fn new(simulation: FinalChainNativeSimulation<'a>) -> Self {
        Self { simulation }
    }
}

impl NativeExecutionPort for SimulationNativeExecutionPort<'_> {
    fn correction_stage(&self) -> Option<rustaxa_evm::profile::CorrectionStage> {
        Some(self.simulation.correction_stage())
    }

    fn input_aliases(
        &mut self,
        id: NativeInvocationId,
    ) -> Result<Vec<rustaxa_evm::contracts::NativeInputAlias>, NativePortError> {
        self.simulation
            .input_aliases(consensus_id(id))
            .map(|rows| {
                rows.into_iter()
                    .map(|a| rustaxa_evm::contracts::NativeInputAlias {
                        scope: match a.scope {
                            rustaxa_consensus::native_session::FinalChainNativeInputAliasScope::OwnedInputOnly => rustaxa_evm::contracts::NativeInputAliasScope::OwnedInputOnly,
                            rustaxa_consensus::native_session::FinalChainNativeInputAliasScope::SharedJournal => rustaxa_evm::contracts::NativeInputAliasScope::SharedJournal,
                        },
                        address: a.address,
                        key: a.key,
                        offset: a.offset,
                        length: a.length,
                    })
                    .collect()
            })
            .map_err(native_port_error)
    }

    fn input_mutations(
        &mut self,
        id: rustaxa_evm::contracts::NativeInvocationId,
    ) -> Result<Vec<rustaxa_evm::contracts::NativeInputMutation>, NativePortError> {
        self.simulation
            .input_mutations(consensus_id(id))
            .map(|rows| {
                rows.into_iter()
                    .map(|m| rustaxa_evm::contracts::NativeInputMutation {
                        offset: m.offset,
                        expected: m.expected,
                        replacement: m.replacement,
                    })
                    .collect()
            })
            .map_err(native_port_error)
    }

    fn prepare(
        &mut self,
        invocation: &NativeInvocation,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeGasQuote, NativePortError> {
        let read = RecordingRead::new(journal, RecordedReads::default());
        let quote = self
            .simulation
            .prepare(&consensus_request(invocation), &read)
            .map_err(native_port_error)?;
        Ok(NativeGasQuote {
            invocation: native_id(quote.invocation),
            required_gas: quote.required_gas,
        })
    }

    fn invoke(
        &mut self,
        invocation: &NativeInvocation,
        quote: NativeGasQuote,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeInvocationResult, NativePortError> {
        let read = RecordingRead::new(journal, RecordedReads::default());
        let result = self
            .simulation
            .invoke(
                &consensus_request(invocation),
                FinalChainNativeGasQuote {
                    invocation: consensus_id(quote.invocation),
                    required_gas: quote.required_gas,
                },
                &read,
            )
            .map_err(native_port_error)?;
        match result {
            FinalChainNativeInvocationResult::InsufficientGas { required_gas } => {
                Ok(NativeInvocationResult::InsufficientGas { required_gas })
            }
            FinalChainNativeInvocationResult::Completed(outcome) => {
                Ok(NativeInvocationResult::Completed(native_outcome(&outcome)?))
            }
        }
    }
}

#[derive(Clone, Debug)]
struct PendingInvocation {
    request: FinalChainNativeRequest,
    reads: RecordedReads,
}

/// Test-only consensus-native port backed by one bound, unpublished FinalChain session.
///
/// A successful invocation appends one replay context. `take_contexts` transfers
/// those observations to the finite integration fixture. `finish` runs the
/// one-shot rewards/end-block phase and returns both the original semantic
/// outcome and its EVM-journal mutation projection; it does not apply either.
pub struct MixedNativeExecutionPort<'a> {
    session: FinalChainNativeSession<'a>,
    pending: Option<PendingInvocation>,
    contexts: Vec<FinalChainNativeInvocationContext>,
    receipts: Vec<rustaxa_evm::journal::JournalLifecycleReceipt>,
}

impl<'a> MixedNativeExecutionPort<'a> {
    /// Wraps a session whose request binding was established by the caller.
    ///
    /// This constructor cannot establish or verify that binding itself and does
    /// not acquire publication authority. An unbound session remains usable for
    /// invocation tests, but its terminal rewards phase is rejected by FinalChain.
    pub fn new(session: FinalChainNativeSession<'a>) -> Self {
        Self {
            session,
            pending: None,
            contexts: Vec::new(),
            receipts: Vec::new(),
        }
    }

    /// Retains executor evidence separately from the mutable replay context.
    pub fn retain_receipt(
        &mut self,
        expected: rustaxa_evm::journal::JournalReceiptToken,
        receipt: rustaxa_evm::journal::JournalLifecycleReceipt,
    ) -> anyhow::Result<()> {
        rustaxa_evm::journal::validate_lifecycle_receipt_token(expected, &receipt)?;
        self.receipts.push(receipt);
        Ok(())
    }

    /// Converts retained executor evidence without reading context claims.
    pub fn lifecycle_receipts(
        &self,
        transactions: &[rustaxa_consensus::final_chain_execution::FinalChainEvmTransactionInput],
    ) -> anyhow::Result<Vec<rustaxa_consensus::native_projection_context::FinalChainLifecycleReceipt>>
    {
        use rustaxa_consensus::native_projection_context::{
            FinalChainLifecycleEvent as D, FinalChainLifecycleReceipt,
        };
        use rustaxa_evm::journal::JournalLifecycleEvent as E;
        anyhow::ensure!(
            self.receipts.len() == transactions.len(),
            "receipt transaction count mismatch"
        );
        Ok(self
            .receipts
            .iter()
            .zip(transactions)
            .map(|(receipt, tx)| {
                let events: Vec<_> = receipt
                    .events()
                    .iter()
                    .map(|event| match event {
                        E::FrameOpened { parent } => D::FrameOpened { parent: *parent },
                        E::AccountCreated {
                            address,
                            frame,
                            saved_absent,
                        } => D::AccountCreated {
                            address: *address,
                            frame: *frame,
                            saved_absent: *saved_absent,
                        },
                        E::NativeStarted { id } => D::NativeStarted {
                            transaction: id.transaction.as_u32(),
                            sequence: id.sequence,
                        },
                        E::NativeObserved { id } => D::NativeObserved {
                            transaction: id.transaction.as_u32(),
                            sequence: id.sequence,
                        },
                        E::TransactionEnd { observations } => D::TransactionEnd {
                            observations: *observations,
                        },
                        E::AccountReset {
                            address,
                            creation,
                            rollback_frame,
                        } => D::AccountReset {
                            address: *address,
                            creation: *creation,
                            rollback_frame: *rollback_frame,
                        },
                    })
                    .collect();
                FinalChainLifecycleReceipt {
                    transaction_position: tx.position.as_u32(),
                    transaction_hash: tx.hash,
                    token: receipt.token_value(),
                    event_count: events.len(),
                    events,
                }
            })
            .collect())
    }

    /// Takes all completed invocation contexts in native sequence order.
    pub fn take_contexts(&mut self) -> Vec<FinalChainNativeInvocationContext> {
        std::mem::take(&mut self.contexts)
    }

    /// Runs the terminal rewards/end-block phase exactly once.
    ///
    /// The returned FinalChain outcome retains the total minted reward and
    /// unpublished semantic successor. The `NativeOutcome` contains only the
    /// converted ordinary/raw mutations for explicit journal application. The
    /// context records every current-journal fact consumed by this phase.
    pub fn finish(
        &mut self,
        plan: &FinalChainPreparedExternalEvmRewardsStatsPlan,
        journal: &dyn NativeJournalRead,
    ) -> Result<
        (
            FinalChainNativeRewardsOutcome,
            NativeOutcome,
            FinalChainNativeRewardsContext,
        ),
        NativePortError,
    > {
        let read = RecordingRead::new(journal, RecordedReads::default());
        let outcome = self
            .session
            .finish_rewards(plan, &read)
            .map_err(native_port_error)?;
        let reads = read.into_reads();
        let context = reads.rewards_context(&outcome);
        let projected = rewards_outcome(&outcome)?;
        Ok((outcome, projected, context))
    }
}

impl NativeExecutionPort for MixedNativeExecutionPort<'_> {
    fn correction_stage(&self) -> Option<rustaxa_evm::profile::CorrectionStage> {
        Some(self.session.correction_stage())
    }

    fn input_aliases(
        &mut self,
        id: NativeInvocationId,
    ) -> Result<Vec<rustaxa_evm::contracts::NativeInputAlias>, NativePortError> {
        self.session
            .input_aliases(consensus_id(id))
            .map(|rows| {
                rows.into_iter()
                    .map(|a| rustaxa_evm::contracts::NativeInputAlias {
                        scope: match a.scope {
                            rustaxa_consensus::native_session::FinalChainNativeInputAliasScope::OwnedInputOnly => rustaxa_evm::contracts::NativeInputAliasScope::OwnedInputOnly,
                            rustaxa_consensus::native_session::FinalChainNativeInputAliasScope::SharedJournal => rustaxa_evm::contracts::NativeInputAliasScope::SharedJournal,
                        },
                        address: a.address,
                        key: a.key,
                        offset: a.offset,
                        length: a.length,
                    })
                    .collect()
            })
            .map_err(native_port_error)
    }

    fn input_mutations(
        &mut self,
        id: rustaxa_evm::contracts::NativeInvocationId,
    ) -> Result<Vec<rustaxa_evm::contracts::NativeInputMutation>, NativePortError> {
        self.session
            .input_mutations(consensus_id(id))
            .map(|rows| {
                rows.into_iter()
                    .map(|m| rustaxa_evm::contracts::NativeInputMutation {
                        offset: m.offset,
                        expected: m.expected,
                        replacement: m.replacement,
                    })
                    .collect()
            })
            .map_err(native_port_error)
    }

    fn prepare(
        &mut self,
        invocation: &NativeInvocation,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeGasQuote, NativePortError> {
        let request = consensus_request(invocation);
        let read = RecordingRead::new(journal, RecordedReads::default());
        read.observe_stage(
            rustaxa_consensus::native_session::FinalChainNativeStageEvent::Phase {
                prepare: true,
                begin: true,
            },
        );
        let quote = self
            .session
            .prepare(&request, &read)
            .map_err(native_port_error)?;
        read.observe_stage(
            rustaxa_consensus::native_session::FinalChainNativeStageEvent::Phase {
                prepare: true,
                begin: false,
            },
        );
        self.pending = Some(PendingInvocation {
            request,
            reads: read.into_reads(),
        });
        Ok(NativeGasQuote {
            invocation: native_id(quote.invocation),
            required_gas: quote.required_gas,
        })
    }

    fn invoke(
        &mut self,
        invocation: &NativeInvocation,
        quote: NativeGasQuote,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeInvocationResult, NativePortError> {
        let request = consensus_request(invocation);
        let consensus_quote = FinalChainNativeGasQuote {
            invocation: consensus_id(quote.invocation),
            required_gas: quote.required_gas,
        };
        let reads = self
            .pending
            .as_ref()
            .map(|pending| pending.reads.clone())
            .unwrap_or_default();
        let read = RecordingRead::new(journal, reads);
        let result = self
            .session
            .invoke(&request, consensus_quote, &read)
            .map_err(native_port_error)?;
        let pending = self.pending.take().ok_or_else(|| {
            NativePortError::Infrastructure(
                "native invocation completed without adapter preparation".to_owned(),
            )
        })?;
        if pending.request != request {
            return Err(NativePortError::Infrastructure(
                "native invocation completed against a different adapter request".to_owned(),
            ));
        }
        let reads = read.into_reads();
        match result {
            FinalChainNativeInvocationResult::InsufficientGas { required_gas } => {
                self.contexts
                    .push(reads.invocation_context(pending.request, &[], &[]));
                Ok(NativeInvocationResult::InsufficientGas { required_gas })
            }
            FinalChainNativeInvocationResult::Completed(outcome) => {
                let projected = native_outcome(&outcome)?;
                self.contexts.push(reads.invocation_context(
                    pending.request,
                    &outcome.account_mutations,
                    &outcome.raw_mutations,
                ));
                Ok(NativeInvocationResult::Completed(projected))
            }
        }
    }
}

#[cfg(test)]
#[path = "mixed_native/tests.rs"]
mod tests;
