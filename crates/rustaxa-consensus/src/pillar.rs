//! Pillar chain and vote decisions, storage and service tasks.
//!
//! The PBFT service owns the live pillar service. The pillar service restores
//! its anchor from storage, guards preparation tokens with the anchor
//! generation, and publishes updates after the required durable writes. The
//! application coordinates FinalChain reads and network effects.

pub mod chain;
pub mod chain_service;
pub mod vote_service;
pub mod votes;
