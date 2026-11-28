//! Taraxa concrete execution backend under implementation.
//!
//! FinalChain owns ordered inputs, native business kernels and publication.
//! This crate will own envelope, interpreter, frame and journal mechanics;
//! storage implements the shared concrete read ports. No production crate
//! depends on this crate. Integration is selectable only by isolated tests
//! until a separately authorized and validated routing change.

pub mod bls;
mod borrowed_memory;
mod committed_reader;
pub mod contracts;
pub mod curve_precompiles;
pub mod driver;
pub mod envelope;
pub mod estimate;
pub mod falcon;
pub mod frame;
pub mod host;
pub mod input;
pub mod journal;
pub mod modexp;
pub mod native;
mod openethereum_trace;
pub mod p256;
pub mod profile;
pub mod query_policy;
pub mod revert;
pub mod simulation;
pub mod stateless;
pub mod structured_trace;
pub mod trace;
pub mod trace_runner;
