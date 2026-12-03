//! Wire services for the native application and network owners.

#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

pub mod dashboard_service;
pub mod graphql;
pub mod graphql_service;
pub mod graphql_ws;
pub mod http;
pub mod metrics;
pub mod metrics_service;
pub mod network_status;
pub(crate) mod receipt;
pub mod rpc;
pub mod rpc_http;
pub mod rpc_service;
pub mod websocket;

#[cfg(test)]
mod test_events;
