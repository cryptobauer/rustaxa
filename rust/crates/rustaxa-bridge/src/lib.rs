//! Native adapter for the C++ shims. CXX declarations define the handle,
//! callback, error and payload contracts. Adapters translate those values and
//! dispatch to the application, consensus and storage owners.

mod application_ffi;
#[path = "application_host_ffi.rs"]
mod application_host_bridge;
mod consensus_host_ports;
mod dag_transaction_service;
mod ffi;
#[cfg(feature = "production_integration_test")]
mod historical_fixture;
mod network;
mod network_ffi;
mod query;
mod storage_admin;

mod production_ffi;
