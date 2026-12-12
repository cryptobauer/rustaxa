//! Fixed-slot arena for bounded handoff pipelines.
//!
//! The arena stores generic values in preallocated slots and returns stable
//! handles that can be sent through an external queue. Producers reserve a slot,
//! write a value, and publish the returned [`SlotId`](crate::arena::SlotId).
//! Consumers borrow the value by handle and remove it when processing is
//! complete.
//!
//! [`SlotId`](crate::arena::SlotId) combines the arena id, slot index, and slot
//! generation. Slot indexes are local to one arena and may be reused after
//! removal, while the generation distinguishes stale handles from the value
//! currently occupying the same slot.

use anyhow::ensure;
use crossbeam_utils::CachePadded;
use std::ops::Deref;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};
use thiserror::Error;

/// Process-local counter used to assign each arena a distinct id.
static ARENA_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Maximum probes per reservation. The scan can miss a free slot.
const RESERVER_ATTEMPTS: u8 = 16;

/// Fixed-slot arena.
///
/// The arena owns values and returns [`SlotId`] handles for later lookup or
/// removal. Each handle contains the arena id, an arena-local slot index, and a
/// generation for stale-handle detection.
pub struct Arena<T> {
    /// Process-local id used to reject handles from another arena.
    id: usize,

    /// Hot reservation cursor isolated from unrelated arena fields.
    cursor: CachePadded<ArenaCursor>,

    /// Preallocated fixed-size slot storage.
    slots: CachePadded<Vec<SlotMeta>>,

    /// Stored value protected while a reader or remover holds the slot.
    data: CachePadded<Vec<Mutex<Option<T>>>>,
}

/// Producer reservation state used together on the hot reservation path.
struct ArenaCursor {
    /// Next candidate slot index for producer reservation.
    next: AtomicUsize,

    /// Mask used to wrap monotonically increasing slot positions.
    bitmask: usize,
}

impl<T> Arena<T> {
    /// Creates an empty arena with exactly `size` slots.
    ///
    /// The size must be a power of two so slot indexes can be selected from a
    /// wrapping forward scan.
    pub fn new(size: usize) -> Result<Self, anyhow::Error> {
        ensure!(size.is_power_of_two(), "arena size must be power of 2");
        let slots = (0..size).map(|_| SlotMeta::default()).collect();
        let data = (0..size).map(|_| Mutex::new(None)).collect();
        Ok(Arena {
            id: ARENA_COUNTER.fetch_add(1, Ordering::Relaxed),
            cursor: CachePadded::new(ArenaCursor {
                next: AtomicUsize::new(0),
                bitmask: size - 1,
            }),
            slots: CachePadded::new(slots),
            data: CachePadded::new(data),
        })
    }

    /// Reserves a free slot for value insertion.
    ///
    /// A reservation is producer-owned and is not visible to consumers until it
    /// is passed to [`Arena::insert`]. Returns [`TryReserveError::AttemptsExceeded`]
    /// when no probe succeeds, even if other slots are free.
    pub fn try_reserve(&self) -> Result<SlotReservationGuard<'_>, TryReserveError> {
        for _ in 0..RESERVER_ATTEMPTS {
            let next_free = self.cursor.next.fetch_add(1, Ordering::AcqRel) & self.cursor.bitmask;
            let slot = &self.slots[next_free];

            if slot
                .state
                .compare_exchange(
                    SlotState::Free.as_u8(),
                    SlotState::Reserved.as_u8(),
                    Ordering::Acquire,
                    Ordering::Relaxed,
                )
                .is_ok()
            {
                return Ok(SlotReservationGuard {
                    slot: Some(slot),
                    arena_id: self.id,
                    index: next_free,
                    generation: slot.generation.load(Ordering::Relaxed),
                });
            }
        }

        Err(TryReserveError::AttemptsExceeded {
            attempts: RESERVER_ATTEMPTS,
        })
    }

    /// Inserts a value into a previously reserved slot and returns its handle.
    ///
    /// The returned [`SlotId`] includes this arena's id, the slot index, and
    /// the slot generation. Reservations from another arena or from a slot that
    /// is no longer writable are rejected.
    pub fn insert(
        &self,
        mut reservation: SlotReservationGuard<'_>,
        data: T,
    ) -> Result<SlotId, InsertError> {
        if reservation.arena_id != self.id {
            return Err(InsertError::InvalidReservation);
        }

        let Some(slot) = self.slots.get(reservation.index) else {
            return Err(InsertError::InvalidReservation);
        };

        if slot.state.load(Ordering::Acquire) != SlotState::Reserved.as_u8()
            || slot.generation.load(Ordering::Acquire) != reservation.generation
        {
            return Err(InsertError::InvalidReservation);
        }

        *self.data[reservation.index]
            .lock()
            .map_err(|_| InsertError::Poisoned)? = Some(data);
        reservation.slot = None;
        slot.state
            .store(SlotState::Occupied.as_u8(), Ordering::Release);

        Ok(SlotId {
            arena_id: self.id,
            index: reservation.index,
            generation: reservation.generation,
        })
    }

    /// Removes a value from the arena and frees the slot for reuse.
    ///
    /// Returns [`BorrowError::Busy`] if another operation holds the slot lock.
    /// Returns [`BorrowError::StaleHandle`] if the handle no longer identifies
    /// an occupied slot in this arena.
    pub fn remove(&self, id: SlotId) -> Result<bool, BorrowError> {
        let slot = self.occupied_slot(id)?;
        let data = match self.data[id.index].try_lock() {
            Ok(data) => data,
            Err(TryLockError::WouldBlock) => return Err(BorrowError::Busy),
            Err(TryLockError::Poisoned(_)) => return Err(BorrowError::Poisoned),
        };

        self.retire_locked(slot, id, data)?;
        Ok(true)
    }

    /// Removes the value identified by `id`, waiting for the slot lock if needed.
    ///
    /// Drop any borrow guard held by the caller before calling this method.
    /// This method can clean up a slot after a reader panic. If another operation
    /// retires the slot first, it returns [`BorrowError::StaleHandle`].
    pub fn retire(&self, id: SlotId) -> Result<(), BorrowError> {
        let slot = self.occupied_slot(id)?;
        let data = self.data[id.index]
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.retire_locked(slot, id, data)
    }

    /// Clears the value and invalidates its handle while holding the slot lock.
    fn retire_locked(
        &self,
        slot: &SlotMeta,
        id: SlotId,
        mut data: MutexGuard<'_, Option<T>>,
    ) -> Result<(), BorrowError> {
        self.ensure_occupied_handle(slot, id)?;
        let value = data.take();
        self.data[id.index].clear_poison();
        slot.generation.fetch_add(1, Ordering::Relaxed);
        slot.state.store(SlotState::Free.as_u8(), Ordering::Release);
        drop(data);
        // A value destructor can call back into the arena.
        drop(value);
        Ok(())
    }

    /// Returns the value identified by `id`, if it is still present.
    ///
    /// A read guard holds the slot lock. Concurrent borrows and nonblocking
    /// removals return [`BorrowError::Busy`]. The generation is checked
    /// again after locking because another thread can reuse the slot.
    pub fn borrow(&self, id: SlotId) -> Result<SlotReadGuard<'_, T>, BorrowError> {
        let slot = self.occupied_slot(id)?;
        let data = match self.data[id.index].try_lock() {
            Ok(data) => data,
            Err(TryLockError::WouldBlock) => return Err(BorrowError::Busy),
            Err(TryLockError::Poisoned(_)) => return Err(BorrowError::Poisoned),
        };

        self.ensure_occupied_handle(slot, id)?;
        Ok(SlotReadGuard { data })
    }

    /// Returns the fixed slot capacity of the arena.
    pub fn size(&self) -> usize {
        self.slots.len()
    }

    /// Counts occupied slots and pending reservations.
    ///
    /// The count is exact when producers and consumers have stopped modifying
    /// this arena. Otherwise, each slot can reflect a different instant.
    #[cfg(feature = "inspect_slots")]
    pub fn slots_in_use(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| slot.state.load(Ordering::Acquire) != SlotState::Free.as_u8())
            .count()
    }

    /// Rejects invalid handles before attempting to lock their slot.
    fn occupied_slot(&self, id: SlotId) -> Result<&SlotMeta, BorrowError> {
        let slot = self
            .slots
            .get(id.index)
            .ok_or(BorrowError::InvalidHandle(id))?;
        self.ensure_occupied_handle(slot, id)?;
        Ok(slot)
    }

    /// Validates that `id` identifies the current occupied value in `slot`.
    fn ensure_occupied_handle(&self, slot: &SlotMeta, id: SlotId) -> Result<(), BorrowError> {
        if id.arena_id == self.id
            && slot.state.load(Ordering::Acquire) == SlotState::Occupied.as_u8()
            && slot.generation.load(Ordering::Relaxed) == id.generation
        {
            Ok(())
        } else {
            Err(BorrowError::StaleHandle(id))
        }
    }
}

/// Generation and lifecycle state for one arena slot.
struct SlotMeta {
    /// Generation incremented every time the slot is removed and freed.
    generation: AtomicUsize,

    /// Current [`SlotState`] encoded as `u8` for atomic transitions.
    state: AtomicU8,
}

impl Default for SlotMeta {
    fn default() -> Self {
        Self {
            generation: AtomicUsize::new(0),
            state: AtomicU8::new(SlotState::Free.as_u8()),
        }
    }
}

#[repr(u8)]
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum SlotState {
    /// Slot is available for a producer reservation.
    Free = 0,

    /// Slot has been reserved by a producer and is not visible to consumers.
    Reserved = 1,

    /// Slot contains a published value.
    Occupied = 2,
}

impl SlotState {
    /// Returns the byte representation stored in [`SlotMeta::state`].
    fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Arena handle assigned when a value is inserted.
///
/// A slot id identifies the owning arena plus the slot generation used for
/// stale-handle detection. The slot index can be reused after removal, so
/// lookups validate the whole handle before returning a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SlotId {
    /// Process-local id of the arena that owns the slot.
    arena_id: usize,

    /// Slot index inside the arena.
    index: usize,

    /// Slot generation used to reject stale handles after reuse.
    generation: usize,
}

impl Default for SlotId {
    /// Returns a handle outside the slot range of every arena.
    fn default() -> Self {
        Self {
            arena_id: 0,
            index: usize::MAX,
            generation: 0,
        }
    }
}

/// Read guard for a value borrowed from the arena.
///
/// The guard holds the slot mutex and prevents retirement until dropped.
pub struct SlotReadGuard<'a, T> {
    /// Locked value borrowed from the slot.
    data: MutexGuard<'a, Option<T>>,
}

impl<T> Deref for SlotReadGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        self.data.as_ref().expect("occupied slot must hold a value")
    }
}

/// Producer-owned reservation for an arena slot.
///
/// A reservation is created by [`Arena::try_reserve`] after the slot has moved
/// from free to reserved. Passing it to [`Arena::insert`] publishes the value
/// and returns a shareable [`SlotId`]. Dropping an unused reservation frees
/// its slot without publishing a value.
pub struct SlotReservationGuard<'a> {
    /// Slot to free if insertion does not use this reservation.
    slot: Option<&'a SlotMeta>,

    /// Process-local id of the arena that owns the reserved slot.
    arena_id: usize,

    /// Slot index reserved for one pending insertion.
    index: usize,

    /// Slot generation observed when the reservation was acquired.
    generation: usize,
}

impl Drop for SlotReservationGuard<'_> {
    fn drop(&mut self) {
        let Some(slot) = self.slot else {
            return;
        };
        if slot.generation.load(Ordering::Relaxed) == self.generation {
            debug_assert_eq!(
                slot.state.load(Ordering::Relaxed),
                SlotState::Reserved.as_u8()
            );
            slot.state.store(SlotState::Free.as_u8(), Ordering::Release);
        }
    }
}

/// Error returned when a slot handle cannot be borrowed or removed.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorrowError {
    /// The slot is currently locked by another reader or remover.
    #[error("Slot is already borrowed")]
    Busy,

    /// The supplied handle does not match the value currently stored in the slot.
    ///
    /// This covers stale generations and handles from another arena that happen
    /// to reference an in-range slot index.
    #[error("slot handle mismatch with current handle: {0:?}")]
    StaleHandle(SlotId),

    /// The supplied handle references a slot index outside this arena.
    #[error("slot handle is outside this arena: {0:?}")]
    InvalidHandle(SlotId),

    /// The slot mutex was poisoned by a panic while locked.
    #[error("slot mutex is poisoned")]
    Poisoned,
}

/// Error returned when a reserved slot cannot be filled.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertError {
    /// The reservation does not belong to this arena or no longer matches the slot state.
    #[error("Reservation does not match a writable slot")]
    InvalidReservation,

    /// The slot mutex was poisoned by a panic while locked.
    #[error("slot mutex is poisoned")]
    Poisoned,
}

/// Error returned when a slot cannot be reserved.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum TryReserveError {
    /// The bounded reservation scan did not find a free slot.
    #[error("reservation scan exceeded {attempts} attempts")]
    AttemptsExceeded {
        /// Number of slots probed before giving up.
        attempts: u8,
    },
}

#[cfg(test)]
mod tests;
