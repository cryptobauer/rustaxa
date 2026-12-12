//! Fixed-slot storage for Rustaxa handoff queues. Reservations use a bounded
//! scan, so an attempt can fail while free slots remain. Dropping an unused
//! reservation releases the slot. After insertion the consumer must remove
//! or retire the value to free its slot.

/// Generic arena and arena-owned slot handle types.
pub mod arena;
