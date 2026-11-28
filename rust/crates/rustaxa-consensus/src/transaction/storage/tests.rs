use super::*;
use rlp::RlpStream;
use rustaxa_storage::{Column, Config, Storage};

fn temp_storage(name: &str) -> Storage {
    let dir = crate::test_paths::new_path(name);
    Storage::new(Config::new(dir)).unwrap()
}

#[test]
fn save_non_finalized_transactions_commits_payloads_and_count() {
    let storage = temp_storage("rustaxa_consensus_transaction_storage_non_finalized");
    let hash = H256::from([0x44; 32]);

    save_non_finalized_transactions(
        &storage,
        vec![NonFinalizedTransactionStoragePayload {
            hash,
            trx_rlp: vec![0xC0],
        }],
        12,
    )
    .unwrap();

    assert_eq!(
        storage.transaction().rlp(hash).unwrap().unwrap(),
        vec![0xC0]
    );
    assert_eq!(
        storage
            .metadata()
            .status_field(StatusField::TrxCount as u8)
            .unwrap(),
        12
    );
}

#[test]
fn save_transaction_count_updates_status_row() {
    let storage = temp_storage("rustaxa_consensus_transaction_storage_count");

    save_transaction_count(&storage, 9).unwrap();

    assert_eq!(
        storage
            .metadata()
            .status_field(StatusField::TrxCount as u8)
            .unwrap(),
        9
    );
}

#[test]
fn remove_non_finalized_transactions_deletes_rows_without_count_update() {
    let storage = temp_storage("rustaxa_consensus_transaction_storage_remove_non_finalized");
    let live_hash = H256::from([0x11; 32]);
    let removed_hash = H256::from([0x22; 32]);
    let missing_hash = H256::from([0x33; 32]);

    save_non_finalized_transactions(
        &storage,
        vec![
            NonFinalizedTransactionStoragePayload {
                hash: live_hash,
                trx_rlp: vec![0xC1],
            },
            NonFinalizedTransactionStoragePayload {
                hash: removed_hash,
                trx_rlp: vec![0xC2],
            },
        ],
        2,
    )
    .unwrap();

    remove_non_finalized_transactions(&storage, vec![removed_hash, missing_hash]).unwrap();

    assert_eq!(
        storage.transaction().rlp(live_hash).unwrap(),
        Some(vec![0xC1])
    );
    assert_eq!(storage.transaction().rlp(removed_hash).unwrap(), None);
    assert_eq!(
        storage
            .metadata()
            .status_field(StatusField::TrxCount as u8)
            .unwrap(),
        2
    );
}

#[test]
fn transaction_finalized_reads_finalized_location_index() {
    let storage = temp_storage("rustaxa_consensus_transaction_storage_finalized");
    let hash = H256::from([0x33; 32]);

    assert!(!transaction_finalized(&storage, hash).unwrap());

    storage
        .transaction()
        .write_location(hash, 12, 1, false)
        .unwrap();

    assert!(transaction_finalized(&storage, hash).unwrap());
}

#[test]
fn load_stored_transactions_preserves_order_and_classifies_sources() {
    let storage = temp_storage("rustaxa_consensus_transaction_storage_lookup");

    storage
        .transaction()
        .write(H256::from([1u8; 32]), &[0x11])
        .unwrap();
    storage
        .transaction()
        .write_location(H256::from([2u8; 32]), 9, 0, false)
        .unwrap();
    storage
        .transaction()
        .write_system(H256::from([4u8; 32]), &[0x44])
        .unwrap();
    storage
        .transaction()
        .write_location(H256::from([4u8; 32]), 9, 0, true)
        .unwrap();

    let mut txs = RlpStream::new_list(1);
    txs.append_raw(&[0x22], 1);
    let mut period_data = RlpStream::new_list(5);
    period_data.append_raw(&[0xC0], 1);
    period_data.append_raw(&[0xC0], 1);
    period_data.append_raw(&[0xC0], 1);
    period_data.append_raw(&txs.out(), 1);
    period_data.append_raw(&[0xC0], 1);

    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut batch,
            Column::PeriodData,
            &9u64.to_le_bytes(),
            period_data.out().as_ref(),
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();

    let out = load_stored_transactions(
        &storage,
        vec![
            StoredTransactionLookupRequest {
                input_index: 7,
                hash: H256::from([2u8; 32]),
            },
            StoredTransactionLookupRequest {
                input_index: 8,
                hash: H256::from([3u8; 32]),
            },
            StoredTransactionLookupRequest {
                input_index: 9,
                hash: H256::from([1u8; 32]),
            },
            StoredTransactionLookupRequest {
                input_index: 10,
                hash: H256::from([4u8; 32]),
            },
        ],
    )
    .unwrap();

    assert_eq!(
        out,
        vec![
            StoredTransactionLookup {
                input_index: 7,
                hash: H256::from([2u8; 32]),
                found: true,
                source: STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR,
                tx_rlp: vec![0x22],
            },
            StoredTransactionLookup {
                input_index: 8,
                hash: H256::from([3u8; 32]),
                found: false,
                source: STORED_TRANSACTION_SOURCE_MISSING,
                tx_rlp: Vec::new(),
            },
            StoredTransactionLookup {
                input_index: 9,
                hash: H256::from([1u8; 32]),
                found: true,
                source: STORED_TRANSACTION_SOURCE_PENDING,
                tx_rlp: vec![0x11],
            },
            StoredTransactionLookup {
                input_index: 10,
                hash: H256::from([4u8; 32]),
                found: true,
                source: STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM,
                tx_rlp: vec![0x44],
            },
        ]
    );
}

#[test]
fn load_non_finalized_recovery_entries_marks_and_removes_stale_finalized_rows() {
    let storage = temp_storage("rustaxa_consensus_transaction_storage_recovery");
    let live_hash = H256::from([0x11; 32]);
    let stale_hash = H256::from([0x22; 32]);

    storage.transaction().write(live_hash, &[0xC1]).unwrap();
    storage.transaction().write(stale_hash, &[0xC2]).unwrap();
    storage
        .transaction()
        .write_location(stale_hash, 7, 3, false)
        .unwrap();

    let mut entries = load_non_finalized_recovery_entries(&storage).unwrap();
    entries.sort_by_key(|entry| entry.hash);

    assert_eq!(
        entries,
        vec![
            NonFinalizedTransactionRecoveryEntry {
                hash: live_hash,
                finalized: false,
                trx_rlp: vec![0xC1],
            },
            NonFinalizedTransactionRecoveryEntry {
                hash: stale_hash,
                finalized: true,
                trx_rlp: vec![0xC2],
            },
        ]
    );
    assert_eq!(
        storage.transaction().rlp(live_hash).unwrap(),
        Some(vec![0xC1])
    );
    assert_eq!(storage.transaction().rlp(stale_hash).unwrap(), None);
}
