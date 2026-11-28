//! DAG level indexes, proposal-period mapping, and Pillar data.

use super::*;

use std::collections::BTreeMap;

pub(super) fn report(
    storage: &Storage,
    last_period: u64,
    last_anchor: H256,
    target_anchors: &[H256],
    nonfinalized: &BTreeMap<u64, Vec<Vec<u8>>>,
) -> Result<Vec<u64>> {
    println!();
    print_section("7. DAG BLOCKS LEVEL INDEX (last 10 levels)");
    let last_dag_level = storage.dag().last_level()?;
    println!("  Last indexed DAG level: {last_dag_level}");
    let check_start = if last_dag_level > 9 {
        last_dag_level - 9
    } else {
        1
    };
    for lvl in check_start..=last_dag_level {
        let blocks = storage.dag().hashes_at_level(lvl)?;
        println!("    Level {lvl}: {} block(s)", blocks.len());
    }

    // Check for gaps in recent levels
    println!();
    print_section("8. DAG LEVEL GAP ANALYSIS (last 100 levels)");
    let gap_start = if last_dag_level > 99 {
        last_dag_level - 99
    } else {
        1
    };
    let mut gaps = Vec::new();
    for lvl in gap_start..=last_dag_level {
        let blocks = storage.dag().hashes_at_level(lvl)?;
        if blocks.is_empty() {
            gaps.push(lvl);
        }
    }
    if gaps.is_empty() {
        println!("  No gaps found in last 100 levels");
    } else {
        println!(
            "  Found {} empty levels: {:?}",
            gaps.len(),
            &gaps[..gaps.len().min(20)]
        );
    }

    println!();
    print_section("9. ANCHOR BLOCK ANALYSIS");
    // Analyze the last finalized anchor
    if !last_anchor.is_zero() {
        println!("  Last finalized anchor:");
        analyze_dag_block(storage, last_anchor, "    ")?;
    } else {
        println!("  Last finalized anchor: null (empty PBFT block)");
    }

    // Analyze target anchors from proposed blocks for the next period
    for anchor in target_anchors {
        println!("  Target anchor (proposed for period {}):", last_period + 1);
        analyze_dag_block(storage, *anchor, "    ")?;
    }

    println!();
    print_section("10. PROPOSAL PERIOD LEVEL MAP (around target period)");
    let target_period = last_period + 1;
    // Find the DAG level that maps to target_period
    // We'll scan a range of the proposal_period_levels_map
    println!("  Target period: {target_period}");
    println!("  Checking proposal levels near target...");

    // Use the last_dag_level as a reference and scan backward
    let scan_start = if last_dag_level > 200 {
        last_dag_level - 200
    } else {
        1
    };
    let mut found_levels_for_target = Vec::new();
    let mut found_levels_nearby = Vec::new();
    for lvl in scan_start..=last_dag_level {
        if let Some(period) = storage.dag().proposal_period_at_level(lvl)? {
            if period == target_period {
                found_levels_for_target.push(lvl);
            }
            if period >= target_period.saturating_sub(2) && period <= target_period + 2 {
                found_levels_nearby.push((lvl, period));
            }
        }
    }
    if !found_levels_for_target.is_empty() {
        println!(
            "  DAG levels mapping to period {target_period}: {:?}",
            found_levels_for_target
        );
    } else {
        println!("  No DAG levels found mapping to period {target_period}");
    }
    if !found_levels_nearby.is_empty() {
        println!("  Nearby level→period mappings:");
        for (lvl, period) in &found_levels_nearby {
            let blocks = storage.dag().hashes_at_level(*lvl)?;
            let nonfinalized_at = nonfinalized.get(lvl).map(|v| v.len()).unwrap_or(0);
            println!(
                "    Level {lvl} → period {period} (indexed: {} blocks, nonfinalized: {nonfinalized_at})",
                blocks.len()
            );
        }
    }

    println!();
    print_section("11. PILLAR CHAIN STATE");
    match storage.pillar().current_data_rlp()? {
        Some(data) => {
            let rlp = Rlp::new(&data);
            println!(
                "  Current pillar block data: {} RLP items, {} bytes",
                rlp.item_count().unwrap_or(0),
                data.len()
            );
        }
        None => println!("  No current pillar block data"),
    }
    match storage.pillar().latest_rlp()? {
        Some(data) => println!("  Latest pillar block: {} bytes", data.len()),
        None => println!("  No latest pillar block"),
    }
    Ok(found_levels_for_target)
}
