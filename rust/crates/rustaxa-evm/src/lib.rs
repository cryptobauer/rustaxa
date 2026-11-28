//! Taraxa EVM execution backend.
//!
//! The execution crate uses the interpreter, journal and transaction rules for
//! ordered period execution, gas estimation and simulation.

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
pub mod revert;
pub mod simulation;
pub mod stateless;
pub mod structured_trace;
pub mod trace;
pub mod trace_runner;
