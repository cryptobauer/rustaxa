use super::*;

fn indexed(api: &ConsensusQueryApi, number: u64) -> Result<Vec<TransactionReceiptView>> {
    (0..api.transaction_count_by_block_number(number)?)
        .map(|index| {
            let tx = api.transaction_by_block_number_and_index(number, index)?;
            anyhow::ensure!(
                tx.found,
                "CONSENSUS_QUERY_BLOCK_RECEIPT_TRANSACTION_MISSING"
            );
            let receipt = api.transaction_receipt_for_transaction(tx)?;
            anyhow::ensure!(receipt.found, "CONSENSUS_QUERY_BLOCK_RECEIPT_MISSING");
            Ok(receipt)
        })
        .collect()
}

#[test]
fn block_receipts_preserve_indexed_results_and_first_error() -> Result<()> {
    let (path, storage) = test_storage("block_receipt_order");
    let api = ConsensusQueryApi::new(storage.clone());
    let system = keccak256(&[3]);
    let missing = keccak256(&[4]);
    storage.transaction().write_system(system, &[3])?;
    let check = |n| {
        let expected = indexed(&api, n).map_err(|e| format!("{e:#}"));
        assert_eq!(
            api.transaction_receipts_by_block_number(n)
                .map_err(|e| format!("{e:#}")),
            expected
        );
    };
    check(1);
    for regular in [vec![], vec![vec![1]], vec![vec![1], vec![2]]] {
        storage
            .period()
            .write(1, &period_data_with_transactions_rlp(&regular))?;
        for systems in [vec![], vec![system], vec![missing], vec![system, missing]] {
            storage
                .transaction()
                .write_period_system_hashes(1, &hash_list_rlp(&systems))?;
            for bytes in [
                &[][..],
                &[0xc0],
                &[0xc3, 11, 12, 13],
                &[0xc1, 11],
                &[0xc1, 11, 12],
                &[0xc2, 11, 0x82],
                &[0xc3, 11],
                &[0xf8],
                &[0x80],
            ] {
                storage.final_chain().write_conformance_lookup_rows(
                    0,
                    b"meta",
                    1,
                    H256::from_low_u64_be(7),
                    &[0xc0],
                    keccak256(&[1]),
                    &[99],
                    H256::zero(),
                    &[0xc0],
                    1,
                    bytes,
                )?;
                check(1);
            }
        }
    }
    storage
        .transaction()
        .write_period_system_hashes(1, &[0xc1, 1])?;
    check(1);
    storage.period().write(1, &[0x80])?;
    check(1);
    drop(api);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[test]
fn regular_index_still_checks_system_metadata_and_counts_the_decodable_prefix() -> Result<()> {
    let (path, storage) = test_storage("indexed_prefix");
    let api = ConsensusQueryApi::new(storage.clone());
    storage.final_chain().write_conformance_lookup_rows(
        0,
        b"meta",
        1,
        H256::from_low_u64_be(7),
        &[0xc0],
        H256::zero(),
        &[0xc0],
        H256::zero(),
        &[0xc0],
        1,
        &[0xc0],
    )?;
    let system = keccak256(&[4]);
    storage
        .transaction()
        .write_period_system_hashes(1, &hash_list_rlp(&[system]))?;
    storage.transaction().write_system(system, &[4])?;
    assert!(api.transaction_by_block_number_and_index(1, 0)?.is_system);
    storage
        .period()
        .write(1, &[0xc6, 0xc0, 0xc0, 0xc0, 0xc2, 0x01, 0x82])?;
    storage
        .transaction()
        .write_period_system_hashes(1, &[0xc1, 1])?;
    assert!(api.transaction_by_block_number_and_index(1, 0).is_err());
    storage
        .transaction()
        .write_period_system_hashes(1, &hash_list_rlp(&[system]))?;
    assert_eq!(api.transaction_count_by_block_number(1)?, 2);
    assert_eq!(
        api.transaction_by_block_number_and_index(1, 0)?
            .transaction_rlp,
        [1]
    );
    assert!(api.transaction_by_block_number_and_index(1, 1)?.is_system);
    assert!(!api.transaction_by_block_number_and_index(1, 2)?.found);
    assert!(
        !api.transaction_by_block_number_and_index(1, u64::MAX)?
            .found
    );
    drop(api);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
    Ok(())
}
