//! Application-owned PBFT finalization composition.
//!
//! This module converts canonical `PeriodData` into the manager executor's
//! domain plan, drives every Rust-owned sibling action, and exposes only the
//! retained FinalChain/EVM call. The same operation serves live certified
//! blocks and already-admitted sync entries.

use crate::FinalChain;
use crate::consensus_application_startup::{StartupPillarVoteDraft, apply_startup_pillar_vote};
use crate::dag_transaction_service::DagTransactionService;
use crate::pbft::finalization::{
    PbftDynamicLambdaConfig, PbftDynamicLambdaFact, PbftFinalizationRuntimeAction,
    PbftFinalizationRuntimeStatus, PbftFinalizationStorageWriteStage,
};
use crate::pbft::manager::{PbftFinalizationExecutorBoundary, PbftFinalizationExecutorStartMode};
use crate::pbft::service::{PbftFinalizationIntent, PbftService};
use crate::pbft_vote_payload::build_optimized_pbft_vote_bundle;
use crate::pbft_vote_validation::{PbftCanonicalVoteInspectionStatus, inspect_canonical_pbft_vote};
use crate::pillar_vote_service::{
    PillarBlockFinalizationAcknowledgeRequest, PillarBlockFinalizationRequest,
};
use crate::transaction_service::TransactionServiceAccountNonceFact;
use anyhow::{Context, Result, bail, ensure};
use ethereum_types::H256;
use rlp::{Rlp, RlpStream};
use rustaxa_types::codec::rlp::dag::{DagBlockRlp, FinalizedDagBlockBundleRlp};
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::pbft::PbftBlockLink;
use rustaxa_types::{
    CurrentPillarBlockDataDb, DagBlock, FinalChainGas, FinalizationDagBlock,
    FinalizationTransaction, LegacyTransactionEnvelope, PillarBlock, PillarBlockData, PillarVote,
    ValidatorVoteCount, ValidatorVoteCountChange, encode_optimized_pillar_votes_bundle_rlp,
};
use std::collections::{HashMap, HashSet};

mod period_data;
mod pillar;
mod preparation;

use period_data::{decode_finalization, previous_cert_vote_rlps};

pub(crate) use period_data::{
    CertifiedPillarVotes, build_certified_application_finalization_request, certified_pillar_votes,
    final_chain_execution_request_for_publication, final_chain_execution_request_from_period_data,
};
pub(crate) use pillar::{
    OwnerPillarAnchor, pillar_anchor_state_period, prepare_owner_pillar_anchor,
    process_pillar_after_finalization,
};
pub use pillar::{
    PbftApplicationPillarGossipReport, report_pbft_application_finalization_pillar_anchor,
    report_pbft_application_finalization_pillar_gossip,
    report_pbft_application_finalization_pillar_signature,
};
pub(crate) use preparation::{plan_owner_finalization, prepare_certified_dynamic_lambda};
pub use preparation::{
    prepare_certified_pbft_application_finalization, prepare_pbft_application_finalization,
};

/// Canonical input shared by synced and live-certified finalization.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftApplicationFinalizationRequest {
    pub period_data_rlp: Vec<u8>,
    pub current_cert_vote_rlps: Vec<Vec<u8>>,
    pub synchronous: bool,
}

/// The sole external effect retained by application finalization.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftApplicationEvmRequest {
    pub cursor: u32,
    pub period_data_rlp: Vec<u8>,
    pub previous_cert_vote_rlps: Vec<Vec<u8>>,
    pub finalized_dag_hashes: Vec<[u8; 32]>,
    pub blocks_per_year: u32,
    pub synchronous: bool,
    pub anchor_block_rlp: Vec<u8>,
}

/// Exact report for the retained FinalChain/EVM effect.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftApplicationEvmReport {
    pub cursor: u32,
    pub succeeded: bool,
    pub status: u8,
    pub last_block_number: u64,
    pub error_code: String,
}

/// Exact account rows needed to update finalized transaction queue state.
///
/// The request is returned only while the native finalization cursor owns
/// `UpdateFinalizedTransactions`. Addresses are unique and preserve their
/// first appearance in canonical period data.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftApplicationAccountFactsRequest {
    pub cursor: u32,
    pub addresses: Vec<[u8; 20]>,
    /// Exact dynamic-lambda result retained across the account-facts leaf so
    /// the subsequent FinalChain dispatch uses the same finalization plan.
    pub blocks_per_year: u32,
    /// Exact weighted previous-certificate payloads selected while preparing
    /// this finalization. Decoding PeriodData alone cannot reconstruct them.
    pub previous_cert_vote_rlps: Vec<Vec<u8>>,
}

/// External-EVM account facts reported for one retained finalization cursor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftApplicationAccountFact {
    pub address: [u8; 20],
    pub found: bool,
    pub nonce: [u8; 32],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftApplicationAccountFactsReport {
    pub cursor: u32,
    pub succeeded: bool,
    pub observed_block: u64,
    pub accounts: Vec<PbftApplicationAccountFact>,
    pub error_code: String,
}

/// Exact FinalChain header/bridge-state read required by pillar post-processing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftApplicationPillarAnchorRequest {
    pub cursor: u32,
    pub period: u64,
    pub pillar_block_period: u64,
}

/// Result of the exact pillar anchor-state leaf.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftApplicationPillarAnchorReport {
    pub cursor: u32,
    pub succeeded: bool,
    pub block_header_rlp: Vec<u8>,
    pub state_root: [u8; 32],
    pub bridge_root: [u8; 32],
    pub bridge_epoch: [u8; 32],
    pub validator_vote_counts: Vec<crate::pillar_chain::PillarValidatorVoteCount>,
    pub signer_vote_counts: Vec<u64>,
    pub total_eligible_vote_count: u64,
    pub error_code: String,
}

/// One exact pillar-vote signing request plus remaining native drafts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftApplicationPillarSigningRequest {
    pub cursor: u32,
    pub draft: StartupPillarVoteDraft,
    pub remaining_drafts: Vec<StartupPillarVoteDraft>,
}

/// Exact transport publication required after native pillar-vote admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftApplicationPillarGossipRequest {
    pub cursor: u32,
    pub pillar_vote_rlp: Vec<u8>,
    pub remaining_drafts: Vec<StartupPillarVoteDraft>,
}

/// Successful terminal outcome of one finalization operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftApplicationFinalizationOutcome {
    pub period: u64,
    pub block_hash: H256,
}

/// Public pillar event made available only after durable native acknowledgement.
///
/// The canonical payload is the legacy-compatible `PillarBlockData` envelope,
/// not a manager object: it contains the finalized pillar block and exactly the
/// selected threshold votes. Application runtimes may publish this event on a
/// best-effort observer leaf without affecting committed consensus state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftApplicationPillarObservation {
    pub block_hash: [u8; 32],
    pub block_data_rlp: Vec<u8>,
}

/// Initial native finalization boundary plus any post-commit public event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedPbftApplicationFinalization {
    pub step: PbftApplicationFinalizationStep,
    pub pillar_observation: Option<PbftApplicationPillarObservation>,
}

/// Operation-shaped boundary returned to the application runner.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PbftApplicationFinalizationStep {
    Evm(PbftApplicationEvmRequest),
    AccountFacts(PbftApplicationAccountFactsRequest),
    PillarAnchor(PbftApplicationPillarAnchorRequest),
    PillarSign(PbftApplicationPillarSigningRequest),
    PillarGossip(PbftApplicationPillarGossipRequest),
    Complete(PbftApplicationFinalizationOutcome),
    Rejected { error_code: String },
}

#[derive(Clone)]
struct DecodedFinalization {
    link: PbftBlockLink,
    period_data_rlp: Vec<u8>,
    ordered_dag_hashes: Vec<H256>,
    ordered_transaction_hashes: Vec<H256>,
    transaction_senders: Vec<[u8; 20]>,
    cert: crate::pbft_vote_validation::PbftCanonicalVoteInspection,
    has_pillar_block: bool,
    pillar_hash: Option<H256>,
    previous_cert_vote_rlps: Vec<Vec<u8>>,
}

fn drive_boundary(
    pbft: &PbftService,
    dag: &DagTransactionService,
    final_chain: &FinalChain,
    decoded: &DecodedFinalization,
    synchronous: bool,
    blocks_per_year: Option<u32>,
    mut boundary: PbftFinalizationExecutorBoundary,
) -> Result<PbftApplicationFinalizationStep> {
    loop {
        if boundary.next_step.runtime_status == PbftFinalizationRuntimeStatus::Complete {
            return Ok(PbftApplicationFinalizationStep::Complete(
                PbftApplicationFinalizationOutcome {
                    period: decoded.link.period,
                    block_hash: decoded.link.block_hash,
                },
            ));
        }
        if boundary.next_step.runtime_status != PbftFinalizationRuntimeStatus::Active
            || !boundary.next_step.has_action
        {
            return Ok(PbftApplicationFinalizationStep::Rejected {
                error_code: if boundary.error_code.is_empty() {
                    boundary.next_step.error_code
                } else {
                    boundary.error_code
                },
            });
        }
        let cursor = boundary.next_step.action_index;
        match boundary
            .next_step
            .action
            .context("PBFT_APPLICATION_FINALIZATION_ACTION_MISSING")?
        {
            PbftFinalizationRuntimeAction::SetDagBlockOrder => {
                boundary = pbft.advance_finalization_dag_order(dag, cursor)?;
            }
            PbftFinalizationRuntimeAction::CommitSortitionRuntime => {
                boundary = pbft.advance_finalization_sortition_commit(dag, cursor)?;
            }
            PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime => {
                boundary = pbft.advance_finalization_reward_votes_reset(cursor)?;
            }
            PbftFinalizationRuntimeAction::AdvancePeriod => {
                boundary = pbft.advance_period_after_finalization(cursor, decoded.link.period)?;
            }
            PbftFinalizationRuntimeAction::UpdateFinalizedTransactions => {
                let mut seen = HashSet::new();
                let addresses = decoded
                    .transaction_senders
                    .iter()
                    .copied()
                    .filter(|sender| seen.insert(*sender))
                    .collect();
                let blocks_per_year = blocks_per_year
                    .context("PBFT_APPLICATION_FINALIZATION_BLOCKS_PER_YEAR_MISSING")?;
                return Ok(PbftApplicationFinalizationStep::AccountFacts(
                    PbftApplicationAccountFactsRequest {
                        cursor,
                        addresses,
                        blocks_per_year,
                        previous_cert_vote_rlps: decoded.previous_cert_vote_rlps.clone(),
                    },
                ));
            }
            PbftFinalizationRuntimeAction::FinalizeFinalChain => {
                let anchor_block_rlp = if decoded.link.pivot_dag_block_hash.is_zero() {
                    Vec::new()
                } else {
                    dag.canonical_dag_block_rlp(decoded.link.pivot_dag_block_hash)?
                        .context("PBFT_APPLICATION_FINALIZATION_ANCHOR_MISSING")?
                };
                return Ok(PbftApplicationFinalizationStep::Evm(
                    PbftApplicationEvmRequest {
                        cursor,
                        period_data_rlp: decoded.period_data_rlp.clone(),
                        previous_cert_vote_rlps: decoded.previous_cert_vote_rlps.clone(),
                        finalized_dag_hashes: decoded
                            .ordered_dag_hashes
                            .iter()
                            .map(|hash| hash.0)
                            .collect(),
                        blocks_per_year: blocks_per_year
                            .context("PBFT_APPLICATION_FINALIZATION_BLOCKS_PER_YEAR_MISSING")?,
                        synchronous,
                        anchor_block_rlp,
                    },
                ));
            }
            PbftFinalizationRuntimeAction::ProcessPillarBlock => {
                let state_period = pillar_anchor_state_period(
                    decoded.link.period,
                    final_chain.dpos_delegation_delay(),
                )?;
                return Ok(PbftApplicationFinalizationStep::PillarAnchor(
                    PbftApplicationPillarAnchorRequest {
                        cursor,
                        period: state_period,
                        pillar_block_period: decoded.link.period,
                    },
                ));
            }
            PbftFinalizationRuntimeAction::ApplyPrimaryStorage => {
                bail!("PBFT_APPLICATION_FINALIZATION_PRIMARY_ESCAPED_START")
            }
            PbftFinalizationRuntimeAction::UpdatePbftChain
            | PbftFinalizationRuntimeAction::ClearAnchorDagCache
            | PbftFinalizationRuntimeAction::ApplyDynamicLambda
            | PbftFinalizationRuntimeAction::PersistExecutedStatus
            | PbftFinalizationRuntimeAction::SetExecutedFlag => {
                bail!("PBFT_APPLICATION_FINALIZATION_OWNED_ACTION_ESCAPED_DRAIN")
            }
            PbftFinalizationRuntimeAction::Complete => {
                bail!("PBFT_APPLICATION_FINALIZATION_COMPLETE_ACTION_INVALID")
            }
        }
    }
}

/// Reports the exact EVM result and drives the retained executor to its next boundary.
pub fn report_pbft_application_finalization_evm(
    pbft: &PbftService,
    dag: &DagTransactionService,
    final_chain: &FinalChain,
    request: &PbftApplicationFinalizationRequest,
    report: PbftApplicationEvmReport,
) -> Result<PbftApplicationFinalizationStep> {
    let decoded = decode_finalization(request)?;
    let boundary = if report.succeeded {
        pbft.advance_finalization_final_chain_dispatch(report.cursor, report.last_block_number)?
    } else {
        pbft.fail_finalization_external_effect(report.cursor, report.status, report.error_code)?
    };
    drive_boundary(
        pbft,
        dag,
        final_chain,
        &decoded,
        request.synchronous,
        None,
        boundary,
    )
}

/// Applies exact external-EVM account rows and resumes the retained transaction
/// finalization cursor.
///
/// Reports must contain every requested address exactly once and in request
/// order. A failed report terminates the native executor without mutating
/// transaction queue state.
pub fn report_pbft_application_finalization_account_facts(
    pbft: &PbftService,
    dag: &DagTransactionService,
    final_chain: &FinalChain,
    request: &PbftApplicationFinalizationRequest,
    facts_request: &PbftApplicationAccountFactsRequest,
    report: PbftApplicationAccountFactsReport,
) -> Result<PbftApplicationFinalizationStep> {
    let mut decoded = decode_finalization(request)?;
    pbft.ensure_finalization_action(
        report.cursor,
        PbftFinalizationRuntimeAction::UpdateFinalizedTransactions,
    )?;
    ensure!(
        report.cursor == facts_request.cursor,
        "PBFT_APPLICATION_FINALIZATION_ACCOUNT_CURSOR_MISMATCH"
    );
    decoded.previous_cert_vote_rlps = facts_request.previous_cert_vote_rlps.clone();
    if !report.succeeded {
        let boundary =
            pbft.fail_finalization_external_effect(report.cursor, 1, report.error_code)?;
        return drive_boundary(
            pbft,
            dag,
            final_chain,
            &decoded,
            request.synchronous,
            None,
            boundary,
        );
    }
    ensure!(
        account_facts_match_pre_finalization_head(decoded.link.period, report.observed_block),
        "PBFT_APPLICATION_FINALIZATION_ACCOUNT_BLOCK_STALE"
    );
    ensure!(
        report.accounts.len() == facts_request.addresses.len(),
        "PBFT_APPLICATION_FINALIZATION_ACCOUNT_COUNT_MISMATCH"
    );
    let mut account_nonce_facts = Vec::with_capacity(report.accounts.len());
    for (expected, account) in facts_request.addresses.iter().zip(report.accounts) {
        ensure!(
            account.address == *expected,
            "PBFT_APPLICATION_FINALIZATION_ACCOUNT_ORDER_MISMATCH"
        );
        account_nonce_facts.push(TransactionServiceAccountNonceFact {
            sender: account.address,
            account_found: account.found,
            account_nonce: account.nonce,
        });
    }
    let retention = pbft
        .process_synced_policy()
        .recently_finalized_factor
        .saturating_mul(final_chain.dpos_delegation_delay());
    let boundary = pbft.advance_finalization_transaction_status(
        dag,
        report.cursor,
        retention,
        account_nonce_facts,
    )?;
    drive_boundary(
        pbft,
        dag,
        final_chain,
        &decoded,
        request.synchronous,
        Some(facts_request.blocks_per_year),
        boundary,
    )
}

/// Returns whether account facts were read from the exact FinalChain head that
/// precedes `period`.
///
/// Transaction-status processing intentionally runs before the period's EVM
/// finalization. Resume plans do not replay that transaction action, so neither
/// an older head nor an already-finalized current-period head is valid here.
fn account_facts_match_pre_finalization_head(period: u64, observed_block: u64) -> bool {
    period.checked_sub(1) == Some(observed_block)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pillar_postprocess_uses_ficus_pillar_period_not_pbft_payload_period() {
        assert!(!process_pillar_after_finalization(u64::MAX, 10, 20));
        assert!(!process_pillar_after_finalization(11, 10, 11));
        assert!(!process_pillar_after_finalization(11, 10, 19));
        assert!(process_pillar_after_finalization(11, 10, 20));
        assert!(process_pillar_after_finalization(0, 10, 10));
    }

    #[test]
    fn pillar_anchor_state_period_applies_checked_delegation_delay() {
        assert_eq!(pillar_anchor_state_period(20, 3).unwrap(), 17);
        assert!(pillar_anchor_state_period(3, 3).is_err());
        assert!(pillar_anchor_state_period(2, 3).is_err());
    }

    #[test]
    fn account_facts_accept_exact_pre_finalization_head() {
        assert!(account_facts_match_pre_finalization_head(1, 0));
        assert!(account_facts_match_pre_finalization_head(2, 1));

        assert!(!account_facts_match_pre_finalization_head(0, 0));
        assert!(!account_facts_match_pre_finalization_head(1, 1));
        assert!(!account_facts_match_pre_finalization_head(2, 0));
        assert!(!account_facts_match_pre_finalization_head(2, 2));
    }

    #[test]
    fn account_facts_request_retains_evm_finalization_context() {
        let previous_cert_vote_rlps = vec![vec![0x11, 0x22], vec![0x33, 0x44]];
        let request = PbftApplicationAccountFactsRequest {
            cursor: 4,
            addresses: vec![[7; 20]],
            blocks_per_year: 1_234_567,
            previous_cert_vote_rlps: previous_cert_vote_rlps.clone(),
        };

        assert_eq!(request.blocks_per_year, 1_234_567);
        assert_eq!(request.previous_cert_vote_rlps, previous_cert_vote_rlps);
    }
}
