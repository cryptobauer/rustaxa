//! Checks that a stale request or mismatched candidate cannot authorize a vote.

use super::*;
use crate::pbft::execution_validation::fixtures::{context, empty_request};
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) struct Owner {
    pub request: Arc<PbftExecutionRequest>,
    pub mode: u8,
    pub executions: AtomicUsize,
    pub checks: AtomicUsize,
    pub stale_after: usize,
}
impl Owner {
    pub(crate) fn new(mode: u8, stale_after: usize) -> Arc<Self> {
        Arc::new(Self {
            request: empty_request(),
            mode,
            executions: AtomicUsize::new(0),
            checks: AtomicUsize::new(0),
            stale_after,
        })
    }
    pub(crate) fn guard(self: &Arc<Self>) -> Arc<PbftExecutionGuard> {
        let schedule = self.request.context().facts().schedule.clone();
        Arc::new(
            PbftExecutionGuard::for_offline_owner(
                schedule.clone(),
                Some(schedule.digest()),
                self.clone(),
            )
            .unwrap(),
        )
    }
}
impl PbftExecutionContextSource for Owner {
    fn acquire_pbft_execution_request(
        &self,
        _: FinalChainBlockNumber,
        _: &[u8],
    ) -> Result<PbftExecutionRequestAcquisition> {
        Ok(PbftExecutionRequestAcquisition::Ready(self.request.clone()))
    }
    fn recheck_pbft_execution_context(
        &self,
        _: &PbftExecutionRequest,
    ) -> Result<Option<PbftExecutionUnavailable>> {
        let count = self.checks.fetch_add(1, Ordering::SeqCst);
        Ok((count >= self.stale_after).then_some(PbftExecutionUnavailable::StateChanged))
    }
}
impl ConsensusExecutionPort for Owner {
    fn load_pillar_anchor_state(
        &self,
        _: &crate::PillarAnchorStateRequest,
    ) -> Result<crate::PillarAnchorStateReport> {
        anyhow::bail!("unused")
    }
    fn validate_pbft_execution(
        &self,
        request: &PbftExecutionRequest,
    ) -> Result<PbftExecutionValidation> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        Ok(match self.mode {
            1 => PbftExecutionValidation::Invalid {
                request_digest: request.digest(),
                transaction_position: 0,
                native_sequence: Some(1),
                cause: PbftExecutionHardError::MalformedNestedSlashingProof("proof".into()),
            },
            2 => PbftExecutionValidation::Unavailable {
                request_digest: request.digest(),
                reason: PbftExecutionUnavailable::ExecutorUnavailable,
            },
            _ => PbftExecutionValidation::Valid {
                request_digest: if self.mode == 3 {
                    [0; 32]
                } else {
                    request.digest()
                },
                executed_transactions: 0,
                system_transactions: vec![],
                results_digest: [3; 32],
            },
        })
    }
}

#[test]
fn default_context_source_cannot_issue_admission() {
    struct MissingOwner;
    impl PbftExecutionContextSource for MissingOwner {}
    impl ConsensusExecutionPort for MissingOwner {
        fn load_pillar_anchor_state(
            &self,
            _: &crate::PillarAnchorStateRequest,
        ) -> Result<crate::PillarAnchorStateReport> {
            anyhow::bail!("unused")
        }
    }
    let schedule = context().facts().schedule.clone();
    let guard = PbftExecutionGuard::for_offline_owner(
        schedule.clone(),
        Some(schedule.digest()),
        Arc::new(MissingOwner),
    )
    .unwrap();
    assert!(matches!(
        guard.require(10.into(), &[0xc0]).unwrap(),
        Err(PbftExecutionRefusal::Unavailable(
            PbftExecutionUnavailable::ExecutorUnavailable
        ))
    ));
}

#[test]
fn invalid_does_not_issue_admission() {
    let owner = Owner::new(1, usize::MAX);
    let result = owner
        .guard()
        .require(10.into(), owner.request.snapshot().block_rlp())
        .unwrap();
    assert!(matches!(result, Err(PbftExecutionRefusal::Invalid { .. })));
    assert_eq!(owner.executions.load(Ordering::SeqCst), 1);
}

#[test]
fn unavailable_is_distinct_from_invalid() {
    let owner = Owner::new(2, usize::MAX);
    assert!(matches!(
        owner
            .guard()
            .require(10.into(), owner.request.snapshot().block_rlp())
            .unwrap(),
        Err(PbftExecutionRefusal::Unavailable(
            PbftExecutionUnavailable::ExecutorUnavailable
        ))
    ));
}

#[test]
fn changed_context_overrides_invalid() {
    let owner = Owner::new(1, 1);
    assert!(matches!(
        owner
            .guard()
            .require(10.into(), owner.request.snapshot().block_rlp())
            .unwrap(),
        Err(PbftExecutionRefusal::Unavailable(
            PbftExecutionUnavailable::StateChanged
        ))
    ));
}

#[test]
fn wrong_candidate_cannot_use_acquired_request() {
    let owner = Owner::new(0, usize::MAX);
    assert!(owner.guard().require(10.into(), &[0xc0]).is_err());
    assert_eq!(owner.executions.load(Ordering::SeqCst), 0);
}

#[test]
fn wrong_execution_digest_does_not_issue_admission() {
    let owner = Owner::new(3, usize::MAX);
    assert!(
        owner
            .guard()
            .require(10.into(), owner.request.snapshot().block_rlp())
            .is_err()
    );
}

#[test]
fn admission_retains_snapshot_and_refuses_changed_context_at_use() {
    let owner = Owner::new(0, 3);
    let guard = owner.guard();
    let admission = guard
        .require(10.into(), owner.request.snapshot().block_rlp())
        .unwrap()
        .unwrap();
    assert!(Arc::ptr_eq(admission.request().unwrap(), &owner.request));
    assert!(matches!(
        guard
            .check_vote(
                &admission,
                10.into(),
                keccak256(owner.request.snapshot().block_rlp())
            )
            .unwrap(),
        Err(PbftExecutionRefusal::Unavailable(
            PbftExecutionUnavailable::StateChanged
        ))
    ));
}

#[test]
fn historical_schedule_does_not_call_executor() {
    let owner = Owner::new(1, usize::MAX);
    let guard = owner.guard();
    let admission = guard.require(9.into(), &[0xc0]).unwrap().unwrap();
    guard
        .check_vote(&admission, 9.into(), keccak256(&[0xc0]))
        .unwrap()
        .unwrap();
    assert_eq!(owner.executions.load(Ordering::SeqCst), 0);
    assert!(admission.request().is_none());
    assert!(
        guard
            .check_vote(&admission, 10.into(), keccak256(&[0xc0]))
            .is_err()
    );
}

#[test]
fn same_schedule_foreign_guard_cannot_supply_admission() {
    let owner = Owner::new(0, usize::MAX);
    let issuer = owner.guard();
    let consumer = owner.guard();
    let bytes = owner.request.snapshot().block_rlp();
    let admission = issuer.require(10.into(), bytes).unwrap().unwrap();
    assert!(
        consumer
            .check_vote(&admission, 10.into(), keccak256(bytes))
            .unwrap_err()
            .to_string()
            .contains("PBFT_EXECUTION_ADMISSION_ISSUER_MISMATCH")
    );
    issuer
        .check_vote(&admission, 10.into(), keccak256(bytes))
        .unwrap()
        .unwrap();
    let historical = issuer.require(9.into(), &[0xc0]).unwrap().unwrap();
    assert!(
        consumer
            .check_vote(&historical, 9.into(), keccak256(&[0xc0]))
            .is_err()
    );
}

#[test]
fn transaction_admission_cannot_authorize_certified_transition() {
    let owner = Owner::new(0, usize::MAX);
    let admission = owner
        .guard()
        .require(10.into(), owner.request.snapshot().block_rlp())
        .unwrap()
        .unwrap();
    assert_eq!(
        owner
            .validate_certified_pbft_transition(&admission, &[0xc0])
            .unwrap(),
        CertifiedPbftTransitionValidation::Unavailable(
            PbftExecutionUnavailable::ExecutorUnavailable
        )
    );
}
