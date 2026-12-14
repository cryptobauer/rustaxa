//! Repeat finalized queries on a copy of the store left by stage_proposal.

use super::*;

#[test]
#[ignore = "Run on a closed period-one transfer fixture with the original sender count"]
fn stage_reads() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var("RUSTAXA_STAGE_ROOT")?);
    let count = std::env::var("RUSTAXA_STAGE_COUNT")?.parse::<u64>()?;
    ensure!((2..=25_000).contains(&count), "unsupported transfer count");
    ensure!(root.join("data").is_dir(), "missing stage seed");
    let senders = senders()?;
    let (selected, vrf) =
        super::super::super::super::fixture_tests::select_fixture(&root, true, |genesis| {
            fund_senders(genesis, &senders);
        })?;
    let app = measure("reopen", count, || open(&Arc::new(selected), &vrf))?;
    let query = app.query_client();
    assert_eq!(query.final_chain_last_block_number()?, 1);
    assert_eq!(query.transaction_count_by_block_number(1)?, count);
    let receipts = measure("receipts", count, || {
        query.transaction_receipts_by_block_number(1)
    })?;
    let transactions = measure("transactions", count, || {
        query.transactions_by_block_number(1)
    })?;
    let hashes = measure("hashes", count, || {
        query.transaction_hashes_by_block_number(1)
    })?;
    for len in [transactions.len(), receipts.len(), hashes.len()] {
        assert_eq!(len, count as usize);
    }
    let mut digest = Vec::with_capacity(hashes.len() * 32);
    for (i, ((tx, row), hash)) in transactions.iter().zip(&receipts).zip(&hashes).enumerate() {
        assert!(tx.found && tx.location_found && tx.block_hash_found && !tx.is_system);
        assert!(row.found && row.block_hash_found && !row.is_system);
        assert_eq!(tx.block_number, 1);
        assert_eq!(row.block_number, 1);
        assert_eq!(row.block_hash, tx.block_hash);
        assert_eq!(row.transaction_source, tx.source);
        assert_eq!(row.transaction_index as usize, i);
        assert_eq!(tx.transaction_index as usize, i);
        assert_eq!(row.transaction_hash, *hash);
        assert_eq!(tx.hash, *hash);
        assert_eq!(row.transaction_rlp, tx.transaction_rlp);
        assert_eq!(keccak256(&tx.transaction_rlp).0, *hash);
        assert_eq!(rlp::Rlp::new(&row.receipt_rlp).val_at::<u8>(0)?, 1);
        digest.extend_from_slice(&keccak256(&row.receipt_rlp).0);
    }
    println!(
        "ROWS {count} {:?} {:?} {:?}",
        transactions[0].block_hash,
        keccak256(&hashes.concat()),
        keccak256(&digest)
    );
    for (name, index) in [
        ("first", 0),
        ("middle", count / 2),
        ("last", count - 1),
        ("missing", count),
    ] {
        let hash = hashes.get(index as usize).copied().unwrap_or_default();
        let rounds = 64;
        for _ in 0..rounds {
            let tx = measure(&format!("index_{name}"), 1, || {
                query.transaction_by_block_number_and_index(1, index)
            })?;
            let by_hash = measure(&format!("hash_{name}"), 1, || {
                query.transaction_by_hash(hash)
            })?;
            let receipt = measure(&format!("receipt_{name}"), 1, || {
                query.transaction_receipt_by_hash(hash)
            })?;
            if index == count {
                assert!(!tx.found && !by_hash.found && !receipt.found);
            } else {
                assert_eq!(tx, transactions[index as usize]);
                assert_eq!(by_hash, tx);
                assert_eq!(receipt, receipts[index as usize]);
            }
        }
    }
    Ok(())
}
