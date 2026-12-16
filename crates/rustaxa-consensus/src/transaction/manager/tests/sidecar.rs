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

#[test]
fn prepared_sidecar_changes_do_not_mutate_live_payloads() {
    let key = H256::from([9; 32]);
    let mut current = TransactionManagerSidecar::new(0);
    current.insert_non_finalized(key, vec![0x11]).unwrap();
    let mut prepared = current.clone();
    prepared.apply_finalized_transition(2, vec![key]).unwrap();
    current.insert_non_finalized(key, vec![0x22]).unwrap();
    let lookup = |state: &TransactionManagerSidecar| {
        state
            .lookup_payloads_ordered(vec![(0, key)])
            .unwrap()
            .pop()
            .unwrap()
    };
    assert_eq!(lookup(&prepared).trx_rlp, vec![0x11]);
    assert_eq!(lookup(&current).trx_rlp, vec![0x22]);
    assert_eq!(prepared.evict_recently_finalized_stale_period(2), 1);
    assert!(!lookup(&prepared).found);
    assert!(current.contains_non_finalized(key));
}

#[test]
fn finalization_keeps_the_supplied_bytes_even_for_an_existing_key() {
    let key = H256::from([8; 32]);
    let mut sidecar = TransactionManagerSidecar::new(0);
    sidecar.insert_non_finalized_bytes(key, &[0x11]).unwrap();
    assert!(
        sidecar
            .insert_recently_finalized_bytes(4, key, &[0x22])
            .unwrap()
    );
    let result = sidecar.lookup_payloads_ordered(vec![(0, key)]).unwrap();
    assert_eq!(result[0].trx_rlp, [0x22]);
    assert!(!sidecar.contains_non_finalized(key));
}
