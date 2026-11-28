use super::*;

#[test]
fn sidecar_lookup_preserves_order_and_uses_both_live_sets() {
    let mut sidecar = TransactionManagerSidecar::new(0);
    sidecar
        .insert_non_finalized(H256::from([1; 32]), vec![0x11])
        .unwrap();
    sidecar
        .insert_non_finalized(H256::from([2; 32]), vec![0x22])
        .unwrap();
    sidecar
        .apply_finalized_transition(9, vec![H256::from([2; 32])])
        .unwrap();

    let out = sidecar
        .lookup_payloads_ordered(vec![
            (7, H256::from([2; 32])),
            (8, H256::from([3; 32])),
            (9, H256::from([1; 32])),
        ])
        .unwrap();
    assert_eq!(
        out.into_iter()
            .map(|entry| {
                (
                    entry.input_index,
                    entry.hash,
                    entry.found,
                    entry.source,
                    entry.trx_rlp,
                )
            })
            .collect::<Vec<_>>(),
        vec![
            (
                7,
                H256::from([2; 32]),
                true,
                TransactionManagerSidecarLookup::SOURCE_RECENTLY_FINALIZED,
                vec![0x22],
            ),
            (
                8,
                H256::from([3; 32]),
                false,
                TransactionManagerSidecarLookup::SOURCE_MISSING,
                Vec::<u8>::new(),
            ),
            (
                9,
                H256::from([1; 32]),
                true,
                TransactionManagerSidecarLookup::SOURCE_NON_FINALIZED,
                vec![0x11],
            ),
        ]
    );
}

#[test]
fn sidecar_finalized_transition_and_stale_eviction_are_bounded_by_period() {
    let mut sidecar = TransactionManagerSidecar::new(0);
    sidecar
        .insert_non_finalized(H256::from([1; 32]), vec![0x11])
        .unwrap();
    sidecar
        .insert_non_finalized(H256::from([2; 32]), vec![0x22])
        .unwrap();

    sidecar
        .apply_finalized_transition(10, vec![H256::from([1; 32]), H256::from([2; 32])])
        .unwrap();
    assert!(sidecar.contains_recently_finalized(H256::from([1; 32])));
    assert!(!sidecar.contains_non_finalized(H256::from([1; 32])));

    assert_eq!(sidecar.evict_recently_finalized_stale_period(9), 0);
    assert_eq!(sidecar.evict_recently_finalized_stale_period(10), 2);
    assert!(!sidecar.contains_recently_finalized(H256::from([1; 32])));
}

#[test]
fn sidecar_recovery_insertion_skips_finalized_entries() {
    let mut sidecar = TransactionManagerSidecar::new(0);
    let inserted = sidecar
        .insert_recovery_entries(vec![
            TransactionManagerSidecarRecoveryEntry {
                hash: H256::from([1; 32]),
                finalized: false,
                trx_rlp: vec![0x11],
            },
            TransactionManagerSidecarRecoveryEntry {
                hash: H256::from([2; 32]),
                finalized: true,
                trx_rlp: vec![0x22],
            },
        ])
        .unwrap();

    assert_eq!(inserted, 1);
    assert!(sidecar.contains_non_finalized(H256::from([1; 32])));
    assert!(!sidecar.contains_non_finalized(H256::from([2; 32])));
}

#[test]
fn sidecar_owns_count_and_known_decision() {
    let mut sidecar = TransactionManagerSidecar::new(41);
    assert_eq!(sidecar.transaction_count(), 41);
    sidecar.set_transaction_count(42);
    assert_eq!(sidecar.transaction_count(), 42);

    sidecar
        .insert_non_finalized(H256::from([1; 32]), vec![0x11])
        .unwrap();
    sidecar
        .insert_recently_finalized(7, H256::from([2; 32]), vec![0x22])
        .unwrap();

    assert!(
        sidecar
            .is_transaction_known(TransactionManagerKnownFact {
                hash: H256::from([1; 32]),
                queue_known: false,
            })
            .unwrap()
    );
    assert!(
        sidecar
            .is_transaction_known(TransactionManagerKnownFact {
                hash: H256::from([2; 32]),
                queue_known: false,
            })
            .unwrap()
    );
    assert!(
        sidecar
            .is_transaction_known(TransactionManagerKnownFact {
                hash: H256::from([3; 32]),
                queue_known: true,
            })
            .unwrap()
    );
    assert!(
        !sidecar
            .is_transaction_known(TransactionManagerKnownFact {
                hash: H256::from([4; 32]),
                queue_known: false,
            })
            .unwrap()
    );
}
