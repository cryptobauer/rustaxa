//! Ordered period execution and application services for the native node.
//! The production owner binds consensus, EVM execution and paired storage,
//! then provides admission, queries, publication and recovery. Test probes can
//! compute candidate results without publishing them.
//!
//! Block execution reads settled writes before the pinned predecessor. The
//! concrete writer derives the checkpoint root from the accumulated changes.
//! Dropping a [`PreparedProductionTransition`] discards proposed state changes.
//! Its next identity describes the proposed state. The committed head is unchanged.
//! Publication rechecks the certificate and predecessor even for a
//! [`PreparedVerifiedProductionTransition`]. Candidate validation treats
//! [`ProductionTransitionHardError`] as a deterministic rejection.

#[cfg(test)]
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
