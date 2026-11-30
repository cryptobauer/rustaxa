//! Sortition parameters and proposal-period lookup at the proposed anchor.

use super::*;

use super::recovery::{BlocksByHash, BlocksByLevel};

pub(super) fn report(
    storage: &Storage,
    target_anchor: H256,
    target_anchor_level: u64,
    blocks_by_level: &BlocksByLevel,
    all_nonfinalized: &BlocksByHash<'_>,
) -> Result<()> {
    println!();
    print_section("6d. VDF/SORTITION DATA FOR TARGET ANCHOR");
    if !target_anchor.is_zero() && target_anchor_level > 0 {
        let propose_period = storage
            .dag()
            .proposal_period_at_level(target_anchor_level)?;
        println!("  Proposal period for level {target_anchor_level} (Seek): {propose_period:?}");

        if let Some(pp) = propose_period {
            // Check sortition params
            let sp = storage.metadata().params_change_for_period_rlp(pp)?;
            match &sp {
                Some(data) => println!(
                    "  Sortition params change at/before period {pp}: {} bytes RLP",
                    data.len()
                ),
                None => println!("  ⚠ No sortition params change found at/before period {pp}"),
            }

            // Check period block hash (getPeriodBlockHash reads PBFT block for that period)
            let pd_raw = storage.period().data_raw(pp)?;
            if !pd_raw.is_empty() {
                let period_rlp = Rlp::new(&pd_raw);
                let pbft_rlp = period_rlp.at(PBFT_BLOCK_POS)?;
                let pbft_block_hash = keccak256(pbft_rlp.as_raw());
                println!("  Period block hash for period {pp}: {pbft_block_hash:?}");

                // Reconstruct the VRF input: RLP(level) || RLP(period_block_hash)
                // This is what makeVrfInput(level, period_block_hash) produces
                let mut vrf_input = Vec::new();
                // RLP encode level (uint64)
                let level_rlp = rlp::encode(&target_anchor_level);
                vrf_input.extend_from_slice(&level_rlp);
                // RLP encode hash (H256 = 32 bytes)
                let hash_rlp = rlp::encode(&pbft_block_hash);
                vrf_input.extend_from_slice(&hash_rlp);
                let vrf_input_hex = hex_encode(&vrf_input);
                println!("  Reconstructed VRF input: {vrf_input_hex}");
                println!(
                    "  (Compare with error log VRF input to check if propose_period resolved correctly)"
                );
            } else {
                println!("  ⚠ Period data MISSING for period {pp}");
            }

            // Also check the PREVIOUS period — maybe the block was created with that
            if pp > 0 {
                let prev_pp = pp - 1;
                let prev_raw = storage.period().data_raw(prev_pp)?;
                if !prev_raw.is_empty() {
                    let prev_period_rlp = Rlp::new(&prev_raw);
                    let prev_pbft_rlp = prev_period_rlp.at(PBFT_BLOCK_POS)?;
                    let prev_hash = keccak256(prev_pbft_rlp.as_raw());
                    let mut alt_vrf_input = Vec::new();
                    let level_rlp = rlp::encode(&target_anchor_level);
                    alt_vrf_input.extend_from_slice(&level_rlp);
                    let hash_rlp = rlp::encode(&prev_hash);
                    alt_vrf_input.extend_from_slice(&hash_rlp);
                    let alt_hex = hex_encode(&alt_vrf_input);
                    println!();
                    println!("  Alternative: if propose_period was {prev_pp} instead:");
                    println!("    Period block hash for period {prev_pp}: {prev_hash:?}");
                    println!("    VRF input would be: {alt_hex}");
                }
            }

            // CRITICAL CHECK: Seek(target_level + 1) simulates what the map returned
            // BEFORE the finalization of period {pp} inserted the entry at exactly target_level.
            // If a map entry was added at key=target_level during finalization, the ORIGINAL
            // lookup when the block was created would have found the NEXT entry instead.
            let seek_next = storage
                .dag()
                .proposal_period_at_level(target_anchor_level + 1)?;
            if let Some(next_pp) = seek_next {
                println!();
                println!(
                    "  CRITICAL: Seek(level+1) = period {next_pp} (pre-finalization lookup simulation)"
                );
                let next_raw = storage.period().data_raw(next_pp)?;
                if !next_raw.is_empty() {
                    let next_period_rlp = Rlp::new(&next_raw);
                    let next_pbft_rlp = next_period_rlp.at(PBFT_BLOCK_POS)?;
                    let next_hash = keccak256(next_pbft_rlp.as_raw());
                    let mut next_vrf_input = Vec::new();
                    let level_rlp = rlp::encode(&target_anchor_level);
                    next_vrf_input.extend_from_slice(&level_rlp);
                    let hash_rlp = rlp::encode(&next_hash);
                    next_vrf_input.extend_from_slice(&hash_rlp);
                    let next_hex = hex_encode(&next_vrf_input);
                    println!("    Period block hash for period {next_pp}: {next_hash:?}");
                    println!("    VRF input would be: {next_hex}");
                    if next_pp != pp {
                        println!(
                            "    ⚠ PROPOSE_PERIOD MISMATCH: Seek(level)={pp} vs Seek(level+1)={next_pp}"
                        );
                        println!(
                            "    → This means finalization of period {pp} inserted map entry at key {target_anchor_level},"
                        );
                        println!(
                            "      changing the Seek result for this level. The block was likely created with period {next_pp}."
                        );
                    }
                }
            }

            // Check the last few sortition params changes to see if params changed recently
            let recent_sp = storage.metadata().last_sortition_params_changes_rlp(3)?;
            println!();
            println!("  Last {} sortition params changes:", recent_sp.len());
            for (i, sp_rlp) in recent_sp.iter().enumerate() {
                let rlp = Rlp::new(sp_rlp);
                // SortitionParamsChange RLP: [period, params_data...]
                let sp_period: u64 = rlp.val_at(0).unwrap_or(0);
                println!("    [{i}] period: {sp_period}, {} bytes RLP", sp_rlp.len());
            }
        }

        // Dump VDF bytes from the target anchor block
        if let Some(blk) = all_nonfinalized.get(&target_anchor) {
            println!();
            println!("  Target anchor VDF data: {} bytes", blk.vdf.len());
            if !blk.vdf.is_empty() {
                println!(
                    "    First 20 bytes hex: {}",
                    hex_encode(&blk.vdf[..blk.vdf.len().min(20)])
                );
            }
        }

        // Check blocks at adjacent levels to see if they share the same proposal period
        println!();
        println!("  Proposal period lookup for each non-finalized level (Seek semantics):");
        for (lvl, blocks) in blocks_by_level {
            let pp = storage.dag().proposal_period_at_level(*lvl)?;
            let pp_str = match pp {
                Some(p) => format!("period {p}"),
                None => "⚠ NONE (Seek past end)".to_string(),
            };
            let has_target = blocks.iter().any(|(h, _)| *h == target_anchor);
            let marker = if has_target {
                " ← target anchor level"
            } else {
                ""
            };
            println!(
                "    Level {lvl}: {pp_str}{marker} ({} blocks)",
                blocks.len()
            );
        }

        // Dump the proposal_period_levels_map entries around the target level
        println!();
        println!("  Proposal period map entries (raw Seek walk around target level):");
        // Scan entries starting from a level well below the target
        let scan_from = target_anchor_level.saturating_sub(200);
        let mut seen = 0;
        let mut prev_key = 0u64;
        for res in storage.iter(Column::ProposalPeriodLevelsMap) {
            let (key, value) = res?;
            if key.len() == 8 && value.len() == 8 {
                let mut k = [0u8; 8];
                let mut v = [0u8; 8];
                k.copy_from_slice(&key);
                v.copy_from_slice(&value);
                let map_level = u64::from_le_bytes(k);
                let map_period = u64::from_le_bytes(v);
                // Show entries near our target
                if map_level >= scan_from && map_level <= target_anchor_level + 200 {
                    let gap = if prev_key > 0 {
                        format!(" (gap: {} levels)", map_level - prev_key)
                    } else {
                        String::new()
                    };
                    let marker = if map_level == target_anchor_level {
                        " ← EXACT target level"
                    } else if map_level > target_anchor_level && seen == 0 {
                        " ← first entry ABOVE target"
                    } else {
                        ""
                    };
                    if map_level > target_anchor_level {
                        seen += 1;
                    }
                    println!("    map[{map_level}] = period {map_period}{gap}{marker}");
                    if seen > 5 {
                        break;
                    }
                }
                if map_level >= scan_from {
                    prev_key = map_level;
                }
            }
        }
    } else {
        println!("  No target anchor to analyze");
    }
    Ok(())
}
