//! Consistency checks and the diagnostic summary.

use super::*;

use super::chain::ChainReport;

pub(super) fn report(
    storage: &Storage,
    chain: &ChainReport,
    total_nonfinalized: usize,
    found_levels_for_target: &[u64],
) -> Result<()> {
    let ChainReport {
        last_period,
        pbft_chain_size,
        round,
        step,
        by_period,
        target_anchors,
        ..
    } = chain;
    let target_period = last_period + 1;
    println!();
    print_section("12. DIAGNOSIS SUMMARY");
    println!();
    println!("  Last finalized period:  {last_period}");
    println!("  PBFT chain size:        {pbft_chain_size}");
    println!("  Next expected period:   {}", last_period + 1);
    println!("  Target period (proposed): {target_period}");
    println!("  PBFT round:             {:?}", round);
    println!("  PBFT step:              {:?}", step);
    println!("  Non-finalized DAG:      {total_nonfinalized} blocks");
    println!(
        "  Stale proposed blocks:  {} (from old periods)",
        by_period
            .iter()
            .filter(|(p, _)| **p < target_period)
            .map(|(_, v)| v.len())
            .sum::<usize>()
    );
    println!(
        "  Current proposed blocks: {}",
        by_period.get(&target_period).map(|v| v.len()).unwrap_or(0)
    );
    println!();

    // Check consistency
    let mut issues = Vec::new();
    let mut ok_items = Vec::new();

    if last_period != pbft_chain_size {
        issues.push(format!("final_chain_meta period ({last_period}) != pbft_chain size ({pbft_chain_size}) — possible incomplete finalization"));
    } else {
        ok_items.push(format!(
            "PBFT chain size matches final_chain_meta ({last_period})"
        ));
    }

    if total_nonfinalized == 0 {
        issues.push(
            "NO non-finalized DAG blocks — anchor cannot be loaded into DAG graph".to_string(),
        );
    } else {
        ok_items.push(format!(
            "{total_nonfinalized} non-finalized DAG blocks present"
        ));
    }

    if found_levels_for_target.is_empty() {
        issues.push(format!("No proposal_period_levels_map entry for period {target_period} — DAG level mapping incomplete"));
    } else {
        ok_items.push(format!(
            "Proposal period map exists for period {target_period}"
        ));
    }

    for anchor in target_anchors {
        let exists = storage.dag().exists(*anchor)?;
        if exists {
            ok_items.push(format!("Target anchor {} exists in DB", h256_short(anchor)));
        } else {
            issues.push(format!(
                "Target anchor {} MISSING from DB",
                h256_short(anchor)
            ));
        }
    }

    let stale_count: usize = by_period
        .iter()
        .filter(|(p, _)| **p < target_period)
        .map(|(_, v)| v.len())
        .sum();
    if stale_count > 0 {
        let stale_periods: Vec<_> = by_period
            .keys()
            .filter(|&&p| p < target_period)
            .copied()
            .collect();
        issues.push(format!("{stale_count} stale proposed blocks from old periods {stale_periods:?} — should be cleaned up"));
    }

    if round.unwrap_or(0) > 5 {
        issues.push(format!(
            "PBFT round {} is high — consensus is stuck cycling",
            round.unwrap_or(0)
        ));
    }

    println!("  Issues found: {}", issues.len());
    for issue in &issues {
        println!("  ⚠ {issue}");
    }
    println!();
    println!("  OK checks: {}", ok_items.len());
    for item in &ok_items {
        println!("  ✓ {item}");
    }

    println!();
    println!("  Root cause analysis:");
    println!("  → recoverDag() processes non-finalized blocks level by level.");
    println!(
        "    Within each level, if any block fails validation, `break` skips remaining blocks at THAT level."
    );
    println!("    (The break only exits the inner loop, not the outer level loop.)");
    println!();
    println!("  → Validation checks in recoverDag (any failure → break for that level):");
    println!("    1. Block already finalized (dag_block_period exists)");
    println!(
        "    2. Proposal period mapping missing (getProposalPeriodForDagLevel = Seek, not exact)"
    );
    println!("    3. VRF key missing for sender at proposal period");
    println!("    4. VDF verification failure (InvalidVdfSortition exception)");
    println!(
        "    5. pivotAndTipsAvailable fails (pivot/tip not found via getDagBlock = DB + cache)"
    );
    println!("    6. addDagBlock fails (should not happen with save=false)");
    println!();
    println!("  → If the target anchor or its pivot block fail checks 3 or 4 (VDF/VRF),");
    println!("    the anchor is never added to the in-memory DAG graph.");
    println!("  → computeOrder() then returns null_vertex → 'Create period anchor failed'.");
    println!("  → This cascades to 'Missing dag blocks' and PBFT consensus failure.");
    println!();
    println!("  Note: Checks 3-4 (VRF key, VDF) cannot be verified from this tool — they");
    println!("  require chain state access. If all other checks pass, VDF/VRF failure is the");
    println!("  most likely root cause. Check node logs for 'failed on VDF verification' or");
    println!("  'missing VRF key' near the stuck period.");
    Ok(())
}
