//! Frame checkpoint management and reversal of transaction-local effects.

#[cfg(feature = "synthetic-fixtures")]
use super::cleanup_diagnostic_observer;
use super::duration::{duration_journal_event, duration_journal_log, duration_journal_signed};
use super::lifecycle::JournalLifecycleEvent;
use super::{CheckpointState, ExecutionJournal, JournalCheckpoint, JournalError, Undo};
use crate::contracts::ConsensusNativeDisposition;
use num_bigint::BigUint;
#[cfg(feature = "synthetic-fixtures")]
use rustaxa_types::concrete_state::ConcreteStorageKey;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;

impl<R: ConcreteExecutionRead> ExecutionJournal<R> {
    /// Starts a nested frame checkpoint.
    pub fn checkpoint(&mut self) -> JournalCheckpoint {
        let id = JournalCheckpoint(self.next_checkpoint);
        let mut saved = (self.logs.len() as u64).to_be_bytes().to_vec();
        saved.extend_from_slice(&self.refund.to_be_bytes());
        duration_journal_event("snapshot", [0; 20], &id.0.to_be_bytes(), &saved);
        self.next_checkpoint = self.next_checkpoint.wrapping_add(1);
        let lifecycle_frame = self.lifecycle_events.len();
        self.lifecycle_events
            .push(JournalLifecycleEvent::FrameOpened {
                parent: self.checkpoints.last().map(|frame| frame.lifecycle_frame),
            });
        self.checkpoints.push(CheckpointState {
            id,
            undo_len: self.undo.len(),
            logs_len: self.logs.len(),
            native_invocations_len: self.native_invocations.len(),
            lifecycle_frame,
            refund: self.refund,
        });
        id
    }

    /// Commits the current frame while retaining undo records for its parent.
    pub fn commit_checkpoint(&mut self, checkpoint: JournalCheckpoint) -> Result<(), JournalError> {
        let state = self.take_top(checkpoint)?;
        let mut saved = (state.logs_len as u64).to_be_bytes().to_vec();
        saved.extend_from_slice(&state.refund.to_be_bytes());
        duration_journal_event(
            "checkpoint_commit",
            [0; 20],
            &checkpoint.0.to_be_bytes(),
            &saved,
        );
        if self.checkpoints.is_empty() {
            self.undo.clear();
        }
        Ok(())
    }

    /// Reverts ordinary account/storage/log/refund changes in the current frame.
    ///
    /// Native raw writes survive. Historical transient writes also survive;
    /// corrected transient writes restore their previous value or absence.
    /// Reverting creation of
    /// an absent account also removes that account's raw overlay, matching the
    /// reference account-lifecycle undo callback.
    pub fn revert_checkpoint(&mut self, checkpoint: JournalCheckpoint) -> Result<(), JournalError> {
        let state = self.take_top(checkpoint)?;
        let mut saved = (state.logs_len as u64).to_be_bytes().to_vec();
        saved.extend_from_slice(&state.refund.to_be_bytes());
        duration_journal_event(
            "checkpoint_revert_begin",
            [0; 20],
            &checkpoint.0.to_be_bytes(),
            &saved,
        );
        while self.undo.len() > state.undo_len {
            match self.undo.pop().expect("undo length checked") {
                Undo::Transient {
                    address,
                    key,
                    previous,
                } => match previous {
                    Some(value) => {
                        self.transient.insert((address, key), value);
                    }
                    None => {
                        self.transient.remove(&(address, key));
                    }
                },
                Undo::Creation {
                    address,
                    previous,
                    lifecycle_creation,
                } => {
                    #[cfg(feature = "synthetic-fixtures")]
                    {
                        let mut raw_key = [0_u8; 32];
                        raw_key[31] = 2;
                        let raw_key = ConcreteStorageKey(raw_key);
                        if cleanup_diagnostic_observer::target(address, raw_key) {
                            let before = self
                                .accounts
                                .get(&address)
                                .map(|a| (a.exists, a.suicided, a.mod_count, a.times_touched));
                            let saved = previous.as_ref().map(|a| a.exists);
                            cleanup_diagnostic_observer::origin(
                                "origin_undo_before",
                                &(
                                    checkpoint,
                                    self.checkpoints.len() + 1,
                                    saved,
                                    before,
                                    self.raw.get(&(address, raw_key)),
                                ),
                            );
                        }
                    }
                    duration_journal_event("restore_create", address, &[], &[]);
                    duration_journal_event("delete", address, &[], &[]);
                    match previous {
                        Some(account) => {
                            self.accounts.insert(address, account);
                        }
                        None => {
                            self.accounts.remove(&address);
                        }
                    }
                    self.raw.retain(|(owner, _), _| owner != &address);
                    self.lifecycle_events
                        .push(JournalLifecycleEvent::AccountReset {
                            address,
                            creation: lifecycle_creation,
                            rollback_frame: state.lifecycle_frame,
                        });
                    #[cfg(feature = "synthetic-fixtures")]
                    {
                        let mut raw_key = [0_u8; 32];
                        raw_key[31] = 2;
                        let raw_key = ConcreteStorageKey(raw_key);
                        if cleanup_diagnostic_observer::target(address, raw_key) {
                            let after = self
                                .accounts
                                .get(&address)
                                .map(|a| (a.exists, a.suicided, a.mod_count, a.times_touched));
                            cleanup_diagnostic_observer::origin(
                                "origin_undo_after",
                                &(
                                    checkpoint,
                                    self.checkpoints.len() + 1,
                                    after,
                                    self.raw.get(&(address, raw_key)),
                                ),
                            );
                        }
                    }
                    self.ordinary.retain(|(owner, _), _| owner != &address);
                }
                Undo::Touch { address } => {
                    duration_journal_event("restore_touch", address, &[], &[]);
                    let account = self
                        .accounts
                        .get_mut(&address)
                        .expect("touched account exists");
                    account.mod_count = account.mod_count.saturating_sub(1);
                    account.times_touched = account.times_touched.saturating_sub(1);
                }
                Undo::Nonce { address, previous } => {
                    duration_journal_event("restore_nonce", address, &[], &previous.to_bytes());
                    let account = self
                        .accounts
                        .get_mut(&address)
                        .expect("nonce account exists");
                    account.nonce = previous;
                    account.mod_count = account.mod_count.saturating_sub(1);
                }
                Undo::Balance { address, previous } => {
                    duration_journal_event(
                        "restore_balance",
                        address,
                        &[],
                        &duration_journal_signed(previous.value()),
                    );
                    let account = self
                        .accounts
                        .get_mut(&address)
                        .expect("balance account exists");
                    account.balance = previous;
                    account.mod_count = account.mod_count.saturating_sub(1);
                }
                Undo::Suicide {
                    address,
                    previous,
                    balance,
                } => {
                    let account = self
                        .accounts
                        .get_mut(&address)
                        .expect("suicide account exists");
                    duration_journal_event(
                        "restore_suicide",
                        address,
                        &[u8::from(previous)],
                        &duration_journal_signed(balance.value()),
                    );
                    account.suicided = previous;
                    account.balance = balance;
                    account.mod_count = account.mod_count.saturating_sub(1);
                }
                Undo::Code { address } => {
                    duration_journal_event("restore_code", address, &[], &[]);
                    let account = self
                        .accounts
                        .get_mut(&address)
                        .expect("code account exists");
                    account.code_hash = None;
                    account.code_size = 0;
                    account.code = None;
                    account.mod_count = account.mod_count.saturating_sub(1);
                }
                Undo::Storage {
                    address,
                    key,
                    previous,
                } => {
                    let key_bytes = key
                        .0
                        .iter()
                        .position(|byte| *byte != 0)
                        .map_or(&key.0[32..], |first| &key.0[first..]);
                    let previous_bytes = if previous.current == BigUint::default() {
                        Vec::new()
                    } else {
                        previous.current.to_bytes_be()
                    };
                    duration_journal_event("restore_storage", address, key_bytes, &previous_bytes);
                    // Go restores the value in StorageDirty, even when the
                    // first write was reverted. Emit it only if this account
                    // later flushes for some surviving mutation.
                    let mut previous = previous;
                    previous.dirty = true;
                    self.ordinary.insert((address, key), previous);
                    let account = self
                        .accounts
                        .get_mut(&address)
                        .expect("storage account exists");
                    account.mod_count = account.mod_count.saturating_sub(1);
                }
            }
        }
        for i in (state.logs_len..self.logs.len()).rev() {
            let log = &self.logs[i];
            duration_journal_event(
                "log_restore",
                log.address,
                &(i as u64).to_be_bytes(),
                &duration_journal_log(log),
            );
        }
        duration_journal_event(
            "refund_restore",
            [0; 20],
            &self.refund.to_be_bytes(),
            &state.refund.to_be_bytes(),
        );
        self.logs.truncate(state.logs_len);
        for invocation in &mut self.native_invocations[state.native_invocations_len..] {
            if invocation.disposition == ConsensusNativeDisposition::Normal {
                invocation.disposition = ConsensusNativeDisposition::OuterFrameReverted;
            }
        }
        self.refund = state.refund;
        let mut restored = (self.logs.len() as u64).to_be_bytes().to_vec();
        restored.extend_from_slice(&self.refund.to_be_bytes());
        duration_journal_event(
            "checkpoint_revert_end",
            [0; 20],
            &checkpoint.0.to_be_bytes(),
            &restored,
        );
        if self.checkpoints.is_empty() {
            self.undo.clear();
        }
        Ok(())
    }

    fn take_top(&mut self, checkpoint: JournalCheckpoint) -> Result<CheckpointState, JournalError> {
        if self
            .checkpoints
            .last()
            .is_none_or(|state| state.id != checkpoint)
        {
            return Err(JournalError::CheckpointOrder);
        }
        Ok(self.checkpoints.pop().expect("top checkpoint checked"))
    }
}
