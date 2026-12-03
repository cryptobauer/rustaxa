//! Rust network ingress components for Taraxa.
//!
//! The crate provides packet metadata, peer/session tracking, bounded ingress
//! queueing, and event types used while the Rust network rewrite is wired into
//! the existing node.

#![warn(missing_docs)]

/// Signed UDP peer discovery and chain isolation.
pub mod discovery;
/// Network event types shared between pipeline stages.
pub mod events;
/// TCP listener and bounded session scheduling for the native network host.
pub mod host;
/// Packet metadata and payload storage.
pub mod packet;
/// Peer registry and session tracking.
pub mod peers;
/// Packet measurements for local operator displays.
pub mod telemetry;
/// Authenticated TCP sessions and tarcap framing.
pub mod transport;
