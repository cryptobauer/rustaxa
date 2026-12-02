//! Consensus packet routing and network effects.
//!
//! The application facade binds packet operations to the live consensus
//! services. The network service decodes packets, applies routing policy, and
//! queues effects for the host transport. Protocol services retain admission
//! and persistence authority.

pub mod application;
pub mod service;
pub mod vote_ingress;
