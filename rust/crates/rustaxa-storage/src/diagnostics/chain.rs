//! Database, finalized head, and recent PBFT proposals.

use super::*;

pub(super) type ProposedBlocks = HashMap<u64, Vec<(H256, H256, H256, u64)>>;

pub(super) struct ChainReport {
    pub(super) last_period: u64,
    pub(super) pbft_chain_size: u64,
    pub(super) last_anchor: H256,
    pub(super) round: Option<u32>,
    pub(super) step: Option<u32>,
    pub(super) by_period: ProposedBlocks,
    pub(super) target_anchors: Vec<H256>,
}

pub(super) fn report(storage: &Storage) -> Result<ChainReport> {
    println!();
    print_section("1. DATABASE STATUS FIELDS");
    let dag_blk_count = storage
        .metadata()
        .status_field(StatusField::DagBlkCount as u8)?;
    let dag_edge_count = storage
        .metadata()
        .status_field(StatusField::DagEdgeCount as u8)?;
    let executed_dag_blk_count = storage
        .metadata()
        .status_field(StatusField::ExecutedBlkCount as u8)?;
    let executed_trx_count = storage
        .metadata()
        .status_field(StatusField::ExecutedTrxCount as u8)?;
    let trx_count = storage
        .metadata()
        .status_field(StatusField::TrxCount as u8)?;
    let db_major = storage
        .metadata()
        .status_field(StatusField::DbMajorVersion as u8)?;
    let db_minor = storage
        .metadata()
        .status_field(StatusField::DbMinorVersion as u8)?;
    println!("  DB version:              {db_major}.{db_minor}");
    println!(
        "  Executed DAG blocks:     {executed_dag_blk_count} (cumulative finalized DAG blocks)"
    );
    println!("  Executed txns:           {executed_trx_count}");
    println!("  Non-finalized txn count: {trx_count}");
    println!("  DAG block count:         {dag_blk_count}");
    println!("  DAG edge count:          {dag_edge_count}");

    println!();
    print_section("2. LAST FINALIZED PERIOD");
    // Read from final_chain_meta (key LAST_NUMBER=1) — this is the actual last finalized block number
    let last_period = read_last_block_number(storage)?;
    println!("  Last finalized period (final_chain_meta): {last_period}");

    // Also read PBFT chain head from pbft_head (key = zero hash = JSON)
    let (pbft_chain_size, pbft_last_hash) = read_pbft_chain_head(storage)?;
    println!("  PBFT chain size (pbft_head):              {pbft_chain_size}");
    println!("  PBFT last block hash:                     {pbft_last_hash:?}");
    if last_period != pbft_chain_size {
        println!(
            "  ⚠ MISMATCH: final_chain_meta ({last_period}) != pbft_chain size ({pbft_chain_size})"
        );
    }

    // Read the last few period_data entries
    println!();
    print_section("3. RECENT FINALIZED PERIODS (last 5)");
    let start = if last_period > 4 { last_period - 4 } else { 1 };
    let mut last_anchor = H256::zero();
    for p in start..=last_period {
        match read_period_summary(storage, p) {
            Ok(Some(summary)) => {
                println!(
                    "  Period {}: prev={} anchor={} dag_blocks={} txns={} time={}",
                    summary.period,
                    h256_short(&summary.prev_hash),
                    if summary.pivot_dag.is_zero() {
                        "null".to_string()
                    } else {
                        h256_short(&summary.pivot_dag)
                    },
                    summary.dag_count,
                    summary.txn_count,
                    format_timestamp(summary.timestamp),
                );
                if p == last_period {
                    last_anchor = summary.pivot_dag;
                }
            }
            Ok(None) => println!("  Period {p}: <missing>"),
            Err(e) => println!("  Period {p}: decode error: {e}"),
        }
    }
    println!(
        "  Last anchor DAG hash: {}",
        if last_anchor.is_zero() {
            "null".to_string()
        } else {
            format!("{last_anchor:?}")
        }
    );

    println!();
    print_section("4. PBFT MANAGER STATE");
    // PbftMgrField: 0=PbftRound, 1=PbftStep
    let round = storage.pbft().manager_field(0)?;
    let step = storage.pbft().manager_field(1)?;
    println!("  PBFT round: {:?}", round);
    println!("  PBFT step:  {:?}", step);
    if let Some(cert_rlp) = storage.pbft().cert_voted_block_in_round_rlp()? {
        let rlp = Rlp::new(&cert_rlp);
        let cert_round: u64 = rlp.val_at(0).unwrap_or(0);
        println!("  Cert voted block round: {cert_round}");
    } else {
        println!("  Cert voted block: none");
    }

    println!();
    print_section("5. PROPOSED PBFT BLOCKS");
    let proposed = storage.pbft().proposed_rlp()?;
    println!("  Total count: {}", proposed.len());

    // Aggregate by period and anchor
    let mut by_period: HashMap<u64, Vec<(H256, H256, H256, u64)>> = HashMap::new();
    let mut decode_errors = 0;
    for block_rlp in &proposed {
        match decode_pbft_block_fields(block_rlp) {
            Ok((prev_hash, pivot_dag, period, timestamp)) => {
                let block_hash = keccak256(block_rlp);
                by_period
                    .entry(period)
                    .or_default()
                    .push((block_hash, pivot_dag, prev_hash, timestamp));
            }
            Err(_) => decode_errors += 1,
        }
    }
    if decode_errors > 0 {
        println!("  Decode errors: {decode_errors}");
    }

    let mut periods: Vec<_> = by_period.keys().copied().collect();
    periods.sort();
    let mut target_anchors: Vec<H256> = Vec::new();
    for period in &periods {
        let blocks = &by_period[period];
        let mut anchor_counts: HashMap<H256, usize> = HashMap::new();
        for (_, pivot_dag, _, _) in blocks {
            *anchor_counts.entry(*pivot_dag).or_default() += 1;
        }
        let sample = &blocks[0];
        println!(
            "  Period {period}: {count} proposed blocks, {anchors} unique anchors, prev={prev}, sample_time={ts}",
            count = blocks.len(),
            anchors = anchor_counts.len(),
            prev = h256_short(&sample.2),
            ts = format_timestamp(sample.3),
        );
        for (anchor, count) in &anchor_counts {
            let label = if anchor.is_zero() {
                "null".to_string()
            } else {
                format!("{anchor:?}")
            };
            print!("    anchor {label} ({count}x): ");
            if !anchor.is_zero() {
                check_dag_block_existence_inline(storage, *anchor)?;
                if *period == last_period + 1 {
                    target_anchors.push(*anchor);
                }
            } else {
                println!("null anchor");
            }
        }
    }

    Ok(ChainReport {
        last_period,
        pbft_chain_size,
        last_anchor,
        round,
        step,
        by_period,
        target_anchors,
    })
}
