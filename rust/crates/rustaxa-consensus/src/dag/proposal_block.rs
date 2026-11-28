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

/// C++-materialized DAG tip metadata used by the Rust proposer planner.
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

/// Inputs for Rust-owned DAG block construction planning.
///
/// The planner owns only deterministic policy: transaction gas summation,
/// deciding whether frontier tips must be pruned, and selecting tips when
/// pruning is required. C++ remains the temporary live object boundary for
/// transaction objects, VDF proof objects, and final `DagBlock` construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerBlockConstructionInput {
    pub frontier_tips: Vec<DagProposerTipCandidate>,
    pub transaction_gas_estimations: Vec<u64>,
    pub pbft_gas_limit: u64,
    pub dag_gas_limit: u64,
    pub max_tips: u16,
}

/// Storage-backed inputs for Rust-owned DAG block construction planning.
///
/// C++ supplies only frontier-tip hashes, transaction gas estimates, gas limits, and the legacy max-tip limit. Rust
/// loads tip metadata from `rustaxa-storage` and recovers proposer senders from canonical DAG block RLP before applying
/// the deterministic block-construction planner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerStorageBlockConstructionInput {
    pub frontier_tips: Vec<H256>,
    pub transaction_gas_estimations: Vec<u64>,
    pub pbft_gas_limit: u64,
    pub dag_gas_limit: u64,
    pub max_tips: u16,
}

/// Storage-backed inputs for the legacy DAG proposer tip-selection API.
///
/// C++ supplies only candidate tip hashes and the caller's gas/max-tip bounds.
/// Rust loads stored tip metadata, recovers proposer senders from canonical DAG
/// block RLP, and applies the deterministic tip-selection policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerStorageTipSelectionInput {
    pub frontier_tips: Vec<H256>,
    pub gas_limit: u64,
    pub max_tips: u16,
}

/// Rust DAG block construction plan consumed by the C++ proposer shim.
///
/// `block_gas_estimation` preserves legacy unsigned accumulation behavior with
/// wrapping addition. `pruned_tips` tells the shim whether the selected-tip list
/// came from the pruning policy or from the original frontier order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerBlockConstructionPlan {
    pub selected_tips: Vec<H256>,
    pub block_gas_estimation: u64,
    pub pruned_tips: bool,
    pub skipped_missing_tips: u64,
}

/// Inputs for the Rust-owned DAG proposer block intent.
///
/// These are the final protocol fields selected before proposer signing. The bridge may supply the wall-clock timestamp
/// for production callers, while deterministic tests can pass one explicitly. Rust owns the canonical unsigned block
/// shape and signing hash over those facts.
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

/// Unsigned DAG proposer block intent returned by Rust.
///
/// `signing_hash` is the legacy `DagBlock::sha3(false)` hash over the canonical unsigned block fields. C++ signs this
/// hash temporarily, then returns the recoverable signature to Rust so Rust can produce canonical signed block RLP.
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

/// Inputs for finalizing a signed Rust DAG proposer block intent.
///
/// `signature` must be the 65-byte recoverable ECDSA signature over `intent.signing_hash`, using the legacy C++
/// signature layout. Invalid signature length is reported as an error because it would produce non-canonical block RLP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerSignedBlockIntentInput {
    pub intent: DagProposerUnsignedBlockIntent,
    pub signature: Vec<u8>,
}

/// Canonical signed DAG block bytes and hash produced from a Rust block intent.
///
/// `block_rlp` is the eight-field canonical C++ DAG block RLP. `block_hash` is the legacy hash over that signed RLP and
/// is returned so the C++ shim can verify materialization before executing temporary add-block effects.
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

/// Plans deterministic DAG block construction facts for the proposer runtime.
///
/// C++ supplies live frontier-tip metadata and transaction gas estimates. Rust
/// owns the legacy gas summation and tip-pruning decision so the proposer shim
/// no longer decides these consensus facts around C++ storage/runtime objects.
/// `dag_gas_limit == 0` is treated as requiring tip pruning instead of
/// panicking on division by zero; valid chain configs never use zero here.
pub fn plan_dag_proposer_block_construction(
    input: DagProposerBlockConstructionInput,
) -> DagProposerBlockConstructionPlan {
    let block_gas_estimation = input
        .transaction_gas_estimations
        .iter()
        .fold(0_u64, |sum, gas| sum.wrapping_add(*gas));

    let frontier_tip_count = input.frontier_tips.len();
    let max_tips = usize::from(input.max_tips);
    let pbft_dag_tip_capacity = input
        .pbft_gas_limit
        .checked_div(input.dag_gas_limit)
        .unwrap_or(0);
    let pruned_tips = frontier_tip_count > max_tips
        || (frontier_tip_count as u64).saturating_add(1) > pbft_dag_tip_capacity;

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
/// Missing tip rows are represented as missing candidates and skipped by the underlying proposer-tip planner, preserving
/// the transitional C++ behavior where a null `DagBlock` tip is not selected during pruning. Malformed stored DAG RLP or
/// an unrecoverable stored tip signature returns an error because those indicate corrupted consensus storage rather than
/// a normal proposal decision.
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
/// This is the Rust-owned implementation of the legacy
/// `DagBlockProposer::selectDagBlockTips` compatibility surface. Missing tip
/// rows are skipped, matching the transitional C++ behavior. Malformed stored
/// DAG RLP or unrecoverable stored tip signatures return errors because they
/// indicate corrupted consensus storage.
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

/// Plans the final unsigned DAG proposer block intent.
///
/// Rust owns the canonical block-field ordering and signing hash. The signature itself remains a temporary C++ signer
/// boundary because wallet/secret ownership has not moved to Rust in this slice.
pub fn plan_dag_proposer_block_intent(
    input: DagProposerBlockIntentInput,
) -> DagProposerUnsignedBlockIntent {
    let block = DagBlock {
        pivot: input.pivot,
        level: input.level,
        timestamp: input.timestamp,
        vdf: input.vdf_rlp.clone(),
        tips: input.selected_tips.clone(),
        transactions: input.transaction_hashes.clone(),
        signature: [0; 65],
        gas_estimation: input.block_gas_estimation,
    };
    DagProposerUnsignedBlockIntent {
        pivot: input.pivot,
        level: input.level,
        timestamp: input.timestamp,
        vdf_rlp: input.vdf_rlp,
        selected_tips: input.selected_tips,
        transaction_hashes: input.transaction_hashes,
        block_gas_estimation: input.block_gas_estimation,
        signing_hash: block.signing_hash(),
    }
}

/// Finalizes a Rust DAG proposer block intent after the temporary C++ signer returns a recoverable signature.
///
/// The returned RLP is canonical signed DAG block RLP and is suitable for C++ compatibility materialization,
/// rustaxa-storage persistence, and hash verification. The 65-byte legacy signature must recover a sender for the
/// stored signing hash; address authorization remains the caller's trusted-identity check. This function does not mutate
/// DAG storage or graph state; those effects remain explicit add-block execution work until the runtime owns them.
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
    block
        .recover_sender()
        .context("DAG_PROPOSER_SIGNATURE_RECOVERY")?;
    let block_rlp = encode_dag_block_rlp(&block);
    let block_hash = keccak256(&block_rlp);
    Ok(DagProposerSignedBlockIntent {
        block_rlp,
        block_hash,
    })
}

fn encode_dag_block_rlp(block: &DagBlock) -> Vec<u8> {
    let mut stream = RlpStream::new_list(8);
    stream.append(&block.pivot);
    stream.append(&block.level);
    stream.append(&block.timestamp);
    stream.append(&block.vdf);
    stream.append_list(&block.tips);
    stream.append_list(&block.transactions);
    stream.append(&block.signature.as_ref());
    stream.append(&block.gas_estimation);
    stream.out().to_vec()
}

pub(super) fn keccak256(data: &[u8]) -> H256 {
    let mut out = [0u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(data);
    hasher.finalize(&mut out);
    H256(out)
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
