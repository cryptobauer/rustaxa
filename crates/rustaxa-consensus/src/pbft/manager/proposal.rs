//! Plans a proposal and validates its DAG order.

use super::*;

/// A non-null anchor requires an ordered list of DAG blocks and gas estimates. If gas
/// clipping changes the anchor, the session requests the new order before it computes the
/// order hash.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerProposalSession {
    /// Initial proposal facts.
    pub fact: PbftManagerProposalInitialFact,
    pub(super) eligible_wallet_indices: Vec<u64>,
    current_anchor: H256,
    requested_anchor: Option<H256>,
    build_step: Option<PbftManagerProposalSessionStep>,
    terminal_status: Option<PbftManagerProposalStatus>,
    pub(super) error_code: String,
}

fn pbft_manager_order_hash(dag_blocks: &[PbftManagerProposalDagBlockFact]) -> H256 {
    if dag_blocks.is_empty() {
        return H256::zero();
    }

    let mut stream = RlpStream::new_list(1);
    stream.begin_list(dag_blocks.len());
    for block in dag_blocks {
        let hash_bytes: &[u8] = block.hash.as_bytes();
        stream.append(&hash_bytes);
    }
    keccak256(&stream.out())
}

fn pbft_manager_proposal_contract_error(
    error_code: impl Into<String>,
) -> PbftManagerProposalSessionStep {
    PbftManagerProposalSessionStep {
        action: PbftManagerProposalAction::ContractError,
        status: PbftManagerProposalStatus::InvalidBridgeFacts,
        requested_anchor_hash: H256::zero(),
        previous_pbft_block_hash: H256::zero(),
        anchor_hash: H256::zero(),
        order_hash: H256::zero(),
        final_chain_hash: H256::zero(),
        eligible_wallet_indices: Vec::new(),
        dag_blocks_included: 0,
        selected_null_anchor: false,
        error_code: error_code.into(),
    }
}

fn pbft_manager_proposal_skip(
    fact: &PbftManagerProposalInitialFact,
    status: PbftManagerProposalStatus,
    error_code: impl Into<String>,
) -> PbftManagerProposalSessionStep {
    PbftManagerProposalSessionStep {
        action: PbftManagerProposalAction::SkipProposal,
        status,
        requested_anchor_hash: H256::zero(),
        previous_pbft_block_hash: fact.previous_pbft_block_hash,
        anchor_hash: H256::zero(),
        order_hash: H256::zero(),
        final_chain_hash: fact.final_chain_hash,
        eligible_wallet_indices: Vec::new(),
        dag_blocks_included: 0,
        selected_null_anchor: false,
        error_code: error_code.into(),
    }
}

fn pbft_manager_proposal_build(
    fact: &PbftManagerProposalInitialFact,
    anchor_hash: H256,
    order_hash: H256,
    eligible_wallet_indices: Vec<u64>,
    dag_blocks_included: u64,
    error_code: impl Into<String>,
) -> PbftManagerProposalSessionStep {
    PbftManagerProposalSessionStep {
        action: PbftManagerProposalAction::BuildProposal,
        status: PbftManagerProposalStatus::BuildReady,
        requested_anchor_hash: H256::zero(),
        previous_pbft_block_hash: fact.previous_pbft_block_hash,
        anchor_hash,
        order_hash,
        final_chain_hash: fact.final_chain_hash,
        eligible_wallet_indices,
        dag_blocks_included,
        selected_null_anchor: anchor_hash == H256::zero(),
        error_code: error_code.into(),
    }
}

fn pbft_manager_proposal_request_order(anchor_hash: H256) -> PbftManagerProposalSessionStep {
    PbftManagerProposalSessionStep {
        action: PbftManagerProposalAction::RequestDagOrder,
        status: PbftManagerProposalStatus::Active,
        requested_anchor_hash: anchor_hash,
        previous_pbft_block_hash: H256::zero(),
        anchor_hash: H256::zero(),
        order_hash: H256::zero(),
        final_chain_hash: H256::zero(),
        eligible_wallet_indices: Vec::new(),
        dag_blocks_included: 0,
        selected_null_anchor: false,
        error_code: String::new(),
    }
}

fn pbft_manager_proposal_initial_anchor(fact: &PbftManagerProposalInitialFact) -> H256 {
    if fact.ghost_path.is_empty() {
        return H256::zero();
    }

    let mut dag_block_hash = if fact.ghost_path.len() as u64 <= fact.dag_blocks_size {
        let move_back = fact.ghost_path_move_back.saturating_add(1);
        let mut ghost_index = if fact.ghost_path.len() as u64 >= move_back {
            fact.ghost_path.len() - move_back as usize
        } else {
            0
        };
        while ghost_index < fact.ghost_path.len() - 1
            && fact.ghost_path[ghost_index] == fact.last_period_dag_anchor_hash
        {
            ghost_index += 1;
        }
        fact.ghost_path[ghost_index]
    } else {
        fact.ghost_path[(fact.dag_blocks_size - 1) as usize]
    };

    if dag_block_hash == fact.dag_genesis_hash {
        return H256::zero();
    }

    if dag_block_hash == fact.last_period_dag_anchor_hash {
        if fact.has_non_finalized_fallback {
            dag_block_hash = fact.non_finalized_fallback_hash;
        } else {
            return H256::zero();
        }
    }

    dag_block_hash
}

fn pbft_manager_proposal_closest_anchor(
    ghost_path: &[H256],
    dag_blocks: &[PbftManagerProposalDagBlockFact],
    included: usize,
) -> Option<H256> {
    for block in dag_blocks.iter().take(included).rev() {
        if ghost_path.contains(&block.hash) {
            return Some(block.hash);
        }
    }
    ghost_path.get(1).copied()
}

fn pbft_manager_proposal_clip(
    dag_blocks: &[PbftManagerProposalDagBlockFact],
    pbft_gas_limit: u64,
) -> usize {
    let mut total_weight = 0_u64;
    let mut included = 0_usize;
    for block in dag_blocks {
        let Some(next_weight) = total_weight.checked_add(block.gas_estimation) else {
            break;
        };
        if next_weight > pbft_gas_limit {
            break;
        }
        total_weight = next_weight;
        included += 1;
    }
    included
}

/// Creates a PBFT proposal-construction session.
#[must_use]
pub fn create_pbft_manager_proposal_session(
    fact: PbftManagerProposalInitialFact,
) -> PbftManagerProposalSession {
    let eligible_wallet_indices = fact
        .wallets
        .iter()
        .filter(|wallet| wallet.dpos_eligible && wallet.sortition_valid)
        .map(|wallet| wallet.wallet_index)
        .collect::<Vec<_>>();
    let current_anchor = pbft_manager_proposal_initial_anchor(&fact);

    PbftManagerProposalSession {
        fact,
        eligible_wallet_indices,
        current_anchor,
        requested_anchor: None,
        build_step: None,
        terminal_status: None,
        error_code: String::new(),
    }
}

/// Returns the next action for a proposal-construction session.
#[must_use]
pub fn next_pbft_manager_proposal_session(
    session: &mut PbftManagerProposalSession,
) -> PbftManagerProposalSessionStep {
    if let Some(step) = &session.build_step {
        return step.clone();
    }

    if let Some(status) = session.terminal_status {
        return match status {
            PbftManagerProposalStatus::NoEligibleWallet
            | PbftManagerProposalStatus::MissingFinalChainHash
            | PbftManagerProposalStatus::MissingExtraData
            | PbftManagerProposalStatus::MissingDagOrder => {
                pbft_manager_proposal_skip(&session.fact, status, session.error_code.clone())
            }
            PbftManagerProposalStatus::InvalidBridgeFacts => {
                pbft_manager_proposal_contract_error(session.error_code.clone())
            }
            PbftManagerProposalStatus::Active | PbftManagerProposalStatus::BuildReady => {
                pbft_manager_proposal_contract_error(
                    "PBFT_MANAGER_PROPOSAL_INVALID_TERMINAL_STATUS",
                )
            }
        };
    }

    if session.fact.period == 0 || session.fact.round == 0 {
        session.terminal_status = Some(PbftManagerProposalStatus::InvalidBridgeFacts);
        session.error_code = "PBFT_MANAGER_PROPOSAL_INVALID_PERIOD_OR_ROUND".to_string();
        return pbft_manager_proposal_contract_error(session.error_code.clone());
    }
    if session.fact.dag_blocks_size == 0 {
        session.terminal_status = Some(PbftManagerProposalStatus::InvalidBridgeFacts);
        session.error_code = "PBFT_MANAGER_PROPOSAL_ZERO_DAG_BLOCKS_SIZE".to_string();
        return pbft_manager_proposal_contract_error(session.error_code.clone());
    }
    if session.eligible_wallet_indices.is_empty() {
        session.terminal_status = Some(PbftManagerProposalStatus::NoEligibleWallet);
        session.error_code = "PBFT_MANAGER_PROPOSAL_NO_ELIGIBLE_WALLET".to_string();
        return pbft_manager_proposal_skip(
            &session.fact,
            PbftManagerProposalStatus::NoEligibleWallet,
            session.error_code.clone(),
        );
    }
    if session.fact.extra_data_required && !session.fact.extra_data_available {
        session.terminal_status = Some(PbftManagerProposalStatus::MissingExtraData);
        session.error_code = "PBFT_MANAGER_PROPOSAL_MISSING_EXTRA_DATA".to_string();
        return pbft_manager_proposal_skip(
            &session.fact,
            PbftManagerProposalStatus::MissingExtraData,
            session.error_code.clone(),
        );
    }
    if !session.fact.final_chain_hash_valid {
        session.terminal_status = Some(PbftManagerProposalStatus::MissingFinalChainHash);
        session.error_code = "PBFT_MANAGER_PROPOSAL_MISSING_FINAL_CHAIN_HASH".to_string();
        return pbft_manager_proposal_skip(
            &session.fact,
            PbftManagerProposalStatus::MissingFinalChainHash,
            session.error_code.clone(),
        );
    }

    if session.current_anchor == H256::zero() {
        let step = pbft_manager_proposal_build(
            &session.fact,
            H256::zero(),
            H256::zero(),
            session.eligible_wallet_indices.clone(),
            0,
            "PBFT_MANAGER_PROPOSAL_NULL_ANCHOR",
        );
        session.build_step = Some(step.clone());
        return step;
    }

    session.requested_anchor = Some(session.current_anchor);
    pbft_manager_proposal_request_order(session.current_anchor)
}

/// Reports one DAG-order response and returns the next proposal step.
#[must_use]
pub fn report_pbft_manager_proposal_dag_order(
    session: &mut PbftManagerProposalSession,
    report: PbftManagerProposalDagOrderReport,
) -> PbftManagerProposalSessionStep {
    let count = report.dag_blocks.len();
    report_local_proposal_order(session, report, count, count)
}

pub(crate) fn report_local_proposal_order(
    session: &mut PbftManagerProposalSession,
    report: PbftManagerProposalDagOrderReport,
    ordinary_prefix: usize,
    extended_prefix: usize,
) -> PbftManagerProposalSessionStep {
    let Some(requested_anchor) = session.requested_anchor else {
        session.terminal_status = Some(PbftManagerProposalStatus::InvalidBridgeFacts);
        session.error_code = "PBFT_MANAGER_PROPOSAL_NO_PENDING_DAG_ORDER".to_string();
        return pbft_manager_proposal_contract_error(session.error_code.clone());
    };
    if report.anchor_hash != requested_anchor {
        session.terminal_status = Some(PbftManagerProposalStatus::InvalidBridgeFacts);
        session.error_code = "PBFT_MANAGER_PROPOSAL_DAG_ORDER_ANCHOR_MISMATCH".to_string();
        return pbft_manager_proposal_contract_error(session.error_code.clone());
    }
    if !report.order_available || report.dag_blocks.is_empty() {
        session.terminal_status = Some(PbftManagerProposalStatus::MissingDagOrder);
        session.error_code = "PBFT_MANAGER_PROPOSAL_MISSING_DAG_ORDER".to_string();
        return pbft_manager_proposal_skip(
            &session.fact,
            PbftManagerProposalStatus::MissingDagOrder,
            session.error_code.clone(),
        );
    }

    let included = pbft_manager_proposal_clip(&report.dag_blocks, session.fact.pbft_gas_limit);
    // The anchor may precede a dependency outside the gas prefix. Keep
    // the strict predecessor search when only the extended order fits
    // the hash target and the full order exceeds gas.
    let hash_prefix = if ordinary_prefix < report.dag_blocks.len() {
        extended_prefix.min(included)
    } else {
        ordinary_prefix
    };
    if hash_prefix < report.dag_blocks.len() {
        // The requested anchor can precede a dependency in the order.
        // Only move back on GHOST and recompute the complete order.
        let ghost = &session.fact.ghost_path;
        if let Some(index) = ghost.iter().position(|hash| *hash == requested_anchor)
            && index > 1
        {
            let earlier = &ghost[1..index];
            let anchor = report.dag_blocks[..hash_prefix.min(included)]
                .iter()
                .rev()
                .find(|block| earlier.contains(&block.hash))
                .map_or(earlier[0], |block| block.hash);
            session.current_anchor = anchor;
            session.requested_anchor = Some(anchor);
            return pbft_manager_proposal_request_order(anchor);
        }
    }
    if included != report.dag_blocks.len() {
        let Some(closest_anchor) = pbft_manager_proposal_closest_anchor(
            &session.fact.ghost_path,
            &report.dag_blocks,
            included,
        ) else {
            session.terminal_status = Some(PbftManagerProposalStatus::InvalidBridgeFacts);
            session.error_code = "PBFT_MANAGER_PROPOSAL_CLOSEST_ANCHOR_MISSING".to_string();
            return pbft_manager_proposal_contract_error(session.error_code.clone());
        };
        if closest_anchor != requested_anchor {
            session.current_anchor = closest_anchor;
            session.requested_anchor = Some(closest_anchor);
            return pbft_manager_proposal_request_order(closest_anchor);
        }
    }

    session.requested_anchor = None;
    let step = pbft_manager_proposal_build(
        &session.fact,
        requested_anchor,
        pbft_manager_order_hash(&report.dag_blocks),
        session.eligible_wallet_indices.clone(),
        included as u64,
        "PBFT_MANAGER_PROPOSAL_READY",
    );
    session.build_step = Some(step.clone());
    step
}

/// Returns the contract-error step for a stale native proposal task.
///
/// The active cursor is not supplied or mutated. Callers use this after a
/// generation mismatch so a concurrent replacement remains fully retryable.
#[must_use]
pub(crate) fn stale_pbft_manager_proposal_session_step() -> PbftManagerProposalSessionStep {
    pbft_manager_proposal_contract_error("PBFT_MANAGER_PROPOSAL_STALE_CURSOR")
}

/// Aborts a proposal session with a stable contract-error status.
#[must_use]
pub fn abort_pbft_manager_proposal_session(
    session: &mut PbftManagerProposalSession,
) -> PbftManagerProposalSessionStep {
    session.terminal_status = Some(PbftManagerProposalStatus::InvalidBridgeFacts);
    session.error_code = "PBFT_MANAGER_PROPOSAL_SESSION_ABORTED".to_string();
    pbft_manager_proposal_contract_error(session.error_code.clone())
}
