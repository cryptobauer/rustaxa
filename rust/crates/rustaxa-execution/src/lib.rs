//! Rust execution computation and consensus validation adapters.
//!
//! Probe capabilities cannot commit or publish either state store.

pub mod fixtures;
pub mod native;
/// Compatibility path for the detached period execution fixtures.
#[deprecated(note = "use rustaxa_execution::fixtures for detached period tests")]
pub use fixtures as period_probe;

mod result_codec;

mod period_kernel;
mod production_dag_gas;
mod production_transition;
pub use production_transition::{
    PreparedProductionTransition, PreparedVerifiedProductionTransition,
    ProductionTransitionHardError,
};

pub mod production_owner;
pub use production_owner::{
    ProductionAdminClient, ProductionApplication, ProductionBootstrapConfig,
    ProductionNetworkClient, ProductionQueryClient,
};
