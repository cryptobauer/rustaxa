//! Transaction pool state, proposal packing, and durable lookup.
//!
//! The manager tracks queue state and transaction sidecars. Packing selects
//! proposal candidates, and storage resolves durable transaction payloads.
//! The service coordinates the pool under its own lock. The
//! DAG and transaction coordinator handles operations that also need the DAG
//! or sortition state.

pub(crate) mod admission;
pub mod manager;
pub mod packing;
pub mod queue;
pub mod service;
pub mod storage;
