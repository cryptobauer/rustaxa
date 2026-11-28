//! Journal write plans and transaction log and refund settlement.

#[cfg(feature = "synthetic-fixtures")]
use super::cleanup_diagnostic_observer;
use super::duration::{
    duration_journal_account_facts, duration_journal_event, duration_journal_log,
};
use super::lifecycle::{JournalLifecycleEvent, JournalLifecycleReceipt};
use super::{ExecutionJournal, JournalAddress, JournalError};
use crate::contracts::{
    ConsensusNativeObservation, ExecutionBalance, ExecutionLog, NativeRawOperation,
};
use num_bigint::BigUint;
use rustaxa_types::FinalChainNonce;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
use rustaxa_types::concrete_state::{ConcreteAccountBalance, ConcreteStorageKey};
use std::collections::BTreeSet;

/// Current account metadata needed by the interpreter host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JournalAccountMetadata {
    /// Whether the account currently exists.
    pub exists: bool,
    /// Exact arbitrary-width nonce retained outside REVM account metadata.
    pub nonce: FinalChainNonce,
    /// Signed arbitrary-width balance; EVM opcodes use its low word.
    pub balance: ExecutionBalance,
    /// Physical/staged code hash; absent differs from empty-code hash.
    pub code_hash: Option<[u8; 32]>,
    /// Declared code byte length.
    pub code_size: u64,
}

/// Final ordinary account operation produced by transaction settlement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JournalAccountOperation {
    /// Persist the settled account fields; storage/code roots remain sink-owned.
    Upsert {
        /// Arbitrary-width account nonce.
        nonce: FinalChainNonce,
        /// Settled non-negative balance.
        balance: ConcreteAccountBalance,
        /// Reachable code hash, if the account has code.
        code_hash: Option<[u8; 32]>,
        /// Exact reference code size.
        code_size: u64,
    },
    /// Remove a modified suicided or EIP-161-empty account.
    Delete,
}

/// One deterministic account write in a transaction write plan.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JournalAccountWrite {
    /// Account receiving the operation.
    pub address: JournalAddress,
    /// Upsert or deletion selected by lifecycle settlement.
    pub operation: JournalAccountOperation,
}

/// One ordinary semantic storage write.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JournalStorageWrite {
    /// Account whose storage trie owns the slot.
    pub address: JournalAddress,
    /// Logical unhashed slot key.
    pub key: ConcreteStorageKey,
    /// Arbitrary-width reference value; zero is deleted by the sink.
    pub value: BigUint,
}

/// One native raw write applied after all ordinary storage writes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JournalRawWrite {
    /// Account whose storage trie owns the slot.
    pub address: JournalAddress,
    /// Logical unhashed slot key.
    pub key: ConcreteStorageKey,
    /// Exact put/delete operation.
    pub operation: NativeRawOperation,
}

/// Immutable code bytes installed by a successful creation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JournalCodeWrite {
    /// Hash under which the unversioned code row is stored.
    pub code_hash: [u8; 32],
    /// Exact runtime code bytes.
    pub code: Vec<u8>,
}

/// Ordered persistence inputs emitted by a settled transaction.
///
/// A sink must apply `ordinary_storage` first and `raw_storage` second. This
/// makes raw bytes win when both lanes touch the same logical key. This plan is
/// a single-transaction contract and does not define same-block cache behavior.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct JournalWritePlan {
    /// Deterministic account operations.
    pub accounts: Vec<JournalAccountWrite>,
    /// Deterministic ordinary slot operations.
    pub ordinary_storage: Vec<JournalStorageWrite>,
    /// Deterministic raw slot operations, applied last.
    pub raw_storage: Vec<JournalRawWrite>,
    /// Immutable code rows referenced by account upserts.
    pub code: Vec<JournalCodeWrite>,
}

/// Receipt facts plus persistence inputs returned at a transaction boundary.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SettledTransaction {
    /// Logs surviving all frame checkpoints, in emission order.
    pub logs: Vec<ExecutionLog>,
    /// Final transaction refund before the caller applies its gas cap rule.
    pub refund: u64,
    /// Ordinary-then-raw persistence plan.
    pub writes: JournalWritePlan,
    /// Ordered consensus-native facts, including rolled-back attempts/logs.
    /// These are observations, not a committed-state projection or replay permit.
    pub native_invocations: Vec<ConsensusNativeObservation>,
    /// Executor-owned lifecycle evidence, sealed at settlement.
    pub lifecycle_receipt: Option<JournalLifecycleReceipt>,
}

impl<R: ConcreteExecutionRead> ExecutionJournal<R> {
    /// Appends a log through the ordinary frame rollback lane.
    pub fn push_log(&mut self, log: ExecutionLog) {
        duration_journal_event(
            "log_add",
            log.address,
            &(self.logs.len() as u64).to_be_bytes(),
            &duration_journal_log(&log),
        );
        self.logs.push(log);
    }

    /// Borrows logs currently visible to the transaction.
    pub fn logs(&self) -> &[ExecutionLog] {
        &self.logs
    }

    /// Returns the current refund counter.
    pub fn refund(&self) -> u64 {
        self.refund
    }

    /// Adds to the refund counter with checked arithmetic.
    pub fn add_refund(&mut self, refund: u64) -> Result<(), JournalError> {
        let before = self.refund;
        let Some(after) = before.checked_add(refund) else {
            duration_journal_event(
                "refund_add_failed",
                [0; 20],
                &before.to_be_bytes(),
                &refund.to_be_bytes(),
            );
            return Err(JournalError::RefundOverflow);
        };
        duration_journal_event(
            "refund_add",
            [0; 20],
            &before.to_be_bytes(),
            &refund.to_be_bytes(),
        );
        self.refund = after;
        Ok(())
    }

    /// Applies one successful root interpreter's signed refund change.
    ///
    /// A disposable trace sequence retains its cumulative counter between root
    /// executions, so restoring earlier storage can legitimately debit it.
    /// Underflow/overflow leaves the counter unchanged. Frame checkpoints still
    /// own rollback, and ordinary transaction settlement still resets it.
    pub(crate) fn apply_refund_delta(&mut self, delta: i64) -> Result<(), JournalError> {
        let before = self.refund;
        let amount = delta.unsigned_abs();
        let Some(after) = before.checked_add_signed(delta) else {
            duration_journal_event(
                if delta < 0 {
                    "refund_sub_failed"
                } else {
                    "refund_add_failed"
                },
                [0; 20],
                &before.to_be_bytes(),
                &amount.to_be_bytes(),
            );
            return Err(if delta < 0 {
                JournalError::RefundUnderflow
            } else {
                JournalError::RefundOverflow
            });
        };
        duration_journal_event(
            if delta < 0 {
                "refund_sub"
            } else {
                "refund_add"
            },
            [0; 20],
            &before.to_be_bytes(),
            &amount.to_be_bytes(),
        );
        self.refund = after;
        Ok(())
    }

    /// Settles one transaction and resets transaction-local facts.
    ///
    /// Modified suicided or EIP-161-empty accounts are deleted and contribute no
    /// storage writes. Storage rows, including restored ordinary values, are
    /// emitted only for accounts that flush an update. Ordinary values precede
    /// raw values. Negative
    /// balances fail explicitly at this unsupported persistence boundary.
    pub fn settle_transaction(&mut self) -> Result<SettledTransaction, JournalError> {
        if !self.checkpoints.is_empty() {
            return Err(JournalError::OpenCheckpoints);
        }

        let mut writes = JournalWritePlan::default();
        let mut updated = BTreeSet::new();
        duration_journal_event(
            "settlement_begin",
            [0; 20],
            &(self.accounts.len() as u64).to_be_bytes(),
            &[],
        );
        for (address, account) in &self.accounts {
            if !account.exists {
                continue;
            }
            duration_journal_event(
                "settle_before",
                *address,
                &[],
                &duration_journal_account_facts(account),
            );
            if account.mod_count != 0 && (account.suicided || account.empty()) {
                duration_journal_event("settle_delete", *address, &[], &[]);
                writes.accounts.push(JournalAccountWrite {
                    address: *address,
                    operation: JournalAccountOperation::Delete,
                });
            } else if account.mod_count != 0 && account.mod_count != account.times_touched {
                updated.insert(*address);
                writes.accounts.push(JournalAccountWrite {
                    address: *address,
                    operation: JournalAccountOperation::Upsert {
                        nonce: account.nonce.clone(),
                        balance: account
                            .balance
                            .try_to_persisted()
                            .map_err(JournalError::Balance)?,
                        code_hash: account.code_hash,
                        code_size: account.code_size,
                    },
                });
                if let (Some(code_hash), Some(code)) = (account.code_hash, account.code.as_ref()) {
                    writes.code.push(JournalCodeWrite {
                        code_hash,
                        code: code.clone(),
                    });
                }
            }
        }

        duration_journal_event("settlement_end", [0; 20], &[], &[]);

        for ((address, key), cell) in &self.ordinary {
            if cell.dirty && updated.contains(address) {
                writes.ordinary_storage.push(JournalStorageWrite {
                    address: *address,
                    key: *key,
                    value: cell.current.clone(),
                });
            }
        }
        for ((address, key), operation) in &self.raw {
            if updated.contains(address) {
                writes.raw_storage.push(JournalRawWrite {
                    address: *address,
                    key: *key,
                    operation: operation.clone(),
                });
            }
        }

        #[cfg(feature = "synthetic-fixtures")]
        {
            let mut address = [0_u8; 20];
            address[19] = 0xee;
            let mut key = [0_u8; 32];
            key[31] = 2;
            let key = ConcreteStorageKey(key);
            let account = self.accounts.get(&address);
            let facts = account.map(|a| {
                (
                    a.exists,
                    a.suicided,
                    a.empty(),
                    a.mod_count,
                    a.times_touched,
                )
            });
            cleanup_diagnostic_observer::origin(
                "origin_settlement",
                &(
                    facts,
                    updated.contains(&address),
                    self.raw.get(&(address, key)),
                ),
            );
        }

        self.lifecycle_events
            .push(JournalLifecycleEvent::TransactionEnd {
                observations: self.native_invocations.len(),
            });
        let events = std::mem::take(&mut self.lifecycle_events);
        let lifecycle_receipt = self
            .lifecycle_token
            .take()
            .map(|token| JournalLifecycleReceipt::seal(token, events, &self.native_invocations))
            .transpose()?;
        let settled = SettledTransaction {
            logs: std::mem::take(&mut self.logs),
            refund: std::mem::take(&mut self.refund),
            writes,
            native_invocations: std::mem::take(&mut self.native_invocations),
            lifecycle_receipt,
        };
        self.accounts.clear();
        self.ordinary.clear();
        self.raw.clear();
        self.transient.clear();
        self.undo.clear();
        Ok(settled)
    }
}
