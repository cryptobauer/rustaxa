//! Application-root construction and operation-shaped DAG/transaction bridge leaves.

use crate::ffi::rustaxa_ffi::*;
use anyhow::Result;
#[cfg(feature = "production_integration_test")]
use rustaxa_consensus::ConsensusApplication;

/// Opaque CXX lifetime receiver for one fully restored native application.
/// No native manager or service handle is constructible or retrievable from CXX.
pub struct BridgeConsensusApplication(pub(crate) ApplicationBackend);

pub(crate) enum ApplicationBackend {
    #[cfg(feature = "production_integration_test")]
    Historical(ConsensusApplication),
    Production(rustaxa_execution::ProductionApplication),
}

impl ApplicationBackend {
    #[cfg(feature = "production_integration_test")]
    pub(crate) fn historical(&self) -> Result<&ConsensusApplication> {
        match self {
            Self::Historical(application) => Ok(application),
            Self::Production(_) => anyhow::bail!("PRODUCTION_LEGACY_OPERATION_UNAVAILABLE"),
        }
    }

    /// Borrows the production owner or rejects a historical fixture root.
    pub(crate) fn production(&self) -> Result<&rustaxa_execution::ProductionApplication> {
        match self {
            Self::Production(application) => Ok(application),
            #[cfg(feature = "production_integration_test")]
            Self::Historical(_) => anyhow::bail!("PRODUCTION_APPLICATION_REQUIRED"),
        }
    }
}

pub(crate) fn public_transaction_report_to_ffi(
    report: rustaxa_consensus::PublicTransactionSubmissionReport,
) -> PublicTransactionSubmissionReport {
    PublicTransactionSubmissionReport {
        transaction_hash: report.transaction_hash.into(),
        accepted: report.accepted,
        message: report.message,
        transaction_observed: report.transaction_observed,
    }
}

/// Submits one canonical signed transaction through the native application root.
pub fn consensus_application_submit_transaction(
    application: &BridgeConsensusApplication,
    transaction_rlp: Vec<u8>,
) -> Result<PublicTransactionSubmissionReport> {
    let report = match &application.0 {
        #[cfg(feature = "production_integration_test")]
        ApplicationBackend::Historical(owner) => {
            owner.submit_public_transaction_from_native_state(transaction_rlp)?
        }
        ApplicationBackend::Production(owner) => {
            owner.submit_public_transaction_from_native_state(transaction_rlp)?
        }
    };
    Ok(public_transaction_report_to_ffi(report))
}

#[cfg(feature = "production_integration_test")]
pub fn create_consensus_application(
    config: ConsensusApplicationBootstrapConfig,
    maximum_transaction_gas: u64,
) -> Result<Box<BridgeConsensusApplication>> {
    let root = rustaxa_consensus::production_bootstrap::application_bootstrap_from_bridge(
        config,
        maximum_transaction_gas,
    )?
    .bootstrap()?;
    Ok(Box::new(BridgeConsensusApplication(
        ApplicationBackend::Historical(root),
    )))
}
