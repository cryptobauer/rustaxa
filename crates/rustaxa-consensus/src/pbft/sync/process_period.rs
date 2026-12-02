//! Orders the staged validation checks for a synced period payload.

use super::*;

/// FinalChain fact status used by the staged PBFT sync runtime.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftSyncRuntimeFinalChainHashStatus {
    /// The final-chain hash has not been checked yet.
    NotChecked,
    /// The block's final-chain hash matches local finalized state.
    Valid,
    /// Local finalization is behind and the caller should wait/retry.
    Missing,
    /// The block's final-chain hash conflicts with local finalized state.
    Invalid,
    /// The bridge supplied an unrecognized status code.
    Unknown,
}

impl PbftSyncRuntimeFinalChainHashStatus {
    /// Stable bridge code used by CXX callers.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Valid => 0,
            Self::Missing => 1,
            Self::Invalid => 2,
            Self::NotChecked => 3,
            Self::Unknown => 255,
        }
    }

    /// Decodes a stable bridge code into a domain status.
    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Valid,
            1 => Self::Missing,
            2 => Self::Invalid,
            3 => Self::NotChecked,
            _ => Self::Unknown,
        }
    }
}

/// High-level side-effect intent for the staged `processPeriodData` runtime.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftSyncProcessRuntimeAction {
    /// C++ should run the check named by `next_check` and call Rust again with updated facts.
    RunCheck,
    /// C++ may accept the period data and return it to the PBFT manager caller.
    Accept,
    /// C++ should drop the candidate without peer punishment.
    Drop,
    /// C++ should wait for FinalChain and retry the same candidate.
    WaitForFinalization,
    /// C++ should clear the sync queue and report the sender peer.
    ClearAndReportPeer,
    /// The local C++/Rust bridge supplied invalid status codes or inconsistent facts.
    ContractError,
}

impl PbftSyncProcessRuntimeAction {
    /// Stable bridge code used by CXX callers.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::RunCheck => 0,
            Self::Accept => 1,
            Self::Drop => 2,
            Self::WaitForFinalization => 3,
            Self::ClearAndReportPeer => 4,
            Self::ContractError => 5,
        }
    }
}

/// Next C++ live-object check requested by the staged PBFT sync runtime.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftSyncProcessRuntimeNextCheck {
    /// No more live checks are required.
    None,
    /// Run `validateFinalChainHash`.
    ValidateFinalChainHash,
    /// Run reward-vote validation.
    CheckRewardVotes,
    /// Run cert-vote validation.
    ValidateCertVotes,
    /// Run transaction finalized/missing checks.
    CheckTransactions,
    /// Run pillar-vote validation.
    ValidatePillarVotes,
}

impl PbftSyncProcessRuntimeNextCheck {
    /// Stable bridge code used by CXX callers.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::None => 0,
            Self::ValidateFinalChainHash => 1,
            Self::CheckRewardVotes => 2,
            Self::ValidateCertVotes => 3,
            Self::CheckTransactions => 4,
            Self::ValidatePillarVotes => 6,
        }
    }

    /// Decodes a stable bridge check code.
    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::None,
            1 => Self::ValidateFinalChainHash,
            2 => Self::CheckRewardVotes,
            3 => Self::ValidateCertVotes,
            4 => Self::CheckTransactions,
            6 => Self::ValidatePillarVotes,
            _ => Self::None,
        }
    }
}

/// Complete side-effect-free fact bundle for staged PBFT sync runtime planning.
///
/// The runtime fact differs from the low-level admission fact by treating
/// `NotChecked` as a request for the next C++ live-object operation instead of
/// as an accepted precondition. C++ still owns the live checks and calls this
/// planner again with updated facts after each requested operation.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncProcessPeriodDataRuntimeFact {
    /// Candidate block period from synced period-data.
    pub block_period: u64,
    /// Candidate block previous hash.
    pub block_prev_hash: H256,
    /// Local PBFT chain head hash at decision time.
    pub chain_last_hash: H256,
    /// Local PBFT chain head period at decision time.
    pub chain_last_period: u64,
    /// True when candidate block hash already exists in local chain state.
    pub block_in_chain: bool,
    /// FinalChain state-root validation status for the candidate.
    pub final_chain_hash_status: PbftSyncRuntimeFinalChainHashStatus,
    /// Reward-vote validation status for the candidate.
    pub reward_votes_status: PbftSyncFactStatus,
    /// Cert-vote validation status for the candidate.
    pub cert_votes_status: PbftSyncFactStatus,
    /// Transaction validation status after C++ performs live TransactionManager checks.
    pub transactions_status: PbftSyncFactStatus,
    /// Transaction hashes referenced by finalized DAG blocks in period-data order.
    pub dag_transaction_hashes: Vec<H256>,
    /// Transaction hashes supplied in the period data transaction list.
    pub period_data_transaction_hashes: Vec<H256>,
    /// DAG-referenced transaction hashes missing from supplied period data and not finalized locally.
    pub missing_transaction_hashes: Vec<H256>,
    /// Supplied transaction hashes that are already finalized locally when exact hashes are known.
    pub finalized_transaction_hashes: Vec<H256>,
    /// True when local checks found at least one supplied transaction already finalized.
    pub contains_finalized_transactions: bool,
    /// Pillar-data validation status for the candidate.
    pub pillar_data_status: PbftSyncFactStatus,
    /// Whether the current hardfork requires PBFT block extra data.
    pub extra_data_required: bool,
    /// Whether the synced PBFT block carried extra data.
    pub extra_data_present: bool,
    /// Whether synced PBFT block extra data carried a pillar block hash.
    pub extra_data_pillar_block_hash_present: bool,
    /// Whether this period requires pillar-vote validation.
    pub pillar_votes_required: bool,
    /// Whether synced period data carried pillar-vote sidecars.
    pub pillar_votes_present: bool,
    /// Pillar-vote validation status for the candidate.
    pub pillar_votes_status: PbftSyncFactStatus,
    /// Whether synced period data carried previous-block cert votes.
    pub previous_cert_votes_present: bool,
    /// Whether the first previous-block cert vote already had a weight.
    pub previous_cert_first_vote_has_weight: bool,
}

/// Staged runtime plan for `processPeriodData` orchestration.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncProcessPeriodDataRuntimePlan {
    /// High-level runtime action requested from C++.
    pub runtime_action: PbftSyncProcessRuntimeAction,
    /// Detailed status explaining `runtime_action`.
    pub status: PbftSyncPeriodAdmissionStatus,
    /// Next C++ live-object check to run when `runtime_action` is `RunCheck`.
    pub next_check: PbftSyncProcessRuntimeNextCheck,
    /// Whether caller should clear the remaining sync queue.
    pub clear_sync_queue: bool,
    /// Whether caller should report the sender as malicious.
    pub report_malicious_peer: bool,
    /// Whether caller should wait for FinalChain finalization and retry.
    pub wait_for_finalization: bool,
    /// Whether caller may accept the period data.
    pub accept_period_data: bool,
    /// Whether the same popped sync candidate should be retried after waiting.
    pub retry_same_candidate: bool,
    /// Whether C++ should replace unweighted previous-block cert votes with checked reward votes.
    pub replace_previous_block_cert_votes: bool,
    /// Planned finalized-transaction lookups for a requested transaction check.
    pub transaction_query: PbftSyncTransactionQueryPlan,
    /// Non-fatal transaction warnings carried with accepted plans.
    pub warnings: Vec<PbftSyncTransactionWarning>,
    /// Non-fatal compatibility signal for finalized transactions when exact hashes are not available.
    pub contains_finalized_transaction_warning: bool,
}

fn runtime_plan(
    runtime_action: PbftSyncProcessRuntimeAction,
    status: PbftSyncPeriodAdmissionStatus,
    next_check: PbftSyncProcessRuntimeNextCheck,
    transaction_query: PbftSyncTransactionQueryPlan,
    replace_previous_block_cert_votes: bool,
) -> PbftSyncProcessPeriodDataRuntimePlan {
    PbftSyncProcessPeriodDataRuntimePlan {
        runtime_action,
        status,
        next_check,
        clear_sync_queue: matches!(
            runtime_action,
            PbftSyncProcessRuntimeAction::ClearAndReportPeer
        ),
        report_malicious_peer: matches!(
            runtime_action,
            PbftSyncProcessRuntimeAction::ClearAndReportPeer
        ),
        wait_for_finalization: matches!(
            runtime_action,
            PbftSyncProcessRuntimeAction::WaitForFinalization
        ),
        accept_period_data: matches!(runtime_action, PbftSyncProcessRuntimeAction::Accept),
        retry_same_candidate: matches!(
            runtime_action,
            PbftSyncProcessRuntimeAction::WaitForFinalization
        ),
        replace_previous_block_cert_votes,
        transaction_query,
        warnings: Vec::new(),
        contains_finalized_transaction_warning: false,
    }
}

pub(super) fn runtime_contract_error(
    transaction_query: PbftSyncTransactionQueryPlan,
) -> PbftSyncProcessPeriodDataRuntimePlan {
    runtime_plan(
        PbftSyncProcessRuntimeAction::ContractError,
        PbftSyncPeriodAdmissionStatus::InvalidBridgeFacts,
        PbftSyncProcessRuntimeNextCheck::None,
        transaction_query,
        false,
    )
}

fn derive_pillar_data_status(fact: &PbftSyncProcessPeriodDataRuntimeFact) -> PbftSyncFactStatus {
    if fact.pillar_data_status != PbftSyncFactStatus::NotChecked {
        return fact.pillar_data_status;
    }

    let extra_data_valid = if fact.extra_data_required {
        fact.extra_data_present
            && if fact.pillar_votes_required {
                fact.extra_data_pillar_block_hash_present
            } else {
                !fact.extra_data_pillar_block_hash_present
            }
    } else {
        !fact.extra_data_present
    };
    let pillar_votes_presence_valid = fact.pillar_votes_present == fact.pillar_votes_required;

    if extra_data_valid && pillar_votes_presence_valid {
        PbftSyncFactStatus::Valid
    } else {
        PbftSyncFactStatus::Invalid
    }
}

/// Plans the next side-effect-free PBFT sync runtime action for `processPeriodData`.
///
/// C++ calls this planner after collecting the facts it already has. When the
/// returned action is `RunCheck`, C++ performs only the named live check,
/// updates the corresponding fact status, and calls the planner again. This
/// keeps C++ side effects staged while moving the branch-ordering contract into
/// Rust.
pub fn plan_pbft_sync_process_period_data_runtime(
    fact: PbftSyncProcessPeriodDataRuntimeFact,
) -> PbftSyncProcessPeriodDataRuntimePlan {
    let pillar_data_status = derive_pillar_data_status(&fact);
    let transaction_query = plan_pbft_sync_transaction_query(PbftSyncTransactionQueryFact {
        dag_transaction_hashes: fact.dag_transaction_hashes,
        period_data_transaction_hashes: fact.period_data_transaction_hashes,
    });
    let replace_previous_block_cert_votes =
        fact.previous_cert_votes_present && !fact.previous_cert_first_vote_has_weight;

    if fact.block_in_chain {
        return runtime_plan(
            PbftSyncProcessRuntimeAction::Drop,
            PbftSyncPeriodAdmissionStatus::BlockAlreadyInChain,
            PbftSyncProcessRuntimeNextCheck::None,
            transaction_query,
            replace_previous_block_cert_votes,
        );
    }

    if fact.block_prev_hash != fact.chain_last_hash && fact.block_period <= fact.chain_last_period {
        return runtime_plan(
            PbftSyncProcessRuntimeAction::Drop,
            PbftSyncPeriodAdmissionStatus::StalePeriod,
            PbftSyncProcessRuntimeNextCheck::None,
            transaction_query,
            replace_previous_block_cert_votes,
        );
    }

    if fact.block_prev_hash != fact.chain_last_hash {
        return runtime_plan(
            PbftSyncProcessRuntimeAction::ClearAndReportPeer,
            PbftSyncPeriodAdmissionStatus::PreviousHashMismatch,
            PbftSyncProcessRuntimeNextCheck::None,
            transaction_query,
            replace_previous_block_cert_votes,
        );
    }

    match fact.final_chain_hash_status {
        PbftSyncRuntimeFinalChainHashStatus::NotChecked => {
            return runtime_plan(
                PbftSyncProcessRuntimeAction::RunCheck,
                PbftSyncPeriodAdmissionStatus::Accepted,
                PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash,
                transaction_query,
                replace_previous_block_cert_votes,
            );
        }
        PbftSyncRuntimeFinalChainHashStatus::Valid => {}
        PbftSyncRuntimeFinalChainHashStatus::Missing => {
            return runtime_plan(
                PbftSyncProcessRuntimeAction::WaitForFinalization,
                PbftSyncPeriodAdmissionStatus::FinalChainHashMissing,
                PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash,
                transaction_query,
                replace_previous_block_cert_votes,
            );
        }
        PbftSyncRuntimeFinalChainHashStatus::Invalid => {
            return runtime_plan(
                PbftSyncProcessRuntimeAction::ClearAndReportPeer,
                PbftSyncPeriodAdmissionStatus::FinalChainHashInvalid,
                PbftSyncProcessRuntimeNextCheck::None,
                transaction_query,
                replace_previous_block_cert_votes,
            );
        }
        PbftSyncRuntimeFinalChainHashStatus::Unknown => {
            return runtime_contract_error(transaction_query);
        }
    }

    let staged_fact_status = |status, next_check, invalid_status, transaction_query| match status {
        PbftSyncFactStatus::NotChecked => Some(runtime_plan(
            PbftSyncProcessRuntimeAction::RunCheck,
            PbftSyncPeriodAdmissionStatus::Accepted,
            next_check,
            transaction_query,
            replace_previous_block_cert_votes,
        )),
        PbftSyncFactStatus::Invalid => Some(runtime_plan(
            PbftSyncProcessRuntimeAction::ClearAndReportPeer,
            invalid_status,
            PbftSyncProcessRuntimeNextCheck::None,
            transaction_query,
            replace_previous_block_cert_votes,
        )),
        PbftSyncFactStatus::Unknown => Some(runtime_contract_error(transaction_query)),
        PbftSyncFactStatus::Valid | PbftSyncFactStatus::NotRequired => None,
    };

    if let Some(plan) = staged_fact_status(
        fact.reward_votes_status,
        PbftSyncProcessRuntimeNextCheck::CheckRewardVotes,
        PbftSyncPeriodAdmissionStatus::RewardVotesInvalid,
        transaction_query.clone(),
    ) {
        return plan;
    }
    if let Some(plan) = staged_fact_status(
        fact.cert_votes_status,
        PbftSyncProcessRuntimeNextCheck::ValidateCertVotes,
        PbftSyncPeriodAdmissionStatus::CertVotesInvalid,
        transaction_query.clone(),
    ) {
        return plan;
    }
    if let Some(plan) = staged_fact_status(
        fact.transactions_status,
        PbftSyncProcessRuntimeNextCheck::CheckTransactions,
        PbftSyncPeriodAdmissionStatus::Accepted,
        transaction_query.clone(),
    ) {
        return plan;
    }
    match pillar_data_status {
        PbftSyncFactStatus::Invalid => {
            return runtime_plan(
                PbftSyncProcessRuntimeAction::ClearAndReportPeer,
                PbftSyncPeriodAdmissionStatus::PillarDataInvalid,
                PbftSyncProcessRuntimeNextCheck::None,
                transaction_query.clone(),
                replace_previous_block_cert_votes,
            );
        }
        PbftSyncFactStatus::Unknown => return runtime_contract_error(transaction_query),
        PbftSyncFactStatus::Valid
        | PbftSyncFactStatus::NotRequired
        | PbftSyncFactStatus::NotChecked => {}
    }

    let pillar_votes_status = if fact.pillar_votes_required {
        fact.pillar_votes_status
    } else {
        PbftSyncFactStatus::NotRequired
    };
    if let Some(plan) = staged_fact_status(
        pillar_votes_status,
        PbftSyncProcessRuntimeNextCheck::ValidatePillarVotes,
        PbftSyncPeriodAdmissionStatus::PillarVotesInvalid,
        transaction_query.clone(),
    ) {
        return plan;
    }

    let mut accepted = runtime_plan(
        PbftSyncProcessRuntimeAction::Accept,
        PbftSyncPeriodAdmissionStatus::Accepted,
        PbftSyncProcessRuntimeNextCheck::None,
        transaction_query,
        replace_previous_block_cert_votes,
    );
    accepted.warnings.extend(warn_transactions(
        fact.missing_transaction_hashes,
        PbftSyncTransactionWarningKind::MissingTransaction,
    ));
    accepted.warnings.extend(warn_transactions(
        fact.finalized_transaction_hashes,
        PbftSyncTransactionWarningKind::FinalizedTransaction,
    ));
    accepted.contains_finalized_transaction_warning = fact.contains_finalized_transactions;
    accepted
}
