//! Shared exclusion for storage writes. This does not grant execution authority.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

mod application;
mod signals;

pub(crate) use application::ApplicationOwnerKey;
pub use application::{ApplicationReadScope, ApplicationWaitCallbackScope, OwnedEffectScope};
use rustaxa_types::validator_signals::rpc::GateClass;
use signals::{GateHold, GateSignals};

use parking_lot::{ReentrantMutex, ReentrantMutexGuard};

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StorageCoordinationError {
    #[error("storage mutation attempted during a reserved read")]
    MutationDuringRead,
    #[error("application mutation or reentry attempted during process wait")]
    WaitCallbackActive,
    #[error("storage mutation generation exhausted")]
    GenerationExhausted,
    #[error("storage mutation depth exhausted")]
    DepthExhausted,
    #[error("storage read reservation unavailable")]
    ReadUnavailable,
    #[error("application owner is already bound")]
    ApplicationOwnerAlreadyBound,
    #[error("application owner is foreign")]
    ForeignApplicationOwner,
    #[error("application state needs recovery")]
    ApplicationPoisoned,
}

#[derive(Debug, Default)]
struct State {
    generation: u64,
    mutation_depth: usize,
    reserved_read: bool,
    application_owner: Option<Weak<()>>,
    application_phase: Option<application::ApplicationPhase>,
    application_poisoned: bool,
}

/// Coordinates mutations that share one production storage backend.
///
/// This is one storage boundary. A production execution owner must also enroll
/// complete native and concrete operations before it can reserve that state.
#[derive(Debug, Default)]
pub struct StorageCoordinator {
    state: ReentrantMutex<RefCell<State>>,
    mutation_attempts: AtomicU64,
    identity: Arc<()>,
    gate_signals: GateSignals,
}

impl StorageCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enters a mutation before its first effect. Nested scopes retain the same
    /// generation. A failed write still invalidates the previous generation.
    pub fn begin_mutation(&self) -> Result<StorageMutationGuard<'_>, StorageCoordinationError> {
        self.begin_mutation_with_class(None)
    }

    pub(crate) fn begin_mutation_with_class(
        &self,
        class: Option<GateClass>,
    ) -> Result<StorageMutationGuard<'_>, StorageCoordinationError> {
        let attempt = class.and_then(|class| self.gate_signals.attempt(class));
        let result = self.enter_mutation();
        match result {
            Ok((guard, outer)) => {
                let signal =
                    attempt.and_then(|attempt| attempt.acquired(std::time::Instant::now(), outer));
                Ok(StorageMutationGuard {
                    guard: Some(guard),
                    signal,
                })
            }
            Err(error) => {
                if let Some(attempt) = attempt {
                    attempt.failed(error);
                }
                Err(error)
            }
        }
    }

    fn enter_mutation(
        &self,
    ) -> Result<(ReentrantMutexGuard<'_, RefCell<State>>, bool), StorageCoordinationError> {
        self.ensure_not_waiting()?;
        self.mutation_attempts
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                Some(value.saturating_add(1))
            })
            .expect("storage mutation attempt update cannot fail");
        let guard = self.state.lock();
        let outer;
        {
            let mut state = guard.borrow_mut();
            if state.application_poisoned {
                return Err(StorageCoordinationError::ApplicationPoisoned);
            }
            if state.reserved_read {
                return Err(StorageCoordinationError::MutationDuringRead);
            }
            let depth = state
                .mutation_depth
                .checked_add(1)
                .ok_or(StorageCoordinationError::DepthExhausted)?;
            outer = state.mutation_depth == 0;
            if outer {
                state.generation = state
                    .generation
                    .checked_add(1)
                    .ok_or(StorageCoordinationError::GenerationExhausted)?;
            }
            state.mutation_depth = depth;
        }
        Ok((guard, outer))
    }

    /// Acquires the coordinator before an existing storage serialization lock.
    /// It permits reads under a reservation and cannot permit a reserved write.
    pub(crate) fn observe(&self) -> StorageObservationGuard<'_> {
        StorageObservationGuard {
            _guard: self.state.lock(),
        }
    }

    pub fn generation(&self) -> u64 {
        self.state.lock().borrow().generation
    }

    pub fn mutation_attempts(&self) -> u64 {
        self.mutation_attempts.load(Ordering::Relaxed)
    }
}

/// Retains one mutation scope. It cannot move to another thread.
///
/// ```compile_fail
/// use rustaxa_storage::StorageCoordinator;
/// let owner = StorageCoordinator::new();
/// let guard = owner.begin_mutation().unwrap();
/// std::thread::scope(|scope| { scope.spawn(move || drop(guard)); });
/// ```
#[derive(Debug)]
pub struct StorageMutationGuard<'a> {
    guard: Option<ReentrantMutexGuard<'a, RefCell<State>>>,
    signal: Option<GateHold<'a>>,
}

impl StorageMutationGuard<'_> {
    pub(crate) fn generation(&self) -> u64 {
        self.guard
            .as_ref()
            .expect("mutation owns the gate")
            .borrow()
            .generation
    }
}

impl Drop for StorageMutationGuard<'_> {
    fn drop(&mut self) {
        let guard = self.guard.take().expect("mutation owns the gate");
        {
            let mut state = guard.borrow_mut();
            state.mutation_depth = state
                .mutation_depth
                .checked_sub(1)
                .expect("storage mutation guard owns a depth entry");
        }
        release_gate(guard, self.signal.take());
    }
}

fn release_gate(guard: ReentrantMutexGuard<'_, RefCell<State>>, signal: Option<GateHold<'_>>) {
    if let Some(signal) = &signal {
        signal.before_release();
    }
    drop(guard);
    if let Some(signal) = signal {
        signal.released();
    }
}

#[derive(Debug)]
pub(crate) struct StorageObservationGuard<'a> {
    _guard: ReentrantMutexGuard<'a, RefCell<State>>,
}

#[cfg(test)]
mod tests;
