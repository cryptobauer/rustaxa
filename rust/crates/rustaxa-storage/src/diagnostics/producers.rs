//! Signature-based identification of DAG and PBFT block producers.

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
    print_section("13. FORENSIC ANALYSIS — BLOCK PRODUCERS");
    println!();

    // 1. Who produced the stuck DAG block (target anchor)?
    if !target_anchor.is_zero() {
        println!("  a) Target anchor block: {target_anchor:?}");
        if let Some(blk) = all_nonfinalized.get(&target_anchor) {
            // The block is stored as rustaxa_types::DagBlock — we need the raw RLP to recover sender
            // Read raw bytes from DB instead
            let raw = storage.dag().by_hash_rlp(target_anchor)?;
            if !raw.is_empty() {
                match recover_dag_block_sender(&raw) {
                    Some(addr) => println!("     Sender (block producer): 0x{}", hex_encode(&addr)),
                    None => println!("     ⚠ Could not recover sender from signature"),
                }
            }
            println!("     Level: {}", blk.level);
            println!("     Pivot: {:?}", blk.pivot);
            println!(
                "     Timestamp: {} ({})",
                blk.timestamp,
                format_timestamp(blk.timestamp)
            );
            println!("     Transactions: {}", blk.transactions.len());
        } else {
            println!("     ⚠ Block not found in non-finalized set");
        }
    }

    // 2. Who proposed the PBFT block for period 25706949 (the collision-causing period)?
    let collision_period = get_proposal_period_seek(storage, target_anchor_level)?;
    if let Some(cp) = collision_period {
        println!();
        println!("  b) PBFT block for collision-causing period {cp}:");
        let pd_raw = storage.period().data_raw(cp)?;
        if !pd_raw.is_empty() {
            let period_rlp = Rlp::new(&pd_raw);
            let pbft_rlp = period_rlp.at(PBFT_BLOCK_POS)?;
            match recover_pbft_block_proposer(pbft_rlp.as_raw()) {
                Some(addr) => println!("     Proposer: 0x{}", hex_encode(&addr)),
                None => println!("     ⚠ Could not recover proposer from signature"),
            }
            let (_, pivot_dag, period, ts) = decode_pbft_block_fields(pbft_rlp.as_raw())?;
            println!("     Period: {period}");
            println!("     Anchor (pivot DAG block): {pivot_dag:?}");
            println!("     Timestamp: {ts} ({})", format_timestamp(ts));

            // Recover sender of the anchor DAG block for this period
            // This anchor is at level 73779506, and its map entry collided with our target
            if !pivot_dag.is_zero() {
                // Try non-finalized first, then check period data
                let anchor_raw = storage.dag().by_hash_rlp(pivot_dag)?;
                if !anchor_raw.is_empty() {
                    match recover_dag_block_sender(&anchor_raw) {
                        Some(addr) => {
                            println!("     Anchor DAG block sender: 0x{}", hex_encode(&addr))
                        }
                        None => {
                            println!("     ⚠ Could not recover anchor block sender from signature")
                        }
                    }
                } else {
                    // The anchor is finalized — look in period data DAG blocks bundle
                    let dag_bundle_rlp = period_rlp.at(DAG_BLOCKS_POS)?;
                    let dag_count = dag_bundle_rlp.item_count().unwrap_or(0);
                    println!(
                        "     Anchor is finalized — scanning {dag_count} DAG blocks in period data"
                    );
                    for i in 0..dag_count {
                        if let Ok(dag_rlp) = dag_bundle_rlp.at(i) {
                            let dag_hash = keccak256(dag_rlp.as_raw());
                            if dag_hash == pivot_dag {
                                match recover_dag_block_sender(dag_rlp.as_raw()) {
                                    Some(addr) => println!(
                                        "     Anchor DAG block sender: 0x{}",
                                        hex_encode(&addr)
                                    ),
                                    None => {
                                        println!("     ⚠ Could not recover anchor block sender")
                                    }
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }

        // 3. Who proposed PBFT block for the ORIGINAL (pre-collision) period?
        let original_period = get_proposal_period_seek(storage, target_anchor_level + 1)?;
        if let Some(op) = original_period
            && op != cp
        {
            println!();
            println!("  c) PBFT block for original (pre-collision) period {op}:");
            let op_raw = storage.period().data_raw(op)?;
            if !op_raw.is_empty() {
                let op_period_rlp = Rlp::new(&op_raw);
                let op_pbft_rlp = op_period_rlp.at(PBFT_BLOCK_POS)?;
                match recover_pbft_block_proposer(op_pbft_rlp.as_raw()) {
                    Some(addr) => println!("     Proposer: 0x{}", hex_encode(&addr)),
                    None => println!("     ⚠ Could not recover proposer from signature"),
                }
                let (_, pivot_dag, period, ts) = decode_pbft_block_fields(op_pbft_rlp.as_raw())?;
                println!("     Period: {period}");
                println!("     Anchor: {pivot_dag:?}");
                println!("     Timestamp: {ts} ({})", format_timestamp(ts));
            }
        }
    }

    // 4. List all senders of non-finalized blocks at the target level
    if target_anchor_level > 0
        && let Some(blocks) = blocks_by_level.get(&target_anchor_level)
    {
        println!();
        println!(
            "  d) All {} block producers at level {target_anchor_level}:",
            blocks.len()
        );
        for (hash, _blk) in blocks {
            let raw = storage.dag().by_hash_rlp(*hash)?;
            let sender = if !raw.is_empty() {
                recover_dag_block_sender(&raw)
            } else {
                None
            };
            let is_target = if *hash == target_anchor {
                " ← TARGET ANCHOR"
            } else {
                ""
            };
            match sender {
                Some(addr) => {
                    println!("     {hash:?} → 0x{}{is_target}", hex_encode(&addr))
                }
                None => println!("     {hash:?} → ⚠ unknown sender{is_target}"),
            }
        }
    }

    Ok(())
}
