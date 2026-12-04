//! Journal lifecycle evidence and receipt validation.

use super::{ExecutionJournal, JournalAddress, JournalError};
use crate::contracts::ConsensusNativeObservation;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
use std::collections::{BTreeMap, BTreeSet};

/// One journal-owned lifecycle fact. Event positions identify frames and creations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JournalLifecycleEvent {
    /// A new checkpoint was opened.
    FrameOpened { parent: Option<usize> },
    /// An absent account was created in the current frame, if any.
    AccountCreated {
        address: JournalAddress,
        frame: Option<usize>,
        saved_absent: bool,
    },
    /// Native preparation and application have started.
    NativeStarted {
        id: crate::contracts::NativeInvocationId,
    },
    /// A completed native observation was retained.
    NativeObserved {
        id: crate::contracts::NativeInvocationId,
    },
    /// A retained 32-byte storage value changed in the calling frame.
    NativeInputChanged {
        source: crate::contracts::NativeInvocationId,
        address: JournalAddress,
        key: rustaxa_types::concrete_state::ConcreteStorageKey,
        previous: [u8; 32],
        value: [u8; 32],
    },
    /// All frame checkpoints were closed at transaction settlement.
    TransactionEnd { observations: usize },
    /// Creation was undone and its raw overlay was cleared.
    AccountReset {
        address: JournalAddress,
        creation: usize,
        rollback_frame: usize,
    },
}

/// Process-local identity for one receipt-producing execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JournalReceiptToken(u64);

static NEXT_RECEIPT_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Journal-owned lifecycle evidence.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JournalLifecycleReceipt {
    token: JournalReceiptToken,
    events: Vec<JournalLifecycleEvent>,
}

/// Checks the token saved before execution against a sealed receipt.
pub fn validate_lifecycle_receipt_token(
    expected: JournalReceiptToken,
    receipt: &JournalLifecycleReceipt,
) -> Result<(), JournalError> {
    if receipt.token != expected {
        return Err(JournalError::InvalidLifecycleReceipt);
    }
    Ok(())
}

impl JournalLifecycleReceipt {
    /// Returns the immutable execution token.
    pub fn token(&self) -> JournalReceiptToken {
        self.token
    }

    /// Returns the process-local receipt identity.
    pub fn token_value(&self) -> u64 {
        self.token.0
    }

    /// Returns the immutable event stream.
    pub fn events(&self) -> &[JournalLifecycleEvent] {
        &self.events
    }
    pub(super) fn seal(
        token: JournalReceiptToken,
        events: Vec<JournalLifecycleEvent>,
        observations: &[ConsensusNativeObservation],
    ) -> Result<Self, JournalError> {
        let mut frames = BTreeMap::new();
        let mut creations = BTreeMap::new();
        let mut consumed = BTreeSet::new();
        let mut active = None;
        let mut seen = 0usize;
        let mut last_id = None;
        let mut ended = false;
        for (ordinal, event) in events.iter().enumerate() {
            if ended {
                return Err(JournalError::InvalidLifecycleReceipt);
            }
            match event {
                JournalLifecycleEvent::FrameOpened { parent } => {
                    if active.is_some() {
                        return Err(JournalError::InvalidLifecycleReceipt);
                    }
                    if parent.is_some_and(|id| !frames.contains_key(&id)) {
                        return Err(JournalError::InvalidLifecycleReceipt);
                    }
                    frames.insert(ordinal, *parent);
                }
                JournalLifecycleEvent::NativeInputChanged {
                    source,
                    previous,
                    value,
                    ..
                } => {
                    if active.is_some()
                        || previous == value
                        || observations[..seen]
                            .binary_search_by_key(source, |call| call.invocation.id)
                            .is_err()
                    {
                        return Err(JournalError::InvalidLifecycleReceipt);
                    }
                }
                JournalLifecycleEvent::AccountCreated {
                    address,
                    frame,
                    saved_absent,
                } => {
                    if !saved_absent || frame.is_some_and(|id| !frames.contains_key(&id)) {
                        return Err(JournalError::InvalidLifecycleReceipt);
                    }
                    creations.insert(ordinal, (*address, *frame));
                }
                JournalLifecycleEvent::AccountReset {
                    address,
                    creation,
                    rollback_frame,
                } => {
                    if active.is_some() || !consumed.insert(*creation) {
                        return Err(JournalError::InvalidLifecycleReceipt);
                    }
                    let Some((owner, mut frame)) = creations.get(creation).copied() else {
                        return Err(JournalError::InvalidLifecycleReceipt);
                    };
                    if owner != *address || !frames.contains_key(rollback_frame) {
                        return Err(JournalError::InvalidLifecycleReceipt);
                    }
                    while let Some(id) = frame {
                        if id == *rollback_frame {
                            break;
                        }
                        frame = frames.get(&id).copied().flatten();
                    }
                    if frame != Some(*rollback_frame) {
                        return Err(JournalError::InvalidLifecycleReceipt);
                    }
                }
                JournalLifecycleEvent::NativeStarted { id } => {
                    if active.is_some() || last_id.is_some_and(|previous| previous >= *id) {
                        return Err(JournalError::InvalidLifecycleReceipt);
                    }
                    active = Some(*id);
                }
                JournalLifecycleEvent::NativeObserved { id } => {
                    if active.take() != Some(*id)
                        || observations
                            .get(seen)
                            .is_none_or(|o| o.invocation.id != *id)
                    {
                        return Err(JournalError::InvalidLifecycleReceipt);
                    }
                    seen += 1;
                    last_id = Some(*id);
                }
                JournalLifecycleEvent::TransactionEnd {
                    observations: count,
                } => {
                    if active.is_some()
                        || *count != seen
                        || seen != observations.len()
                        || ordinal + 1 != events.len()
                    {
                        return Err(JournalError::InvalidLifecycleReceipt);
                    }
                    ended = true;
                }
            }
        }
        if !ended {
            return Err(JournalError::InvalidLifecycleReceipt);
        }
        Ok(Self { token, events })
    }
}

impl<R: ConcreteExecutionRead> ExecutionJournal<R> {
    /// Starts receipt capture and returns the expected identity before execution.
    pub fn begin_lifecycle_receipt(&mut self) -> Result<JournalReceiptToken, JournalError> {
        if self.lifecycle_token.is_some() || !self.lifecycle_events.is_empty() {
            return Err(JournalError::InvalidLifecycleReceipt);
        }
        let value = NEXT_RECEIPT_TOKEN
            .try_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |value| value.checked_add(1),
            )
            .map_err(|_| JournalError::InvalidLifecycleReceipt)?;
        let token = JournalReceiptToken(value);
        self.lifecycle_token = Some(token);
        Ok(token)
    }

    /// Retains one validated native fact before its caller settles the frame.
    /// Only the consensus adapter can append; stateless helpers have no access.
    pub(crate) fn begin_native_invocation(&mut self, id: crate::contracts::NativeInvocationId) {
        self.record_input_changes();
        self.lifecycle_events
            .push(JournalLifecycleEvent::NativeStarted { id });
    }

    pub(crate) fn record_native_invocation(&mut self, observation: ConsensusNativeObservation) {
        self.lifecycle_events
            .push(JournalLifecycleEvent::NativeObserved {
                id: observation.invocation.id,
            });
        self.native_invocations.push(observation);
    }
}
