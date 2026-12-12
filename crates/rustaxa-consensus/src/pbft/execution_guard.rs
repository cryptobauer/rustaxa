//! Checks candidate execution for an offline owner. Each admission belongs to one guard,
//! schedule, period and signed block.

use rustaxa_types::keccak256;
use std::sync::Arc;

use anyhow::{Result, ensure};
use ethereum_types::H256;
use rustaxa_types::FinalChainBlockNumber;

use crate::consensus_application_runtime::ConsensusExecutionPort;
use crate::pbft::execution_validation::{
    PbftExecutionHardError, PbftExecutionRequest, PbftExecutionSchedule, PbftExecutionUnavailable,
    PbftExecutionValidation, ValidatedPbftExecution,
};

/// Authenticate the request and its inputs against one generation of owner state.
pub trait PbftExecutionContextSource {
    fn acquire_pbft_execution_request(
        &self,
        _period: FinalChainBlockNumber,
        _block_rlp: &[u8],
    ) -> Result<PbftExecutionRequestAcquisition> {
        Ok(PbftExecutionRequestAcquisition::Unavailable(
            PbftExecutionUnavailable::ExecutorUnavailable,
        ))
    }

    /// Return the reason if the request no longer matches the current execution context.
    fn recheck_pbft_execution_context(
        &self,
        _request: &PbftExecutionRequest,
    ) -> Result<Option<PbftExecutionUnavailable>> {
        Ok(Some(PbftExecutionUnavailable::ExecutorUnavailable))
    }
}

#[derive(Clone, Debug)]
pub enum PbftExecutionRequestAcquisition {
    Ready(Arc<PbftExecutionRequest>),
    Unavailable(PbftExecutionUnavailable),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PbftExecutionRefusal {
    Invalid {
        transaction_position: u64,
        native_sequence: Option<u64>,
        cause: PbftExecutionHardError,
    },
    Unavailable(PbftExecutionUnavailable),
}

/// Only the issuing guard can confirm this admission before a vote.
#[derive(Clone, Debug)]
pub struct PbftExecutionAdmission {
    issuer: Arc<()>,
    schedule_digest: [u8; 32],
    period: FinalChainBlockNumber,
    block_rlp: Vec<u8>,
    inner: AdmissionKind,
}

#[derive(Clone, Debug)]
enum AdmissionKind {
    Historical,
    Validated(ValidatedPbftExecution),
}

impl PbftExecutionAdmission {
    /// Historical admissions have no execution request.
    pub fn request(&self) -> Option<&Arc<PbftExecutionRequest>> {
        match &self.inner {
            AdmissionKind::Historical => None,
            AdmissionKind::Validated(validated) => Some(validated.request()),
        }
    }
}

/// The same owner must supply the execution inputs and validate the request.
pub trait PbftExecutionOwner: PbftExecutionContextSource + ConsensusExecutionPort {}
impl<T: PbftExecutionContextSource + ConsensusExecutionPort> PbftExecutionOwner for T {}

pub struct PbftExecutionGuard {
    issuer: Arc<()>,
    schedule: PbftExecutionSchedule,
    source: Arc<dyn PbftExecutionOwner + Send + Sync>,
}

impl PbftExecutionGuard {
    /// Isolated use only. The same trusted owner supplies schedule enrollment,
    /// exact context acquisition and execution. This does not read a live store.
    pub fn for_offline_owner(
        schedule: PbftExecutionSchedule,
        enrolled: Option<[u8; 32]>,
        source: Arc<dyn PbftExecutionOwner + Send + Sync>,
    ) -> Result<Self> {
        schedule.verify_enrollment(enrolled)?;
        Ok(Self {
            issuer: Arc::new(()),
            schedule,
            source,
        })
    }

    pub fn requires_validation(&self, period: FinalChainBlockNumber) -> bool {
        self.schedule.requires_validation(period)
    }

    /// Before activation the schedule permits historical admission. From activation
    /// onward, check the execution context before and after validation. Invalid execution
    /// and unavailable inputs are refusals. Mismatched requests or reports are errors.
    pub fn require(
        &self,
        period: FinalChainBlockNumber,
        block_rlp: &[u8],
    ) -> Result<std::result::Result<PbftExecutionAdmission, PbftExecutionRefusal>> {
        let admission = |inner| PbftExecutionAdmission {
            issuer: Arc::clone(&self.issuer),
            schedule_digest: self.schedule.digest(),
            period,
            block_rlp: block_rlp.to_vec(),
            inner,
        };
        if !self.schedule.requires_validation(period) {
            return Ok(Ok(admission(AdmissionKind::Historical)));
        }
        let request = match self
            .source
            .acquire_pbft_execution_request(period, block_rlp)?
        {
            PbftExecutionRequestAcquisition::Ready(request) => request,
            PbftExecutionRequestAcquisition::Unavailable(reason) => {
                return Ok(Err(PbftExecutionRefusal::Unavailable(reason)));
            }
        };
        ensure!(
            request.context().facts().schedule == self.schedule
                && request.context().facts().period == period
                && request.snapshot().block_rlp() == block_rlp,
            "PBFT_EXECUTION_ACQUIRED_REQUEST_MISMATCH"
        );
        if let Some(reason) = self.source.recheck_pbft_execution_context(&request)? {
            return Ok(Err(PbftExecutionRefusal::Unavailable(reason)));
        }
        let report = self.source.validate_pbft_execution(&request)?;
        if let Some(reason) = self.source.recheck_pbft_execution_context(&request)? {
            return Ok(Err(PbftExecutionRefusal::Unavailable(reason)));
        }
        match &report {
            PbftExecutionValidation::Invalid {
                request_digest,
                transaction_position,
                native_sequence,
                cause,
            } => {
                ensure!(
                    *request_digest == request.digest(),
                    "PBFT_EXECUTION_REPORT_BINDING_MISMATCH"
                );
                return Ok(Err(PbftExecutionRefusal::Invalid {
                    transaction_position: *transaction_position,
                    native_sequence: *native_sequence,
                    cause: cause.clone(),
                }));
            }
            PbftExecutionValidation::Unavailable {
                request_digest,
                reason,
            } => {
                ensure!(
                    *request_digest == request.digest(),
                    "PBFT_EXECUTION_REPORT_BINDING_MISMATCH"
                );
                return Ok(Err(PbftExecutionRefusal::Unavailable(reason.clone())));
            }
            PbftExecutionValidation::Valid { .. } => {}
        }
        let validated = ValidatedPbftExecution::from_report(request.clone(), report)?
            .expect("a Valid report must produce validated evidence");
        if let Some(reason) = self.source.recheck_pbft_execution_context(&request)? {
            return Ok(Err(PbftExecutionRefusal::Unavailable(reason)));
        }
        Ok(Ok(admission(AdmissionKind::Validated(validated))))
    }

    /// Check immediately before voting. A successful check does not reserve owner state.
    pub fn check_vote(
        &self,
        admission: &PbftExecutionAdmission,
        period: FinalChainBlockNumber,
        block_hash: H256,
    ) -> Result<std::result::Result<(), PbftExecutionRefusal>> {
        ensure!(
            Arc::ptr_eq(&admission.issuer, &self.issuer),
            "PBFT_EXECUTION_ADMISSION_ISSUER_MISMATCH"
        );
        ensure!(
            admission.schedule_digest == self.schedule.digest() && admission.period == period,
            "PBFT_EXECUTION_ADMISSION_SCHEDULE_MISMATCH"
        );
        ensure!(
            keccak256(&admission.block_rlp) == block_hash,
            "PBFT_EXECUTION_ADMISSION_BLOCK_MISMATCH"
        );
        match &admission.inner {
            AdmissionKind::Historical => {
                ensure!(
                    !self.schedule.requires_validation(period),
                    "PBFT_EXECUTION_HISTORICAL_BYPASS_REFUSED"
                );
            }
            AdmissionKind::Validated(validated) => {
                if let Some(reason) = self
                    .source
                    .recheck_pbft_execution_context(validated.request())?
                {
                    return Ok(Err(PbftExecutionRefusal::Unavailable(reason)));
                }
            }
        }
        Ok(Ok(()))
    }
}

/// Transaction admission cannot authorize certificate-dependent rewards or
/// primary writes. No successful constructor exists before owner reservation.
#[derive(Debug)]
pub struct CertifiedPbftExecutionPreflight {
    _private: (),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CertifiedPbftTransitionValidation {
    Unavailable(PbftExecutionUnavailable),
}

#[cfg(test)]
pub(crate) mod tests;
