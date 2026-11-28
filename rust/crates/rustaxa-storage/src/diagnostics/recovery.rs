//! Non-finalized DAG recovery and pivot checks.

use super::*;

use std::collections::BTreeMap;

pub(super) type BlocksByLevel = BTreeMap<u64, Vec<(H256, rustaxa_types::DagBlock)>>;
pub(super) type BlocksByHash<'a> = HashMap<H256, &'a rustaxa_types::DagBlock>;

pub(super) struct DagRecovery {
    pub(super) nonfinalized: BTreeMap<u64, Vec<Vec<u8>>>,
    pub(super) total_nonfinalized: usize,
    pub(super) target_anchor: H256,
    pub(super) target_anchor_level: u64,
    pub(super) blocks_by_level: BlocksByLevel,
}

pub(super) fn report(
    storage: &Storage,
    last_period: u64,
    target_anchors: &[H256],
) -> Result<DagRecovery> {
    println!();
    print_section("6. NON-FINALIZED DAG BLOCKS");
    let nonfinalized = storage.dag().non_finalized()?;
    let total_nonfinalized: usize = nonfinalized.values().map(|v| v.len()).sum();
    println!("  Total non-finalized DAG blocks: {total_nonfinalized}");
    if !nonfinalized.is_empty() {
        let min_level = *nonfinalized.keys().next().unwrap();
        let max_level = *nonfinalized.keys().last().unwrap();
        println!("  Level range: {min_level} .. {max_level}");
        println!("  Number of levels with blocks: {}", nonfinalized.len());

        let levels: Vec<_> = nonfinalized.keys().copied().collect();
        let show_start = if levels.len() > 10 {
            levels.len() - 10
        } else {
            0
        };
        println!("  Recent levels:");
        for &lvl in &levels[show_start..] {
            let blocks = &nonfinalized[&lvl];
            println!("    Level {lvl}: {} blocks", blocks.len());
        }
    }

    // Determine the last mapping boundary level
    let last_mapping_level = find_last_mapping_level(storage, last_period)?;
    println!(
        "  Last proposal_period_levels_map boundary: level {} → period {last_period}",
        last_mapping_level
    );

    println!();
    print_section("6b. RECOVERY SIMULATION (recoverDag)");
    // Simulate what recoverDag would do for each non-finalized block.
    // getNonfinalizedDagBlocks iterates the dag_blocks column by hash key, groups by level.
    // We need to iterate raw to get the hash keys in their actual DB order.
    let target_anchor = if target_anchors.is_empty() {
        H256::zero()
    } else {
        target_anchors[0]
    };
    let mut target_anchor_level = 0u64;

    // Build a map: level → [(hash, DagBlock)] in hash-key iteration order
    let mut blocks_by_level: std::collections::BTreeMap<u64, Vec<(H256, rustaxa_types::DagBlock)>> =
        std::collections::BTreeMap::new();
    for res in storage.iter(Column::DagBlocks) {
        let (key, value) = res?;
        let hash = H256::from_slice(&key);
        match rustaxa_types::DagBlock::try_from(rustaxa_types::codec::rlp::dag::DagBlockRlp::new(
            &value,
        )) {
            Ok(block) => {
                if hash == target_anchor {
                    target_anchor_level = block.level;
                }
                blocks_by_level
                    .entry(block.level)
                    .or_default()
                    .push((hash, block));
            }
            Err(e) => eprintln!("  [debug] Failed to decode block {hash:?}: {e}"),
        }
    }

    if !target_anchor.is_zero() && target_anchor_level > 0 {
        println!("  Target anchor {target_anchor:?}");
        println!("  Target anchor level: {target_anchor_level}");
        println!();

        if let Some(blocks) = blocks_by_level.get(&target_anchor_level) {
            println!("  Blocks at level {target_anchor_level} (in DB iteration order):");
            let mut target_position = 0;
            for (i, (hash, block)) in blocks.iter().enumerate() {
                let is_target = *hash == target_anchor;
                if is_target {
                    target_position = i;
                }
                let marker = if is_target { " ← TARGET ANCHOR" } else { "" };

                // recoverDag check 1: is block "actually finalized"?
                let period_entry = storage.dag().period(*hash);
                let finalized_status = match &period_entry {
                    Ok((p, _)) => format!("⚠ FINALIZED in period {p} (causes break!)"),
                    Err(_) => "non-finalized ✓".to_string(),
                };

                // recoverDag check 2: proposal period exists? (uses Seek = first key >= level)
                let proposal_period = get_proposal_period_seek(storage, block.level)?;
                let pp_status = match proposal_period {
                    Some(pp) => format!("period {pp} ✓"),
                    None => "⚠ NO MAPPING (causes assert+break!)".to_string(),
                };

                // recoverDag check 3: VDF/VRF — we can't verify from Rust, but flag it
                let vdf_note = match proposal_period {
                    Some(pp) => {
                        // Check if period data exists (getPeriodBlockHash reads from period_data)
                        let pd_raw = storage.period().data_raw(pp)?;
                        let hash_status = if !pd_raw.is_empty() {
                            "exists"
                        } else {
                            "MISSING"
                        };
                        format!("(VDF input: period_data for period {pp}: {hash_status})")
                    }
                    None => "(VDF/VRF check: skipped — no proposal period)".to_string(),
                };

                println!("    [{i}] {hash:?}{marker}");
                println!("        finalized check: {finalized_status}");
                println!("        proposal period: {pp_status}");
                println!("        {vdf_note}");
                println!(
                    "        pivot: {pivot}, tips: {tips}",
                    pivot = h256_short(&block.pivot),
                    tips = block.tips.len()
                );
            }

            if target_position > 0 {
                println!();
                println!(
                    "  ⚠ TARGET ANCHOR is at position [{target_position}] — {target_position} block(s) are processed before it"
                );
                println!(
                    "    If any preceding block fails validation, the `break` in recoverDag() skips the target anchor!"
                );
            } else {
                println!();
                println!(
                    "  ✓ TARGET ANCHOR is at position [0] — it's processed first at its level"
                );
            }
        }
    } else if !target_anchor.is_zero() {
        println!("  Target anchor {target_anchor:?} not found in non-finalized blocks");
    } else {
        println!("  No target anchor identified from proposed blocks");
    }

    // Show ALL levels and their recoverDag simulation
    println!();
    println!("  Full recovery simulation (all levels):");
    for (lvl, blocks) in &blocks_by_level {
        let mut would_break = false;
        let mut break_reason = String::new();
        let mut break_at = 0;

        for (i, (hash, _block)) in blocks.iter().enumerate() {
            // Check 1: finalized?
            if let Ok((p, _)) = storage.dag().period(*hash) {
                would_break = true;
                break_reason = format!(
                    "block [{i}] {short} is finalized in period {p}",
                    short = h256_short(hash)
                );
                break_at = i;
                break;
            }
            // Check 2: proposal period? (uses Seek = first key >= level, matching C++)
            match get_proposal_period_seek(storage, *lvl)? {
                Some(_) => {} // OK
                None => {
                    would_break = true;
                    break_reason = format!(
                        "block [{i}] {short} has no proposal period mapping",
                        short = h256_short(hash)
                    );
                    break_at = i;
                    break;
                }
            }
        }

        let has_target = blocks.iter().any(|(h, _)| *h == target_anchor);
        if would_break {
            let skipped = blocks.len() - break_at - 1;
            let target_skipped = if has_target {
                let target_pos = blocks
                    .iter()
                    .position(|(h, _)| *h == target_anchor)
                    .unwrap_or(0);
                target_pos > break_at
            } else {
                false
            };
            let target_marker = if target_skipped {
                " ← TARGET ANCHOR SKIPPED!"
            } else {
                ""
            };
            println!(
                "    Level {lvl}: {count} blocks — ⚠ BREAK at [{break_at}]: {break_reason} (skips {skipped} remaining){target_marker}",
                count = blocks.len()
            );
        } else if has_target {
            println!(
                "    Level {lvl}: {count} blocks — ✓ all pass, target anchor included",
                count = blocks.len()
            );
        } else {
            println!(
                "    Level {lvl}: {count} blocks — ✓ all pass",
                count = blocks.len()
            );
        }
    }

    // Blocks beyond last explicit mapping entry
    let blocks_beyond_mapping: usize = blocks_by_level
        .iter()
        .filter(|(lvl, _)| **lvl > last_mapping_level)
        .map(|(_, blocks)| blocks.len())
        .sum();
    if blocks_beyond_mapping > 0 {
        println!();
        println!("  Note: {blocks_beyond_mapping} blocks at levels > {last_mapping_level}");
        println!("  These use range-query semantics and may still resolve to period {last_period}");
    }

    Ok(DagRecovery {
        nonfinalized,
        total_nonfinalized,
        target_anchor,
        target_anchor_level,
        blocks_by_level,
    })
}

pub(super) fn report_pivot(
    storage: &Storage,
    last_anchor: H256,
    target_anchor: H256,
    target_anchor_level: u64,
    blocks_by_level: &BlocksByLevel,
    all_nonfinalized: &BlocksByHash<'_>,
) {
    println!();
    print_section("6c. PIVOT CHAIN & pivotAndTipsAvailable ANALYSIS");
    // recoverDag() calls pivotAndTipsAvailable(blk) which needs the pivot and all tips
    // to exist in the in-memory DAG or as loadable blocks. But during recovery, only
    // blocks that have ALREADY been added (lower levels first) are in the graph.
    // The anchor is added first with addToDag(anchor, kNullBlockHash, {}, 0, true) — so it's level 0 in the graph.
    // Then non-finalized blocks are added level-by-level.
    // pivotAndTipsAvailable checks if pivot AND tips exist via getDagBlock() — which checks in-memory + DB.
    // BUT addDagBlock (with save=false during recovery) calls pivotAndTipsAvailable which uses getDagBlock.
    // getDagBlock checks: 1) seen_blocks_ cache, 2) nonfinalized DB, 3) finalized DB
    // So the pivot just needs to exist SOMEWHERE in the DB.

    if !target_anchor.is_zero() && target_anchor_level > 0 {
        // Trace the pivot chain from the target anchor
        println!("  Target anchor pivot chain:");
        let mut current = target_anchor;
        let mut depth = 0;
        loop {
            if depth > 10 {
                println!("    ... (truncated)");
                break;
            }
            let block = all_nonfinalized.get(&current);
            match block {
                Some(b) => {
                    let pivot = b.pivot;
                    let _tips_count = b.tips.len();
                    let in_nonfinalized = all_nonfinalized.contains_key(&pivot);
                    let in_finalized = storage.dag().period(pivot).is_ok();
                    let pivot_status = if pivot.is_zero() {
                        "genesis/null".to_string()
                    } else if in_nonfinalized {
                        "non-finalized ✓".to_string()
                    } else if in_finalized {
                        "finalized ✓".to_string()
                    } else {
                        "⚠ MISSING! (pivotAndTipsAvailable would fail)".to_string()
                    };
                    println!("    [{depth}] {current:?}");
                    println!(
                        "        pivot: {pivot} → {pivot_status}",
                        pivot = h256_short(&pivot)
                    );
                    // Check tips too
                    for (ti, tip) in b.tips.iter().enumerate() {
                        let tip_in_nf = all_nonfinalized.contains_key(tip);
                        let tip_in_f = storage.dag().period(*tip).is_ok();
                        let tip_status = if tip_in_nf {
                            "non-finalized ✓"
                        } else if tip_in_f {
                            "finalized ✓"
                        } else {
                            "⚠ MISSING!"
                        };
                        println!(
                            "        tip[{ti}]: {tip} → {tip_status}",
                            tip = h256_short(tip)
                        );
                    }
                    if pivot.is_zero() {
                        break;
                    }
                    current = pivot;
                }
                None => {
                    // Not in non-finalized, check finalized
                    let in_finalized = storage.dag().period(current).is_ok();
                    if in_finalized {
                        println!(
                            "    [{depth}] {current:?} → finalized ✓ (chain ends in finalized data)"
                        );
                    } else {
                        println!(
                            "    [{depth}] {current:?} → ⚠ MISSING from both non-finalized and finalized!"
                        );
                    }
                    break;
                }
            }
            depth += 1;
        }

        // Also check: would the target anchor's pivot be in the graph BEFORE the anchor is processed?
        // recoverDag adds: anchor first (as level 0), then processes non-finalized blocks level by level.
        // The target anchor is NOT the "recovery anchor" (0x861dce07) — it's the proposed anchor for the NEXT period.
        // The recovery anchor is the last finalized anchor which gets added first.
        println!();
        println!("  Recovery anchor (last finalized): {last_anchor:?}");
        println!(
            "  The recovery code adds this anchor first, then processes non-finalized blocks."
        );
        println!("  For the target anchor to be added to the DAG via addDagBlock, its pivot");
        println!("  must exist via getDagBlock (DB lookup, not just in-memory graph).");
        let target_pivot = all_nonfinalized
            .get(&target_anchor)
            .map(|b| b.pivot)
            .unwrap_or(H256::zero());
        if !target_pivot.is_zero() {
            let pivot_in_nonfinalized = all_nonfinalized.contains_key(&target_pivot);
            let pivot_in_finalized = storage.dag().period(target_pivot).is_ok();
            // Check the pivot's level — it must be processed BEFORE the target anchor's level
            let pivot_level = all_nonfinalized.get(&target_pivot).map(|b| b.level);
            println!("  Target anchor pivot: {target_pivot:?}");
            println!("    In non-finalized DB: {pivot_in_nonfinalized}");
            println!("    In finalized DB: {pivot_in_finalized}");
            if let Some(pl) = pivot_level {
                println!("    Pivot level: {pl} (target anchor level: {target_anchor_level})");
                if pl >= target_anchor_level {
                    println!("    ⚠ Pivot level >= anchor level — ordering issue!");
                } else {
                    println!("    ✓ Pivot level < anchor level — will be processed first");
                }
                // Check if the pivot's level had a break
                if let Some(pblocks) = blocks_by_level.get(&pl) {
                    let pivot_present = pblocks.iter().any(|(h, _)| *h == target_pivot);
                    println!(
                        "    Pivot present at its level in non-finalized iteration: {pivot_present}"
                    );
                }
            }
        }
    }
}
