//! Signed UDP discovery, authenticated RLPx sessions and tarcap transport.
//! The socket host schedules owned packets and writes responses. The caller
//! checks the session before dispatch and handles consensus admission.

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
