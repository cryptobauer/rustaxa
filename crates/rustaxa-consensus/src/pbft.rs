//! PBFT round decisions, chain state, sync and finalization.
//!
//! The PBFT service restores and coordinates the live manager, chain, vote,
//! slashing and pillar owners. Each service keeps its own lock. The planners
//! return decisions for the service to apply in its existing storage and
//! publication order. The application coordinates FinalChain execution and
//! the transport port sends network effects.

pub mod application_finalization;
pub mod chain;
pub mod execution_guard;
pub(crate) mod execution_inputs;
pub mod execution_validation;
pub mod finalization;
pub mod leader_selection;
pub mod manager;
mod period_cleanup;
pub mod period_data_queue;
pub mod proposed_blocks;
pub mod readiness;
pub mod reward_votes;
pub mod service;
pub mod sync;
pub mod vote_progress;

/// Deterministic PBFT vote generation, inspection and validation.
pub use rustaxa_pbft_voting as voting;
