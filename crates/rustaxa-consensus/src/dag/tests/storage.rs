//! Checks durable period mapping, sync and finalized cleanup batches.

use super::*;

#[test]
fn expired_transaction_cleanup_skips_finalized_and_retained_refs() {
    let plan = plan_expired_transaction_cleanup(
        &[
            DagExpiredTransactionFact {
                hash: h(1),
                finalized: false,
            },
            DagExpiredTransactionFact {
                hash: h(2),
                finalized: true,
            },
            DagExpiredTransactionFact {
                hash: h(3),
                finalized: false,
            },
            DagExpiredTransactionFact {
                hash: h(1),
                finalized: false,
            },
        ],
        &[h(3)],
    );

    assert_eq!(plan.remove_hashes, vec![h(1)]);
}

#[test]
fn dag_block_period_storage_lookup_reports_found_and_missing_rows() {
    let storage = temp_storage("rustaxa_consensus_dag_block_period_lookup");
    storage.dag().write_period(h(7), 12, 3).unwrap();

    let found = dag_block_period_from_storage(&storage, h(7)).unwrap();
    let missing = dag_block_period_from_storage(&storage, h(8)).unwrap();

    assert_eq!(
        found,
        DagBlockPeriodStorageLookup {
            found: true,
            period: 12,
            position: 3,
        }
    );
    assert_eq!(
        missing,
        DagBlockPeriodStorageLookup {
            found: false,
            period: 0,
            position: 0,
        }
    );
}

#[test]
fn expired_transaction_cleanup_storage_collects_facts_and_retained_refs() {
    let storage = temp_storage("rustaxa_consensus_dag_expired_cleanup");
    storage
        .dag()
        .write(
            h(3),
            3,
            0,
            &dag_block_rlp_with_vdf(vec![0x11], &[h(1), h(2), h(1)]),
        )
        .unwrap();
    storage
        .dag()
        .write(h(4), 4, 0, &dag_block_rlp_with_vdf(vec![0x22], &[h(3)]))
        .unwrap();
    storage
        .dag()
        .write(h(6), 6, 0, &dag_block_rlp_with_vdf(vec![0x33], &[h(3)]))
        .unwrap();
    storage
        .transaction()
        .write_location(h(2), 7, 0, false)
        .unwrap();

    let payload =
        collect_expired_transaction_cleanup_from_storage(&storage, &[h(3), h(4)], &[h(6)]).unwrap();

    assert_eq!(
        payload.expired_transaction_facts,
        vec![
            DagExpiredTransactionFact {
                hash: h(1),
                finalized: false,
            },
            DagExpiredTransactionFact {
                hash: h(2),
                finalized: true,
            },
            DagExpiredTransactionFact {
                hash: h(1),
                finalized: false,
            },
            DagExpiredTransactionFact {
                hash: h(3),
                finalized: false,
            },
        ]
    );
    assert_eq!(payload.remove_hashes, vec![h(1)]);
}

#[test]
fn non_finalized_sync_payload_storage_loads_blocks_and_dedupes_transactions() {
    let storage = temp_storage("rustaxa_consensus_dag_sync_payload");
    let block_a = dag_block_rlp_with_vdf(vec![0x11], &[h(1), h(2), h(1)]);
    let block_b = dag_block_rlp_with_vdf(vec![0x22], &[h(3), h(2)]);
    storage.dag().write(h(11), 11, 0, &block_a).unwrap();
    storage.dag().write(h(12), 12, 0, &block_b).unwrap();
    storage.transaction().write(h(1), &[0xa1]).unwrap();
    storage.transaction().write(h(2), &[0xa2]).unwrap();

    let payload =
        collect_non_finalized_sync_payload_from_storage(&storage, &[h(11), h(12)]).unwrap();

    assert_eq!(
        payload.blocks,
        vec![
            DagSyncBlockRlp {
                hash: h(11),
                block_rlp: block_a,
            },
            DagSyncBlockRlp {
                hash: h(12),
                block_rlp: block_b,
            },
        ]
    );
    assert_eq!(
        payload.transactions,
        vec![
            DagTransactionStorageLookup {
                hash: h(1),
                found: true,
                finalized: false,
                tx_rlp: vec![0xa1],
            },
            DagTransactionStorageLookup {
                hash: h(2),
                found: true,
                finalized: false,
                tx_rlp: vec![0xa2],
            },
            DagTransactionStorageLookup {
                hash: h(3),
                found: false,
                finalized: false,
                tx_rlp: Vec::new(),
            },
        ]
    );
}

#[test]
fn finalization_cleanup_storage_applies_counter_and_expiry_batch() {
    let storage = temp_storage("rustaxa_consensus_dag_finalization_cleanup");
    storage
        .dag()
        .write(h(8), 8, 2, &dag_block_rlp_with_vdf(vec![0x88], &[]))
        .unwrap();
    storage
        .dag()
        .write(
            h(3),
            3,
            0,
            &dag_block_rlp_with_vdf(vec![0x11], &[h(1), h(2), h(1)]),
        )
        .unwrap();
    storage
        .dag()
        .write(h(4), 4, 0, &dag_block_rlp_with_vdf(vec![0x22], &[h(3)]))
        .unwrap();
    storage
        .dag()
        .write(h(6), 6, 0, &dag_block_rlp_with_vdf(vec![0x33], &[h(3)]))
        .unwrap();
    storage.transaction().write(h(1), &[0xa1]).unwrap();
    storage.transaction().write(h(2), &[0xa2]).unwrap();
    storage.transaction().write(h(3), &[0xa3]).unwrap();
    storage
        .transaction()
        .write_location(h(2), 7, 0, false)
        .unwrap();

    let payload =
        apply_finalization_cleanup_from_storage(&storage, &[h(8)], &[h(3), h(4)], &[h(6)]).unwrap();

    assert_eq!(
        payload.counter_updates,
        vec![DagFinalizedCounterUpdate {
            hash: h(8),
            level: 7,
            tips_count: 0,
        }]
    );
    assert_eq!(payload.expired_hashes, vec![h(3), h(4)]);
    assert_eq!(payload.remove_transaction_hashes, vec![h(1)]);
    assert!(storage.dag().by_hash_rlp_optional(h(3)).unwrap().is_none());
    assert!(storage.dag().by_hash_rlp_optional(h(4)).unwrap().is_none());
    assert!(storage.dag().by_hash_rlp_optional(h(6)).unwrap().is_some());
    assert!(storage.transaction().rlp(h(1)).unwrap().is_none());
    assert_eq!(storage.transaction().rlp(h(2)).unwrap(), Some(vec![0xa2]));
    assert_eq!(storage.transaction().rlp(h(3)).unwrap(), Some(vec![0xa3]));
    assert_eq!(
        storage
            .metadata()
            .status_field(StatusField::DagBlkCount as u8)
            .unwrap(),
        5
    );
    assert_eq!(
        storage
            .metadata()
            .status_field(StatusField::DagEdgeCount as u8)
            .unwrap(),
        7
    );
}
