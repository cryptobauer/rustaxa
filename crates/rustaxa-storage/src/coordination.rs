//! Shared exclusion for storage writes. This does not grant execution authority.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

mod application;
pub(crate) use application::ApplicationOwnerKey;
pub use application::{ApplicationReadScope, ApplicationWaitCallbackScope, OwnedEffectScope};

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
}

impl StorageCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enters a mutation before its first effect. Nested scopes retain the same
    /// generation. A failed write still invalidates the previous generation.
    pub fn begin_mutation(&self) -> Result<StorageMutationGuard<'_>, StorageCoordinationError> {
        self.ensure_not_waiting()?;
        self.mutation_attempts
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                Some(value.saturating_add(1))
            })
            .expect("storage mutation attempt update cannot fail");
        let guard = self.state.lock();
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
            if state.mutation_depth == 0 {
                state.generation = state
                    .generation
                    .checked_add(1)
                    .ok_or(StorageCoordinationError::GenerationExhausted)?;
            }
            state.mutation_depth = depth;
        }
        Ok(StorageMutationGuard { guard })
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
    guard: ReentrantMutexGuard<'a, RefCell<State>>,
}

impl StorageMutationGuard<'_> {
    pub(crate) fn generation(&self) -> u64 {
        self.guard.borrow().generation
    }
}

impl Drop for StorageMutationGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.guard.borrow_mut();
        state.mutation_depth = state
            .mutation_depth
            .checked_sub(1)
            .expect("storage mutation guard owns a depth entry");
    }
}

#[derive(Debug)]
pub(crate) struct StorageObservationGuard<'a> {
    _guard: ReentrantMutexGuard<'a, RefCell<State>>,
}

#[cfg(test)]
mod tests;
