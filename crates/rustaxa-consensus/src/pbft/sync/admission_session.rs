//! Retains synced-period facts and advances admission between external checks.

use super::process_period::runtime_contract_error;
use super::*;

/// Stable state of one Rust-owned synced-period admission cursor.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftSyncAdmissionSessionStatus {
    /// The cursor is waiting for the named external check.
    Active,
    /// The candidate may be materialized and accepted.
    Accepted,
    /// The candidate was dropped without peer punishment.
    Dropped,
    /// The candidate was rejected and the peer/queue effects must run.
    FailedPeer,
    /// A report did not match the expected cursor/check contract.
    ContractError,
}

impl PbftSyncAdmissionSessionStatus {
    /// Stable bridge code.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Active => 0,
            Self::Accepted => 1,
            Self::Dropped => 2,
            Self::FailedPeer => 3,
            Self::ContractError => 4,
        }
    }
}

/// Immutable facts captured when one synced period-data candidate is popped.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncAdmissionInitialFact {
    pub block_period: u64,
    pub block_prev_hash: H256,
    pub chain_last_hash: H256,
    pub chain_last_period: u64,
    pub block_in_chain: bool,
    /// FinalChain hash declared by the queued PBFT block.
    ///
    /// The admission session retains this candidate as immutable request state
    /// so native FinalChain validation never accepts a replacement supplied
    /// after the cursor starts.
    pub candidate_final_chain_hash: H256,
    /// Ordered reward-vote hashes declared by the queued PBFT block.
    ///
    /// The admission session retains these hashes as immutable request state so
    /// native reward selection never accepts a caller-supplied replacement
    /// after the cursor has started.
    pub reward_vote_hashes: Vec<H256>,
    pub dag_transaction_hashes: Vec<H256>,
    pub period_data_transaction_hashes: Vec<H256>,
    pub extra_data_required: bool,
    pub extra_data_present: bool,
    pub extra_data_pillar_block_hash_present: bool,
    pub pillar_votes_required: bool,
    pub pillar_votes_present: bool,
    pub previous_cert_votes_present: bool,
    pub previous_cert_first_vote_has_weight: bool,
}

/// Cursor-checked report for the transaction-manager admission check.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncAdmissionTransactionReport {
    pub missing_transaction_hashes: Vec<H256>,
    pub finalized_transaction_hashes: Vec<H256>,
    pub contains_finalized_transactions: bool,
}

/// One cursor step with the complete terminal admission plan when finished.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncAdmissionSessionStep {
    pub status: PbftSyncAdmissionSessionStatus,
    pub cursor: u32,
    pub has_check: bool,
    pub next_check: PbftSyncProcessRuntimeNextCheck,
    pub plan: PbftSyncProcessPeriodDataRuntimePlan,
    pub complete: bool,
    pub can_continue: bool,
    pub error_code: String,
}

/// Stateful wrapper around the synced-period decision table.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncAdmissionSession {
    fact: PbftSyncProcessPeriodDataRuntimeFact,
    candidate_final_chain_hash: H256,
    reward_vote_hashes: Vec<H256>,
    cursor: u32,
    contract_error: Option<String>,
}

/// Creates an admission cursor with every external validation fact unchecked.
pub fn create_pbft_sync_admission_session(
    initial: PbftSyncAdmissionInitialFact,
) -> PbftSyncAdmissionSession {
    PbftSyncAdmissionSession {
        candidate_final_chain_hash: initial.candidate_final_chain_hash,
        reward_vote_hashes: initial.reward_vote_hashes,
        fact: PbftSyncProcessPeriodDataRuntimeFact {
            block_period: initial.block_period,
            block_prev_hash: initial.block_prev_hash,
            chain_last_hash: initial.chain_last_hash,
            chain_last_period: initial.chain_last_period,
            block_in_chain: initial.block_in_chain,
            final_chain_hash_status: PbftSyncRuntimeFinalChainHashStatus::NotChecked,
            reward_votes_status: PbftSyncFactStatus::NotChecked,
            cert_votes_status: PbftSyncFactStatus::NotChecked,
            transactions_status: PbftSyncFactStatus::NotChecked,
            dag_transaction_hashes: initial.dag_transaction_hashes,
            period_data_transaction_hashes: initial.period_data_transaction_hashes,
            missing_transaction_hashes: Vec::new(),
            finalized_transaction_hashes: Vec::new(),
            contains_finalized_transactions: false,
            pillar_data_status: PbftSyncFactStatus::NotChecked,
            extra_data_required: initial.extra_data_required,
            extra_data_present: initial.extra_data_present,
            extra_data_pillar_block_hash_present: initial.extra_data_pillar_block_hash_present,
            pillar_votes_required: initial.pillar_votes_required,
            pillar_votes_present: initial.pillar_votes_present,
            pillar_votes_status: if initial.pillar_votes_required {
                PbftSyncFactStatus::NotChecked
            } else {
                PbftSyncFactStatus::NotRequired
            },
            previous_cert_votes_present: initial.previous_cert_votes_present,
            previous_cert_first_vote_has_weight: initial.previous_cert_first_vote_has_weight,
        },
        cursor: 0,
        contract_error: None,
    }
}

fn sync_admission_step(session: &PbftSyncAdmissionSession) -> PbftSyncAdmissionSessionStep {
    if let Some(error_code) = &session.contract_error {
        let transaction_query = plan_pbft_sync_transaction_query(PbftSyncTransactionQueryFact {
            dag_transaction_hashes: session.fact.dag_transaction_hashes.clone(),
            period_data_transaction_hashes: session.fact.period_data_transaction_hashes.clone(),
        });
        return PbftSyncAdmissionSessionStep {
            status: PbftSyncAdmissionSessionStatus::ContractError,
            cursor: session.cursor,
            has_check: false,
            next_check: PbftSyncProcessRuntimeNextCheck::None,
            plan: runtime_contract_error(transaction_query),
            complete: true,
            can_continue: false,
            error_code: error_code.clone(),
        };
    }
    let plan = plan_pbft_sync_process_period_data_runtime(session.fact.clone());
    let (status, complete, can_continue) = match plan.runtime_action {
        PbftSyncProcessRuntimeAction::RunCheck => {
            (PbftSyncAdmissionSessionStatus::Active, false, true)
        }
        PbftSyncProcessRuntimeAction::Accept => {
            (PbftSyncAdmissionSessionStatus::Accepted, true, true)
        }
        PbftSyncProcessRuntimeAction::Drop => (PbftSyncAdmissionSessionStatus::Dropped, true, true),
        PbftSyncProcessRuntimeAction::WaitForFinalization => {
            (PbftSyncAdmissionSessionStatus::Active, false, true)
        }
        PbftSyncProcessRuntimeAction::ClearAndReportPeer => {
            (PbftSyncAdmissionSessionStatus::FailedPeer, true, true)
        }
        PbftSyncProcessRuntimeAction::ContractError => {
            (PbftSyncAdmissionSessionStatus::ContractError, true, false)
        }
    };
    PbftSyncAdmissionSessionStep {
        status,
        cursor: session.cursor,
        has_check: matches!(
            plan.runtime_action,
            PbftSyncProcessRuntimeAction::RunCheck
                | PbftSyncProcessRuntimeAction::WaitForFinalization
        ),
        next_check: if plan.runtime_action == PbftSyncProcessRuntimeAction::WaitForFinalization {
            PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash
        } else {
            plan.next_check
        },
        complete,
        can_continue,
        error_code: if plan.runtime_action == PbftSyncProcessRuntimeAction::ContractError {
            "PBFT_SYNC_ADMISSION_INVALID_BRIDGE_FACTS".to_string()
        } else {
            String::new()
        },
        plan,
    }
}

/// Returns the current admission check or terminal decision without advancing.
pub fn next_pbft_sync_admission_session(
    session: &PbftSyncAdmissionSession,
) -> PbftSyncAdmissionSessionStep {
    sync_admission_step(session)
}

/// Returns the exact FinalChain-hash request pending on an admission cursor.
///
/// The tuple is `(cursor, block_period, candidate_final_chain_hash)`. Candidate
/// identity comes only from immutable session-start facts. Non-FinalChain
/// stages and terminal sessions return `None`; unlocked lookups must revalidate
/// the full tuple before reporting.
pub(crate) fn pbft_sync_admission_final_chain_hash_request(
    session: &PbftSyncAdmissionSession,
) -> Option<(u32, u64, H256)> {
    let step = sync_admission_step(session);
    (step.has_check && step.next_check == PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash)
        .then_some((
            step.cursor,
            session.fact.block_period,
            session.candidate_final_chain_hash,
        ))
}

/// Returns the exact reward-vote selection request pending on an admission cursor.
///
/// The tuple is `(cursor, block_period, ordered_reward_vote_hashes)`. Hashes
/// come only from immutable session-start facts. Non-reward stages and terminal
/// sessions return `None`; unlocked selection results must revalidate the full
/// tuple before reporting.
pub(crate) fn pbft_sync_admission_reward_request(
    session: &PbftSyncAdmissionSession,
) -> Option<(u32, u64, Vec<H256>)> {
    let step = sync_admission_step(session);
    (step.has_check && step.next_check == PbftSyncProcessRuntimeNextCheck::CheckRewardVotes)
        .then_some((
            step.cursor,
            session.fact.block_period,
            session.reward_vote_hashes.clone(),
        ))
}

/// Returns the exact finalized-lookup request pending on an admission cursor.
///
/// The pair is `(cursor, finalized_lookup_hashes)`. Hash order is part of the
/// request identity because native transaction filtering preserves caller
/// positions. Non-transaction stages and terminal sessions return `None`;
/// callers must revalidate the complete pair before reporting unlocked work.
pub(crate) fn pbft_sync_admission_transaction_request(
    session: &PbftSyncAdmissionSession,
) -> Option<(u32, Vec<H256>)> {
    let step = sync_admission_step(session);
    (step.has_check && step.next_check == PbftSyncProcessRuntimeNextCheck::CheckTransactions)
        .then_some((
            step.cursor,
            step.plan.transaction_query.finalized_lookup_hashes,
        ))
}

/// Returns the exact pillar-vote request currently pending on an admission cursor.
///
/// The pair is `(cursor, required_votes_period)`. Non-pillar stages and
/// terminal sessions return `None`; callers may use the pair only as a bounded
/// identity and must revalidate it before reporting after external work.
pub(crate) fn pbft_sync_admission_pillar_request(
    session: &PbftSyncAdmissionSession,
) -> Option<(u32, u64)> {
    let step = sync_admission_step(session);
    (step.has_check && step.next_check == PbftSyncProcessRuntimeNextCheck::ValidatePillarVotes)
        .then_some((step.cursor, session.fact.block_period))
}

fn validate_sync_admission_report(
    session: &mut PbftSyncAdmissionSession,
    cursor: u32,
    check: PbftSyncProcessRuntimeNextCheck,
) -> bool {
    let step = sync_admission_step(session);
    if !step.has_check || step.cursor != cursor || step.next_check != check {
        session.contract_error = Some("PBFT_SYNC_ADMISSION_REPORT_MISMATCH".to_string());
        return false;
    }
    true
}

/// Reports one non-transaction external validation status.
pub fn report_pbft_sync_admission_status(
    session: &mut PbftSyncAdmissionSession,
    cursor: u32,
    check: PbftSyncProcessRuntimeNextCheck,
    final_chain_status: PbftSyncRuntimeFinalChainHashStatus,
    fact_status: PbftSyncFactStatus,
) -> PbftSyncAdmissionSessionStep {
    if !validate_sync_admission_report(session, cursor, check) {
        return sync_admission_step(session);
    }
    match check {
        PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash => {
            session.fact.final_chain_hash_status = final_chain_status;
        }
        PbftSyncProcessRuntimeNextCheck::CheckRewardVotes => {
            session.fact.reward_votes_status = fact_status;
        }
        PbftSyncProcessRuntimeNextCheck::ValidateCertVotes => {
            session.fact.cert_votes_status = fact_status;
        }
        PbftSyncProcessRuntimeNextCheck::ValidatePillarVotes => {
            session.fact.pillar_votes_status = fact_status;
        }
        _ => {
            session.contract_error =
                Some("PBFT_SYNC_ADMISSION_STATUS_REPORT_WRONG_CHECK".to_string());
            return sync_admission_step(session);
        }
    }
    session.cursor = session.cursor.saturating_add(1);
    sync_admission_step(session)
}

/// Reports transaction-manager lookup results for the requested candidate.
pub fn report_pbft_sync_admission_transactions(
    session: &mut PbftSyncAdmissionSession,
    cursor: u32,
    report: PbftSyncAdmissionTransactionReport,
) -> PbftSyncAdmissionSessionStep {
    if !validate_sync_admission_report(
        session,
        cursor,
        PbftSyncProcessRuntimeNextCheck::CheckTransactions,
    ) {
        return sync_admission_step(session);
    }
    session.fact.transactions_status = PbftSyncFactStatus::Valid;
    session.fact.missing_transaction_hashes = report.missing_transaction_hashes;
    session.fact.finalized_transaction_hashes = report.finalized_transaction_hashes;
    session.fact.contains_finalized_transactions = report.contains_finalized_transactions;
    session.cursor = session.cursor.saturating_add(1);
    sync_admission_step(session)
}

/// Aborts an admission cursor after an external executor exception.
pub fn abort_pbft_sync_admission_session(
    session: &mut PbftSyncAdmissionSession,
) -> PbftSyncAdmissionSessionStep {
    session.contract_error = Some("PBFT_SYNC_ADMISSION_SESSION_ABORTED".to_string());
    sync_admission_step(session)
}
