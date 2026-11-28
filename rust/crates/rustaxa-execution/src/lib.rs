//! Ordered period execution and application services for the native node.
//! The production owner binds consensus, EVM execution and paired storage,
//! then provides admission, queries, publication and recovery. Test probes can
//! compute candidate results without publishing them.

#[cfg(any(test, feature = "production_integration_test"))]
pub mod fixtures;
pub mod native;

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
