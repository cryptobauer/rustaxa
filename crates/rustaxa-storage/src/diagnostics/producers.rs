//! Signature-based identification of DAG and PBFT block producers.

use super::*;
use rustaxa_types::codec::rlp::{
    dag::{DagBlockRlp, FinalizedDagBlockBundleRlp},
    pbft::SignedPbftBlockRlp,
};
use rustaxa_types::{DagBlock, PbftBlockMetadata};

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
            let sender = blk
                .recover_sender()
                .context("invalid target DAG block signature")?;
            println!("     Sender (block producer): {sender:#x}");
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

    // Inspect the period that the current level mapping selects.
    let collision_period = storage
        .dag()
        .proposal_period_at_level(target_anchor_level)?;
    if let Some(cp) = collision_period {
        println!();
        println!("  b) PBFT block for collision-causing period {cp}:");
        let pd_raw = storage.period().data_raw(cp)?;
        if !pd_raw.is_empty() {
            let period_rlp = Rlp::new(&pd_raw);
            let pbft_rlp = period_rlp.at(PBFT_BLOCK_POS)?;
            let proposer =
                PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(pbft_rlp.as_raw()))?.author;
            println!("     Proposer: {proposer:#x}");
            let (_, pivot_dag, period, ts) = decode_pbft_block_fields(pbft_rlp.as_raw())?;
            println!("     Period: {period}");
            println!("     Anchor (pivot DAG block): {pivot_dag:?}");
            println!("     Timestamp: {ts} ({})", format_timestamp(ts));

            if !pivot_dag.is_zero() {
                let raw = match storage.dag().by_hash_rlp_optional(pivot_dag)? {
                    Some(raw) => {
                        anyhow::ensure!(
                            keccak256(&raw) == pivot_dag,
                            "indexed DAG block hash differs from the PBFT anchor {pivot_dag:?}"
                        );
                        Some(raw)
                    }
                    None => find_period_anchor(&period_rlp, pivot_dag)?,
                };
                if let Some(raw) = raw {
                    let block = DagBlock::try_from(DagBlockRlp::new(&raw))?;
                    let sender = block
                        .recover_sender()
                        .context("invalid finalized anchor signature")?;
                    println!("     Anchor DAG block sender: {sender:#x}");
                } else {
                    println!(
                        "     Anchor DAG block {pivot_dag:?} missing from storage and period data"
                    );
                }
            }
        }

        // 3. Who proposed PBFT block for the ORIGINAL (pre-collision) period?
        let original_period = storage
            .dag()
            .proposal_period_at_level(target_anchor_level + 1)?;
        if let Some(op) = original_period
            && op != cp
        {
            println!();
            println!("  c) PBFT block for original (pre-collision) period {op}:");
            let op_raw = storage.period().data_raw(op)?;
            if !op_raw.is_empty() {
                let op_period_rlp = Rlp::new(&op_raw);
                let op_pbft_rlp = op_period_rlp.at(PBFT_BLOCK_POS)?;
                let proposer =
                    PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(op_pbft_rlp.as_raw()))?
                        .author;
                println!("     Proposer: {proposer:#x}");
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
        for (hash, block) in blocks {
            let sender = block
                .recover_sender()
                .with_context(|| format!("invalid signature on DAG block {hash:?}"))?;
            let is_target = if *hash == target_anchor {
                " ← TARGET ANCHOR"
            } else {
                ""
            };
            println!("     {hash:?} → {sender:#x}{is_target}");
        }
    }

    Ok(())
}

fn find_period_anchor(period: &Rlp<'_>, hash: H256) -> Result<Option<Vec<u8>>> {
    let raw = period.at(DAG_BLOCKS_POS)?;
    if raw.is_empty() {
        return Ok(None);
    }
    let bundle = FinalizedDagBlockBundleRlp::new(raw.as_raw());
    for block in bundle.canonical_blocks()? {
        let canonical = block?;
        if keccak256(&canonical) == hash {
            return Ok(Some(canonical));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rlp::RlpStream;

    #[test]
    fn finds_last_anchor_from_compact_blocks_without_a_reverse_index() -> Result<()> {
        let mut bundle = RlpStream::new_list(3);
        bundle.begin_list(1).append(&H256::repeat_byte(3));
        bundle.begin_list(4);
        for _ in 0..4 {
            bundle.begin_list(1).append(&0u8);
        }
        bundle.begin_list(4);
        let mut expected = Vec::new();
        for level in 1..=4 {
            let block = DagBlock {
                pivot: H256::zero(),
                level,
                timestamp: 42,
                vdf: Vec::new(),
                tips: Vec::new(),
                transactions: vec![H256::repeat_byte(3)],
                signature: [0; 65],
                gas_estimation: 0,
            };
            expected = rustaxa_types::codec::rlp::dag::encode_signed_dag_block(&block);
            bundle.begin_list(7);
            for (index, field) in Rlp::new(&expected).iter().enumerate() {
                if index != 5 {
                    bundle.append_raw(field.as_raw(), 1);
                }
            }
        }
        let bundle = bundle.out();
        assert_eq!(dag_block_count(&Rlp::new(&bundle))?, 4);
        let mut period = RlpStream::new_list(3);
        period
            .append_empty_data()
            .append_empty_data()
            .append_raw(&bundle, 1);
        let period = period.out();
        assert_eq!(
            find_period_anchor(&Rlp::new(&period), keccak256(&expected))?,
            Some(expected)
        );
        assert_eq!(find_period_anchor(&Rlp::new(&period), H256::zero())?, None);
        Ok(())
    }
}
