//! Selects proposal tips and prepares canonical block construction and signing.

use super::*;

/// Per-tip gas metadata used by DAG block gas validation.
///
/// Missing tips are represented as data so consensus-invalid blocks return the
/// legacy `MissingTip` outcome instead of using error handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagTipGas {
    pub found: bool,
    pub gas_estimation: u64,
}

/// Metadata for one candidate tip in frontier order.
///
/// Inputs:
/// - `hash`: candidate tip hash in frontier order.
/// - `found`: whether live DAG metadata was available for this candidate.
/// - `sender`, `level`, and `gas_estimation`: live block facts used only when
///   `found == true`.
///
/// Missing candidates are data, not errors, because legacy pruning skips them
/// only when tip selection is required. When no pruning is required the block
/// construction planner keeps frontier hashes in their original order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerTipCandidate {
    pub hash: H256,
    pub found: bool,
    pub sender: [u8; 20],
    pub level: u64,
    pub gas_estimation: u64,
}

/// Deterministic tip-selection result for DAG proposal construction.
///
/// `selected` contains the hashes chosen for the proposed block. `skipped_missing`
/// counts missing candidates that were ignored during a pruning run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerTipSelection {
    pub selected: Vec<H256>,
    pub skipped_missing: u64,
}

/// Gas estimates and limits for deciding whether to prune the frontier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerBlockConstructionInput {
    pub frontier_tips: Vec<DagProposerTipCandidate>,
    pub transaction_gas_estimations: Vec<u64>,
    pub pbft_gas_limit: u64,
    pub dag_gas_limit: u64,
    pub max_tips: u16,
}

/// Construction inputs when the proposer must load tip metadata from storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerStorageBlockConstructionInput {
    pub frontier_tips: Vec<H256>,
    pub transaction_gas_estimations: Vec<u64>,
    pub pbft_gas_limit: u64,
    pub dag_gas_limit: u64,
    pub max_tips: u16,
}

/// Candidate hashes and limits for selection from stored blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerStorageTipSelectionInput {
    pub frontier_tips: Vec<H256>,
    pub gas_limit: u64,
    pub max_tips: u16,
}

/// The block gas estimate uses wrapping addition. When `pruned_tips` is
/// false, the selected tips preserve the original frontier order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerBlockConstructionPlan {
    pub selected_tips: Vec<H256>,
    pub block_gas_estimation: u64,
    pub pruned_tips: bool,
    pub skipped_missing_tips: u64,
}

/// Fields fixed before the proposer computes the signing hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerBlockIntentInput {
    pub pivot: H256,
    pub level: u64,
    pub timestamp: u64,
    pub vdf_rlp: Vec<u8>,
    pub selected_tips: Vec<H256>,
    pub transaction_hashes: Vec<H256>,
    pub block_gas_estimation: u64,
}

/// The signing hash covers the canonical unsigned fields in protocol order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerUnsignedBlockIntent {
    pub pivot: H256,
    pub level: u64,
    pub timestamp: u64,
    pub vdf_rlp: Vec<u8>,
    pub selected_tips: Vec<H256>,
    pub transaction_hashes: Vec<H256>,
    pub block_gas_estimation: u64,
    pub signing_hash: H256,
}

/// The signature must be a 65-byte recoverable ECDSA signature over
/// `intent.signing_hash`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerSignedBlockIntentInput {
    pub intent: DagProposerUnsignedBlockIntent,
    pub signature: Vec<u8>,
}

/// The block hash covers the complete eight-field signed DAG block RLP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerSignedBlockIntent {
    pub block_rlp: Vec<u8>,
    pub block_hash: H256,
}

/// Selects DAG proposer tips from caller-provided tip metadata.
///
/// The planner preserves legacy proposer policy:
/// - missing candidates are skipped and counted
/// - found candidates from unique proposers are considered before duplicate
///   proposer candidates
/// - each group is ordered by descending level with stable input-order ties
/// - selection stops before exceeding `gas_limit` or `max_tips`
pub fn plan_dag_proposer_tip_selection(
    candidates: Vec<DagProposerTipCandidate>,
    gas_limit: u64,
    max_tips: u16,
) -> DagProposerTipSelection {
    let skipped_missing = candidates
        .iter()
        .filter(|candidate| !candidate.found)
        .count() as u64;
    let found = candidates
        .into_iter()
        .enumerate()
        .filter(|(_, candidate)| candidate.found)
        .collect::<Vec<_>>();

    let mut proposer_counts = BTreeMap::<[u8; 20], usize>::new();
    for (_, candidate) in &found {
        *proposer_counts.entry(candidate.sender).or_default() += 1;
    }

    let mut unique = Vec::new();
    let mut duplicate = Vec::new();
    for candidate in found {
        if proposer_counts
            .get(&candidate.1.sender)
            .copied()
            .unwrap_or_default()
            > 1
        {
            duplicate.push(candidate);
        } else {
            unique.push(candidate);
        }
    }

    unique.sort_by_key(|(position, candidate)| (Reverse(candidate.level), *position));
    duplicate.sort_by_key(|(position, candidate)| (Reverse(candidate.level), *position));

    let mut selected = Vec::new();
    let mut gas_used = 0_u64;
    for (_, candidate) in unique.into_iter().chain(duplicate) {
        gas_used = gas_used.saturating_add(candidate.gas_estimation);
        if gas_used > gas_limit || selected.len() == usize::from(max_tips) {
            break;
        }
        selected.push(candidate.hash);
    }

    DagProposerTipSelection {
        selected,
        skipped_missing,
    }
}

/// Sums transaction gas estimates and selects tips. A zero DAG gas limit
/// forces pruning. The gas sum and remaining PBFT budget use wrapping
/// arithmetic for compatibility.
pub fn plan_dag_proposer_block_construction(
    input: DagProposerBlockConstructionInput,
) -> DagProposerBlockConstructionPlan {
    let block_gas_estimation = input
        .transaction_gas_estimations
        .iter()
        .fold(0_u64, |sum, gas| sum.wrapping_add(*gas));

    let frontier_tip_count = input.frontier_tips.len();
    let max_tips = usize::from(input.max_tips);
    let pruned_tips = frontier_tip_count > max_tips
        || exceeds_pbft_dag_count(
            frontier_tip_count as u64,
            input.dag_gas_limit,
            input.pbft_gas_limit,
        );

    if pruned_tips {
        let selection = plan_dag_proposer_tip_selection(
            input.frontier_tips,
            input.pbft_gas_limit.wrapping_sub(block_gas_estimation),
            input.max_tips,
        );
        return DagProposerBlockConstructionPlan {
            selected_tips: selection.selected,
            block_gas_estimation,
            pruned_tips: true,
            skipped_missing_tips: selection.skipped_missing,
        };
    }

    DagProposerBlockConstructionPlan {
        selected_tips: input
            .frontier_tips
            .into_iter()
            .map(|candidate| candidate.hash)
            .collect(),
        block_gas_estimation,
        pruned_tips: false,
        skipped_missing_tips: 0,
    }
}

/// Plans DAG proposer block construction using tip metadata loaded from Rust storage.
///
/// Pruning skips missing rows. Malformed blocks and signatures that fail
/// sender recovery cause an error.
pub fn plan_dag_proposer_block_construction_from_storage(
    storage: &Storage,
    input: DagProposerStorageBlockConstructionInput,
) -> Result<DagProposerBlockConstructionPlan> {
    let frontier_tips = dag_proposer_tip_candidates_from_storage(storage, input.frontier_tips)?;

    Ok(plan_dag_proposer_block_construction(
        DagProposerBlockConstructionInput {
            frontier_tips,
            transaction_gas_estimations: input.transaction_gas_estimations,
            pbft_gas_limit: input.pbft_gas_limit,
            dag_gas_limit: input.dag_gas_limit,
            max_tips: input.max_tips,
        },
    ))
}

/// Selects DAG proposer tips using metadata loaded from Rust storage.
///
/// Skip missing rows. Fail if a stored block cannot be decoded or its
/// sender cannot be recovered.
pub fn plan_dag_proposer_tip_selection_from_storage(
    storage: &Storage,
    input: DagProposerStorageTipSelectionInput,
) -> Result<DagProposerTipSelection> {
    let candidates = dag_proposer_tip_candidates_from_storage(storage, input.frontier_tips)?;
    Ok(plan_dag_proposer_tip_selection(
        candidates,
        input.gas_limit,
        input.max_tips,
    ))
}

fn dag_proposer_tip_candidates_from_storage(
    storage: &Storage,
    frontier_tips: Vec<H256>,
) -> Result<Vec<DagProposerTipCandidate>> {
    let mut candidates = Vec::with_capacity(frontier_tips.len());
    for hash in frontier_tips {
        let lookup = load_dag_block_from_storage(storage, hash)?;
        if !lookup.found {
            candidates.push(DagProposerTipCandidate {
                hash,
                found: false,
                sender: [0; 20],
                level: 0,
                gas_estimation: 0,
            });
            continue;
        }

        let block = DagBlock::try_from(DagBlockRlp::new(&lookup.block_rlp))
            .with_context(|| format!("DAG_PROPOSER_TIP_RLP_DECODE: {hash:?}"))?;
        let sender = block
            .recover_sender()
            .with_context(|| format!("DAG_PROPOSER_TIP_SENDER_RECOVERY: {hash:?}"))?;
        candidates.push(DagProposerTipCandidate {
            hash,
            found: true,
            sender: sender.0,
            level: block.level,
            gas_estimation: block.gas_estimation,
        });
    }
    Ok(candidates)
}

/// Computes the signing hash before the proposer requests a signature.
pub fn plan_dag_proposer_block_intent(
    input: DagProposerBlockIntentInput,
) -> DagProposerUnsignedBlockIntent {
    let block = DagBlock {
        pivot: input.pivot,
        level: input.level,
        timestamp: input.timestamp,
        vdf: input.vdf_rlp,
        tips: input.selected_tips,
        transactions: input.transaction_hashes,
        signature: [0; 65],
        gas_estimation: input.block_gas_estimation,
    };
    let signing_hash = block.signing_hash();
    DagProposerUnsignedBlockIntent {
        pivot: block.pivot,
        level: block.level,
        timestamp: block.timestamp,
        vdf_rlp: block.vdf,
        selected_tips: block.tips,
        transaction_hashes: block.transactions,
        block_gas_estimation: block.gas_estimation,
        signing_hash,
    }
}

/// Encodes the signed block and hashes its bytes. The signature must recover
/// a sender for the supplied signing hash. The caller must check that the
/// sender is the expected proposer before it adds the block.
pub fn finalize_dag_proposer_signed_block_intent(
    input: DagProposerSignedBlockIntentInput,
) -> Result<DagProposerSignedBlockIntent> {
    ensure!(
        input.signature.len() == 65,
        "DAG_PROPOSER_BLOCK_INTENT_SIGNATURE_LENGTH"
    );
    let mut signature = [0u8; 65];
    signature.copy_from_slice(&input.signature);
    let block = DagBlock {
        pivot: input.intent.pivot,
        level: input.intent.level,
        timestamp: input.intent.timestamp,
        vdf: input.intent.vdf_rlp,
        tips: input.intent.selected_tips,
        transactions: input.intent.transaction_hashes,
        signature,
        gas_estimation: input.intent.block_gas_estimation,
    };
    ensure!(
        block.signing_hash() == input.intent.signing_hash,
        "DAG_PROPOSER_BLOCK_INTENT_SIGNING_HASH_MISMATCH"
    );
    rustaxa_types::recover_address(&block.signature, &input.intent.signing_hash)
        .context("DAG_PROPOSER_SIGNATURE_RECOVERY")?;
    let block_rlp = rustaxa_types::codec::rlp::dag::encode_signed_dag_block(&block);
    let block_hash = keccak256(&block_rlp);
    Ok(DagProposerSignedBlockIntent {
        block_rlp,
        block_hash,
    })
}

pub(super) fn exceeds_pbft_dag_count(
    tips_count: u64,
    dag_gas_limit: u64,
    pbft_gas_limit: u64,
) -> bool {
    let Some(max_dag_blocks) = pbft_gas_limit.checked_div(dag_gas_limit) else {
        return true;
    };
    tips_count.saturating_add(1) > max_dag_blocks
}
