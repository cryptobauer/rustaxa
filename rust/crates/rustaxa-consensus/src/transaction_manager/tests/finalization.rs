use super::*;

fn save_fact(
    hash: u8,
    trx_nonce: u64,
    sender_nonce: u64,
    in_non_finalized_cache: bool,
    in_recently_finalized_cache: bool,
) -> DagTransactionSaveFact {
    DagTransactionSaveFact {
        input_index: hash as u64,
        hash: H256::from([hash; 32]),
        trx_rlp: vec![hash],
        transaction_nonce: U256::from(trx_nonce),
        sender_account_nonce: U256::from(sender_nonce),
        in_non_finalized_cache,
        in_recently_finalized_cache,
    }
}

fn finalized_status_fact(
    input_index: u64,
    hash: u8,
    in_non_finalized_cache: bool,
) -> FinalizedTransactionStatusFact {
    FinalizedTransactionStatusFact {
        input_index,
        hash: H256::from([hash; 32]),
        in_non_finalized_cache,
    }
}

fn finalized_filter_fact(
    input_index: u64,
    hash: u8,
    in_recently_finalized_cache: bool,
) -> FinalizedTransactionFilterFact {
    FinalizedTransactionFilterFact {
        input_index,
        hash: H256::from([hash; 32]),
        in_recently_finalized_cache,
    }
}

fn verify_not_finalized_fact(
    input_index: u64,
    hash: u8,
    transaction_nonce: u64,
    sender_account_nonce: u64,
    in_recently_finalized_cache: bool,
) -> VerifyNotFinalizedTransactionFact {
    VerifyNotFinalizedTransactionFact {
        input_index,
        hash: H256::from([hash; 32]),
        transaction_nonce: U256::from(transaction_nonce),
        sender_account_nonce: U256::from(sender_account_nonce),
        in_recently_finalized_cache,
    }
}

#[test]
fn dag_block_save_plan_filters_known_flags_duplicates_and_nonce_gates_finalization() {
    let plan = plan_transactions_from_dag_block(
        vec![
            save_fact(1, 5, 4, false, false),
            save_fact(1, 5, 4, false, false),
            save_fact(2, 9, 11, true, false),
            save_fact(3, 9, 11, false, true),
            save_fact(4, 1, 5, false, false),
            save_fact(5, 5, 11, false, false),
            save_fact(6, 2, 1, false, false),
        ],
        12,
        |hash| Ok(hash == H256::from([4; 32])),
    )
    .unwrap();

    assert_eq!(plan.target_transaction_count, 15);
    assert_eq!(
        plan.accepted_transactions
            .iter()
            .map(|payload| (payload.input_index, payload.hash))
            .collect::<Vec<_>>(),
        vec![
            (1, H256::from([1; 32])),
            (5, H256::from([5; 32])),
            (6, H256::from([6; 32])),
        ]
    );
    assert_eq!(plan.accepted_transactions[0].trx_rlp, vec![1]);
    assert_eq!(plan.accepted_transactions[1].trx_rlp, vec![5]);
    assert_eq!(plan.accepted_transactions[2].trx_rlp, vec![6]);
}

#[test]
fn dag_block_save_plan_overflow_is_reported_before_persistence() {
    let result =
        plan_transactions_from_dag_block(vec![save_fact(1, 1, 0, false, false)], u64::MAX, |_| {
            Ok(false)
        });

    assert!(result.is_err());
}

#[test]
fn dag_block_save_plan_only_checks_storage_when_nonce_requires_it() {
    let mut looked_up = Vec::new();
    let plan = plan_transactions_from_dag_block(
        vec![
            save_fact(1, 5, 4, false, false),
            save_fact(2, 5, 5, false, false),
            save_fact(3, 5, 8, false, false),
        ],
        0,
        |hash| {
            looked_up.push(hash);
            Ok(hash == H256::from([2; 32]))
        },
    )
    .unwrap();

    assert_eq!(looked_up, vec![H256::from([2; 32]), H256::from([3; 32])]);
    assert_eq!(
        plan.accepted_transactions
            .iter()
            .map(|payload| (payload.input_index, payload.hash))
            .collect::<Vec<_>>(),
        vec![(1, H256::from([1; 32])), (3, H256::from([3; 32]))]
    );
}

#[test]
fn finalized_status_plan_counts_only_when_not_in_non_finalized_cache() {
    let plan = plan_finalized_transactions_status(
        vec![
            finalized_status_fact(0, 1, false),
            finalized_status_fact(1, 2, true),
            finalized_status_fact(2, 3, false),
        ],
        7,
        220,
        20,
    )
    .unwrap();

    assert_eq!(plan.target_transaction_count, 9);
    assert_eq!(
        plan.accepted_transactions
            .iter()
            .map(|action| (action.input_index, action.hash))
            .collect::<Vec<_>>(),
        vec![
            (0, H256::from([1; 32])),
            (1, H256::from([2; 32])),
            (2, H256::from([3; 32]))
        ]
    );
}

#[test]
fn finalized_status_plan_includes_stale_period_and_purge_flag() {
    let plan = plan_finalized_transactions_status(
        vec![
            finalized_status_fact(0, 1, false),
            finalized_status_fact(1, 2, false),
        ],
        0,
        200,
        10,
    )
    .unwrap();

    assert_eq!(plan.stale_period, Some(190));
    assert!(plan.purge_transactions);
}

#[test]
fn finalized_status_plan_omits_stale_period_when_window_not_exceeded() {
    let plan =
        plan_finalized_transactions_status(vec![finalized_status_fact(0, 1, false)], 0, 5, 10)
            .unwrap();

    assert_eq!(plan.stale_period, None);
    assert!(!plan.purge_transactions);
}

#[test]
fn finalized_status_plan_overflow_is_reported_before_persistence() {
    let result = plan_finalized_transactions_status(
        vec![finalized_status_fact(0, 1, false)],
        u64::MAX,
        200,
        10,
    );

    assert!(result.is_err());
}

#[test]
fn finalized_filter_plan_excludes_recent_cache_and_storage() {
    let mut lookup_count = 0;
    let plan = plan_exclude_finalized_transactions(
        vec![
            finalized_filter_fact(0, 1, false),
            finalized_filter_fact(1, 2, true),
            finalized_filter_fact(2, 3, false),
            finalized_filter_fact(3, 4, false),
        ],
        |hash| {
            lookup_count += 1;
            Ok(hash == H256::from([3; 32]))
        },
    )
    .unwrap();

    assert_eq!(lookup_count, 3);
    assert_eq!(
        plan.not_finalized,
        vec![
            FinalizedTransactionFilterAction {
                input_index: 0,
                hash: H256::from([1; 32]),
            },
            FinalizedTransactionFilterAction {
                input_index: 3,
                hash: H256::from([4; 32]),
            },
        ]
    );
}

#[test]
fn finalize_filter_plan_rejects_zero_hash_inputs() {
    let result =
        plan_exclude_finalized_transactions(vec![finalized_filter_fact(0, 0, false)], |_| {
            Ok(false)
        });
    assert!(result.is_err());
}

#[test]
fn verify_not_finalized_plan_short_circuits_on_cache_before_storage() {
    let mut lookup_count = 0;
    let plan = plan_verify_not_finalized_transactions(
        vec![
            verify_not_finalized_fact(0, 1, 2, 8, true),
            verify_not_finalized_fact(1, 2, 1, 2, false),
        ],
        |_hash| {
            lookup_count += 1;
            Ok(true)
        },
    )
    .unwrap();

    assert_eq!(lookup_count, 0);
    assert_eq!(
        plan.finalized,
        Some(VerifyNotFinalizedTransactionFailure {
            input_index: 0,
            hash: H256::from([1; 32]),
        })
    );
}

#[test]
fn verify_not_finalized_plan_skips_storage_lookup_when_sender_nonce_is_below_transaction_nonce() {
    let mut lookup_count = 0;
    let plan = plan_verify_not_finalized_transactions(
        vec![
            verify_not_finalized_fact(0, 1, 10, 1, false),
            verify_not_finalized_fact(1, 2, 2, 4, false),
        ],
        |_hash| {
            lookup_count += 1;
            Ok(true)
        },
    )
    .unwrap();

    assert_eq!(lookup_count, 1);
    assert_eq!(
        plan.finalized,
        Some(VerifyNotFinalizedTransactionFailure {
            input_index: 1,
            hash: H256::from([2; 32]),
        })
    );
}
