use super::*;

#[test]
fn query_api_reads_transaction_view_from_storage() {
    let (path, storage) = test_storage("transaction_view");
    let api = ConsensusQueryApi::new(storage.clone());
    let pending_hash = H256::from_low_u64_be(1);
    let finalized_hash = H256::from_low_u64_be(2);
    let missing_hash = H256::from_low_u64_be(3);
    let system_hash = H256::from_low_u64_be(4);
    storage
        .transaction()
        .write(pending_hash, &[0x11])
        .expect("pending transaction should persist");
    storage
        .transaction()
        .write_location(finalized_hash, 8, 0, false)
        .expect("finalized transaction location should persist");
    storage
        .period()
        .write(8, &period_data_with_transactions_rlp(&[vec![0x22]]))
        .expect("period transaction payload should persist");
    storage
        .transaction()
        .write_location(system_hash, 9, 0, true)
        .expect("system transaction location should persist");
    storage
        .transaction()
        .write_system(system_hash, &[0x44])
        .expect("system transaction payload should persist");

    let pending = api.transaction_by_hash(pending_hash.0).unwrap();
    assert!(pending.found);
    assert_eq!(pending.hash, pending_hash.0);
    assert_eq!(pending.source, STORED_TRANSACTION_SOURCE_PENDING);
    assert_eq!(pending.transaction_rlp, vec![0x11]);

    let finalized = api.transaction_by_hash(finalized_hash.0).unwrap();
    assert!(finalized.found);
    assert_eq!(
        finalized.source,
        STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR
    );
    assert!(finalized.location_found);
    assert_eq!(finalized.block_number, 8);
    assert_eq!(finalized.transaction_index, 0);
    assert!(!finalized.is_system);
    assert!(!finalized.block_hash_found);
    assert_eq!(finalized.transaction_rlp, vec![0x22]);

    let system = api.transaction_by_hash(system_hash.0).unwrap();
    assert!(system.found);
    assert_eq!(system.source, STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM);
    assert!(system.location_found);
    assert_eq!(system.block_number, 9);
    assert_eq!(system.transaction_index, 0);
    assert!(system.is_system);
    assert_eq!(system.transaction_rlp, vec![0x44]);

    let missing = api.transaction_by_hash(missing_hash.0).unwrap();
    assert!(!missing.found);
    assert_eq!(missing.source, STORED_TRANSACTION_SOURCE_MISSING);
    assert!(missing.transaction_rlp.is_empty());

    storage
        .transaction()
        .write_location(pending_hash, 7, 1, false)
        .unwrap();
    let indexed_pending = api.transaction_by_hash(pending_hash.0).unwrap();
    assert_eq!(indexed_pending.source, STORED_TRANSACTION_SOURCE_PENDING);
    assert_eq!(indexed_pending.transaction_rlp, [0x11]);
    assert!(indexed_pending.location_found);
    assert_eq!(indexed_pending.block_number, 7);

    storage
        .transaction()
        .write_location(missing_hash, 10, 1, false)
        .unwrap();
    let index_only = api.transaction_by_hash(missing_hash.0).unwrap();
    assert!(!index_only.found);
    assert_eq!(index_only.source, STORED_TRANSACTION_SOURCE_MISSING);
    assert!(index_only.location_found);
    assert_eq!(index_only.block_number, 10);

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn transaction_query_reports_location_errors_from_the_original_lookup_stage() {
    let (_path, storage) = test_storage("malformed_transaction_location");
    let api = ConsensusQueryApi::new(storage.clone());
    let hash = H256::from_low_u64_be(11);
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut batch,
            rustaxa_storage::Column::TrxPeriod,
            hash.as_bytes(),
            &[0xc3, 1, 2, 3],
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();

    let error = api.transaction_by_hash(hash.0).unwrap_err();
    assert_eq!(error.to_string(), "CONSENSUS_QUERY_TRANSACTION_LOOKUP");
    assert_eq!(
        error.chain().nth(1).unwrap().to_string(),
        "TRANSACTION_MANAGER_STORED_LOOKUP_LOCATION_SYSTEM_FLAG"
    );

    storage.transaction().write(hash, &[0x11]).unwrap();
    let error = api.transaction_by_hash(hash.0).unwrap_err();
    assert_eq!(
        error.to_string(),
        "CONSENSUS_QUERY_TRANSACTION_LOCATION_SYSTEM_FLAG"
    );
}

#[test]
fn query_api_reads_indexed_transaction_view_from_storage() {
    let (path, storage) = test_storage("indexed_transaction_view");
    let api = ConsensusQueryApi::new(storage.clone());
    let block_hash = H256::from_low_u64_be(0x24);
    let first_rlp = vec![0x22];
    let second_rlp = vec![0x33];
    let system_rlp = vec![0x44];
    let system_hash = keccak256(&system_rlp);

    storage
        .period()
        .write(
            12,
            &period_data_with_transactions_rlp(&[first_rlp.clone(), second_rlp.clone()]),
        )
        .expect("period transaction payloads should persist");
    storage
        .transaction()
        .write_system(system_hash, &system_rlp)
        .expect("system transaction payload should persist");
    storage
        .transaction()
        .write_period_system_hashes(12, &hash_list_rlp(&[system_hash]))
        .expect("system transaction index should persist");
    storage
        .final_chain()
        .write_conformance_lookup_rows(
            0,
            b"meta",
            12,
            block_hash,
            &[0xC0],
            H256::zero(),
            &[0xC0],
            H256::zero(),
            &[0xC0],
            12,
            &receipt_list_rlp(&[]),
        )
        .expect("final-chain lookup rows should persist");

    let listed = api.transactions_by_block_number(12).unwrap();
    let hashes = api.transaction_hashes_by_block_number(12).unwrap();
    assert_eq!(
        hashes,
        [
            keccak256(&first_rlp).0,
            keccak256(&second_rlp).0,
            system_hash.0
        ]
    );
    assert_eq!(listed.len(), hashes.len());
    for (index, transaction) in listed.into_iter().enumerate() {
        assert_eq!(
            transaction,
            api.transaction_by_block_number_and_index(12, index as u64)
                .unwrap()
        );
    }
    assert!(
        api.transaction_hashes_by_block_number(99)
            .unwrap()
            .is_empty()
    );
    assert!(api.transactions_by_block_number(99).unwrap().is_empty());

    let by_number = api
        .transaction_by_block_number_and_index(12, 1)
        .expect("number-index query should succeed");
    assert!(by_number.found);
    assert_eq!(by_number.hash, keccak256(&second_rlp).0);
    assert_eq!(
        by_number.source,
        STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR
    );
    assert!(by_number.location_found);
    assert_eq!(by_number.block_number, 12);
    assert_eq!(by_number.transaction_index, 1);
    assert!(!by_number.is_system);
    assert!(by_number.block_hash_found);
    assert_eq!(by_number.block_hash, block_hash.0);
    assert_eq!(by_number.transaction_rlp, second_rlp);

    let by_hash = api
        .transaction_by_block_hash_and_index(block_hash.0, 0)
        .expect("hash-index query should succeed");
    assert!(by_hash.found);
    assert_eq!(by_hash.hash, keccak256(&first_rlp).0);
    assert_eq!(by_hash.transaction_rlp, first_rlp);
    let system = api
        .transaction_by_block_number_and_index(12, 2)
        .expect("system transaction index query should succeed");
    assert!(system.found);
    assert_eq!(system.hash, system_hash.0);
    assert_eq!(system.source, STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM);
    assert!(system.is_system);
    assert_eq!(system.transaction_rlp, system_rlp);
    assert_eq!(api.transaction_count_by_block_number(12).unwrap(), 3);
    assert_eq!(
        api.transaction_count_by_block_hash(block_hash.0).unwrap(),
        3
    );
    assert_eq!(api.transaction_count_by_block_number(99).unwrap(), 0);
    assert_eq!(api.transaction_count_by_block_hash([0x99; 32]).unwrap(), 0);

    assert!(
        !api.transaction_by_block_number_and_index(12, 3)
            .unwrap()
            .found
    );
    assert!(
        !api.transaction_by_block_number_and_index(99, 0)
            .unwrap()
            .found
    );
    assert!(
        !api.transaction_by_block_hash_and_index([0x99; 32], 0)
            .unwrap()
            .found
    );

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn query_api_system_only_index_is_canonical_and_corruption_fails_closed() {
    let (path, storage) = test_storage("system_only_transaction_view");
    let api = ConsensusQueryApi::new(storage.clone());
    let block_hash = H256::from_low_u64_be(0x31);
    let system_rlp = vec![0x55];
    let system_hash = keccak256(&system_rlp);
    storage
        .period()
        .write(14, &period_data_with_transactions_rlp(&[]))
        .unwrap();
    storage
        .transaction()
        .write_system(system_hash, &system_rlp)
        .unwrap();
    storage
        .transaction()
        .write_period_system_hashes(14, &hash_list_rlp(&[system_hash]))
        .unwrap();
    storage
        .final_chain()
        .write_conformance_lookup_rows(
            0,
            b"meta",
            14,
            block_hash,
            &[0xC0],
            H256::zero(),
            &[0xC0],
            H256::zero(),
            &[0xC0],
            14,
            &receipt_list_rlp(&[]),
        )
        .unwrap();

    assert_eq!(api.transaction_count_by_block_number(14).unwrap(), 1);
    let view = api.transaction_by_block_number_and_index(14, 0).unwrap();
    assert!(view.found);
    assert!(view.is_system);
    assert_eq!(view.hash, system_hash.0);
    assert_eq!(view.transaction_rlp, system_rlp);

    storage
        .transaction()
        .write_period_system_hashes(14, &[0xC1, 0x01])
        .unwrap();
    assert!(api.transaction_count_by_block_number(14).is_err());

    let missing_hash = H256::from_low_u64_be(0x99);
    storage
        .transaction()
        .write_period_system_hashes(14, &hash_list_rlp(&[missing_hash]))
        .unwrap();
    assert!(api.transaction_by_block_number_and_index(14, 0).is_err());

    for payload in [None, Some(&[0x66][..])] {
        if let Some(payload) = payload {
            storage
                .transaction()
                .write_system(missing_hash, payload)
                .unwrap();
        }
        let indexed = api
            .transaction_by_block_number_and_index(14, 0)
            .unwrap_err()
            .to_string();
        assert_eq!(
            api.transactions_by_block_number(14)
                .unwrap_err()
                .to_string(),
            indexed
        );
        assert_eq!(
            api.transaction_hashes_by_block_number(14)
                .unwrap_err()
                .to_string(),
            indexed
        );
    }
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn query_api_reads_transaction_receipt_view_from_storage() {
    let (path, storage) = test_storage("transaction_receipt_view");
    let api = ConsensusQueryApi::new(storage.clone());
    let trx_hash = H256::from_low_u64_be(0x21);
    let fallback_hash = H256::from_low_u64_be(0x22);
    let missing_hash = H256::from_low_u64_be(0x23);
    let block_hash = H256::from_low_u64_be(0x24);
    let fallback_block_hash = H256::from_low_u64_be(0x25);
    let trx_rlp = vec![0x31];
    let system_rlp = vec![0x33];
    let system_hash = keccak256(&system_rlp);
    let fallback_trx_rlp = vec![0x32];
    let receipt_rlp = vec![0x41];
    let system_receipt_rlp = vec![0x43];
    let fallback_receipt_rlp = vec![0x42];

    storage
        .transaction()
        .write_location(trx_hash, 12, 0, false)
        .unwrap();
    storage
        .transaction()
        .write_location(system_hash, 12, 1, true)
        .unwrap();
    storage
        .transaction()
        .write_system(system_hash, &system_rlp)
        .unwrap();
    storage
        .transaction()
        .write_period_system_hashes(12, &hash_list_rlp(&[system_hash]))
        .unwrap();
    storage
        .period()
        .write(
            12,
            &period_data_with_transactions_rlp(std::slice::from_ref(&trx_rlp)),
        )
        .unwrap();
    storage
        .final_chain()
        .write_conformance_lookup_rows(
            0,
            b"meta",
            12,
            block_hash,
            &[0xC0],
            trx_hash,
            &receipt_rlp,
            H256::zero(),
            &[0xC0],
            12,
            &receipt_list_rlp(&[receipt_rlp.clone(), system_receipt_rlp.clone()]),
        )
        .unwrap();

    storage
        .transaction()
        .write_location(fallback_hash, 13, 0, false)
        .unwrap();
    storage
        .period()
        .write(
            13,
            &period_data_with_transactions_rlp(std::slice::from_ref(&fallback_trx_rlp)),
        )
        .unwrap();
    storage
        .final_chain()
        .write_conformance_lookup_rows(
            1,
            b"meta",
            13,
            fallback_block_hash,
            &[0xC0],
            fallback_hash,
            &fallback_receipt_rlp,
            H256::zero(),
            &[0xC0],
            13,
            &receipt_list_rlp(&[]),
        )
        .unwrap();

    let view = api.transaction_receipt_by_hash(trx_hash.0).unwrap();
    assert!(view.found);
    assert_eq!(view.transaction_hash, trx_hash.0);
    assert_eq!(
        view.transaction_source,
        STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR
    );
    assert_eq!(view.transaction_rlp, trx_rlp);
    assert_eq!(view.receipt_rlp, receipt_rlp);
    assert_eq!(view.block_number, 12);
    assert_eq!(view.transaction_index, 0);
    assert!(view.block_hash_found);
    assert_eq!(view.block_hash, block_hash.0);

    let fallback = api.transaction_receipt_by_hash(fallback_hash.0).unwrap();
    assert!(fallback.found);
    assert_eq!(fallback.receipt_rlp, fallback_receipt_rlp);
    assert_eq!(fallback.block_hash, fallback_block_hash.0);

    let block_receipts = api.transaction_receipts_by_block_number(12).unwrap();
    assert_eq!(block_receipts.len(), 2);
    assert_eq!(block_receipts[0].transaction_hash, keccak256(&trx_rlp).0);
    assert_eq!(block_receipts[0].transaction_rlp, trx_rlp);
    assert_eq!(block_receipts[0].receipt_rlp, receipt_rlp);
    assert_eq!(block_receipts[0].block_number, 12);
    assert_eq!(block_receipts[0].transaction_index, 0);
    assert_eq!(block_receipts[0].block_hash, block_hash.0);
    assert_eq!(block_receipts[1].transaction_hash, system_hash.0);
    assert_eq!(
        block_receipts[1].transaction_source,
        STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM
    );
    assert_eq!(block_receipts[1].transaction_rlp, system_rlp);
    assert_eq!(block_receipts[1].receipt_rlp, system_receipt_rlp);
    assert_eq!(block_receipts[1].transaction_index, 1);
    assert!(block_receipts[1].is_system);
    assert!(
        api.transaction_receipts_by_block_number(99)
            .unwrap()
            .is_empty()
    );

    assert!(
        !api.transaction_receipt_by_hash(missing_hash.0)
            .unwrap()
            .found
    );

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

mod batch;
