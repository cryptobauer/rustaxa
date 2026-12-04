use super::*;

#[cfg(feature = "synthetic-fixtures")]
#[test]
fn synthetic_frequency_one_legacy_order_is_checked_without_override() {
    let path = temp_db_path("frequency-one-legacy-order");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        Vec::new(),
        Vec::new(),
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            committee_size: 1,
            magnolia_period: 5.into(),
            aspen_part_one_period: 10.into(),
            rewards_distribution_frequency: vec![(5.into(), 3)],
            ..Default::default()
        },
    )
    .unwrap();
    let fact = FinalizedRewardsPeriodFact {
        period: 1,
        block_author: H160::zero(),
        blocks_per_year: 100,
        dpos_eligible_total_vote_count: 1,
        transactions: Vec::new(),
        dag_blocks: Vec::new(),
        cert_votes: Vec::new(),
    };
    let baseline = chain
        .plan_external_evm_rewards_stats([0x71; 32], fact.clone())
        .unwrap();
    let cache_before = chain
        .rewards_stats_runtime
        .lock()
        .unwrap()
        .runtime
        .cached_stats_rlp();
    assert!(
        chain
            .synthetic_legacy_distribution_orders
            .lock()
            .unwrap()
            .is_empty()
    );
    for order in [Vec::new(), vec![1, 1], vec![0], vec![1, 2]] {
        assert!(
            chain
                .configure_synthetic_legacy_distribution_order(1, order)
                .is_err()
        );
        assert!(
            chain
                .synthetic_legacy_distribution_orders
                .lock()
                .unwrap()
                .is_empty()
        );
    }
    for period in [1, 2] {
        chain
            .configure_synthetic_legacy_distribution_order(period, vec![period])
            .unwrap();
        assert!(
            chain
                .synthetic_legacy_distribution_orders
                .lock()
                .unwrap()
                .is_empty()
        );
    }
    let observed = chain
        .plan_external_evm_rewards_stats([0x71; 32], fact)
        .unwrap();
    assert_eq!(observed, baseline);
    assert_eq!(observed.distribution_stats.len(), 1);
    assert_eq!(observed.distribution_stats[0].period, 1);
    assert!(!observed.storage_update.cache_current_period);
    assert!(!observed.storage_update.clear_cached_stats);
    assert_eq!(
        chain
            .rewards_stats_runtime
            .lock()
            .unwrap()
            .runtime
            .cached_stats_rlp(),
        cache_before
    );
    assert_eq!(
        chain.last_block_number_typed().unwrap(),
        FinalChainBlockNumber::GENESIS
    );
    chain
        .configure_synthetic_legacy_distribution_order(6, vec![5, 6, 4])
        .unwrap();
    let overrides = chain
        .synthetic_legacy_distribution_orders
        .lock()
        .unwrap()
        .clone();
    assert_eq!(overrides.get(&6), Some(&vec![5, 6, 4]));
    for (period, order) in [
        (5, vec![5]),
        (6, Vec::new()),
        (6, vec![4, 6, 6]),
        (6, vec![4, 5, 7]),
        (10, vec![10]),
        (1, vec![1, 1]),
    ] {
        assert!(
            chain
                .configure_synthetic_legacy_distribution_order(period, order)
                .is_err()
        );
        assert_eq!(
            *chain.synthetic_legacy_distribution_orders.lock().unwrap(),
            overrides
        );
    }
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn last_block_number_returns_zero_when_missing() {
    let path = temp_db_path("last-missing");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain(storage.clone(), 0, 0, vec![], vec![]);

    assert_eq!(final_chain.last_block_number().unwrap(), 0);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn pbft_final_chain_hash_selects_the_delayed_commitment_at_cornus() {
    let path = temp_db_path("pbft-final-chain-hash");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let mut chain = new_final_chain(storage.clone(), 0, 0, vec![], vec![]);
    chain.dpos_delegation_delay = 2;
    chain.dpos_cornus_period = 10.into();
    for number in [7u8, 8, 9] {
        let header = StoredFinalChainBlockHeader {
            parent_hash: H256::zero(),
            state_root: H256([number; 32]),
            transactions_root: empty_trie_root(),
            receipts_root: empty_trie_root(),
            log_bloom: FinalChainLogBloom::ZERO,
            gas_used: 0.into(),
            total_reward: DposTokenAmount::zero(),
        };
        let raw = StoredBlockHeaderRlpOwned::from(&header);
        storage
            .final_chain()
            .write_block_header_with_snapshots(
                number.into(),
                H256([number + 0x10; 32]),
                raw.as_bytes(),
                empty_receipts_rlp().as_slice(),
                None,
                None,
            )
            .unwrap();
    }
    for (period, expected) in [
        (0, Some([0; 32])),
        (2, Some([0; 32])),
        (3, None),
        (9, Some([7; 32])),
        (10, Some([0x18; 32])),
        (11, Some([0x19; 32])),
        (12, None),
    ] {
        assert_eq!(chain.pbft_final_chain_hash(period).unwrap(), expected);
    }

    drop(chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn head_read_rejects_missing_snapshot_during_publication() {
    let path = temp_db_path("account-snapshot-publication");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let address = [0x71; 20];
    let chain = new_final_chain(
        storage.clone(),
        1_000_000,
        0,
        vec![genesis_account(address, U256::from(10))],
        vec![],
    );
    let mut next = chain.current_account_snapshot().unwrap();
    next.get_mut(&address).unwrap().nonce = 1.into();
    std::thread::scope(|scope| {
        let (committed, head) = std::sync::mpsc::channel();
        let (checked, resume) = std::sync::mpsc::channel();
        let chain = &chain;
        let storage = &storage;
        scope.spawn(move || {
            storage
                .final_chain()
                .write_block_header_with_snapshots(
                    1,
                    H256::from_low_u64_be(1),
                    &[0xc0],
                    &[0xc0],
                    None,
                    Some(&encode_account_snapshot_rlp(&next)),
                )
                .unwrap();
            committed.send(()).unwrap();
            resume.recv().unwrap();
            chain.insert_account_snapshot(1.into(), next).unwrap();
        });
        head.recv().unwrap();
        assert!(
            chain
                .account(address)
                .unwrap_err()
                .to_string()
                .contains("account snapshot unavailable for latest block 1")
        );
        assert_eq!(
            chain
                .account_at_block(0.into(), address)
                .unwrap()
                .unwrap()
                .nonce,
            0
        );
        checked.send(()).unwrap();
    });
    assert_eq!(chain.account(address).unwrap().unwrap().nonce, 1);
    assert_eq!(
        chain
            .account_at_block(0.into(), address)
            .unwrap()
            .unwrap()
            .nonce,
        0
    );
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn finalize_block_applies_native_transfer_and_persists_indexes() {
    let path = temp_db_path("finalize-native-transfer");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let timestamp = 77u64;
    let block_gas_limit = 100_000u64;
    let sender = [0x11; 20];
    let receiver = [0x22; 20];
    let signing_key = SigningKey::from_slice(&[7u8; 32]).unwrap();
    let beneficiary = address_from_signing_key(&signing_key);
    let beneficiary_bytes: [u8; 20] = beneficiary.into();
    let pbft_block = signed_pbft_block(&signing_key, period, timestamp);
    let transaction_rlp = vec![0xc1, 0x80];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xA1,
        sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(13u64),
        gas_price: U256::from(2u64),
        gas_limit: 50_000,
        data: vec![],
        rlp: transaction_rlp.clone(),
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&transaction_rlp),
    );
    let final_chain = new_final_chain(
        storage.clone(),
        block_gas_limit,
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![],
    );
    assert_eq!(
        final_chain
            .account_at_block(0.into(), sender)
            .unwrap()
            .unwrap()
            .nonce,
        0
    );
    assert!(
        final_chain
            .account_at_block(0.into(), receiver)
            .unwrap()
            .is_none()
    );
    let genesis_hash = H256::from_slice(&final_chain.block_hash(0.into()).unwrap().unwrap());

    let (header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![transaction.clone()], vec![])
        .unwrap();

    assert_eq!(receipts.len(), 1);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, VALUE_TRANSFER_GAS, VALUE_TRANSFER_GAS)
    );
    assert_eq!(
        final_chain
            .transaction_receipt_rlp(period.into(), 0.into())
            .unwrap(),
        Some(receipts[0].clone())
    );
    assert_eq!(
        final_chain
            .transaction_receipt_rlp(period.into(), 1.into())
            .unwrap(),
        None
    );
    assert_eq!(
        final_chain.transaction_rlps(period.into()).unwrap(),
        vec![transaction_rlp.clone()]
    );
    let header = Rlp::new(&header_rlp);
    assert_eq!(header.val_at::<H256>(1).unwrap(), genesis_hash);
    assert_eq!(header.val_at::<H160>(2).unwrap(), beneficiary);
    assert_eq!(
        header.val_at::<H256>(4).unwrap(),
        ordered_root(std::iter::once(transaction_rlp.as_slice()))
    );
    assert_eq!(
        header.val_at::<H256>(5).unwrap(),
        ordered_root(std::iter::once(receipts[0].as_slice()))
    );
    assert_eq!(header.val_at::<u64>(7).unwrap(), period);
    assert_eq!(header.val_at::<u64>(8).unwrap(), block_gas_limit);
    assert_eq!(header.val_at::<u64>(9).unwrap(), VALUE_TRANSFER_GAS);
    assert_eq!(header.val_at::<u64>(10).unwrap(), timestamp);
    assert_eq!(final_chain.last_block_number().unwrap(), period);
    assert_eq!(
        final_chain.block_number(transaction.hash).unwrap(),
        None,
        "transaction hash must not be indexed as a block hash"
    );
    let block_hash = header.val_at::<H256>(0).unwrap();
    assert_eq!(
        final_chain.block_number(block_hash.into()).unwrap(),
        Some(period)
    );
    let location = final_chain
        .transaction_location(transaction.hash)
        .unwrap()
        .unwrap();
    let location = Rlp::new(&location);
    assert_eq!(location.val_at::<u64>(0).unwrap(), period);
    assert_eq!(location.val_at::<u32>(1).unwrap(), 0);
    assert_eq!(
        balance_of(&final_chain, sender),
        U256::from(1_000_000u64) - U256::from(13u64) - U256::from(VALUE_TRANSFER_GAS * 2)
    );
    assert_eq!(final_chain.account(sender).unwrap().unwrap().nonce, 1);
    assert_eq!(
        final_chain
            .account_at_block(0.into(), sender)
            .unwrap()
            .unwrap()
            .nonce,
        0
    );
    assert_eq!(
        final_chain
            .account_at_block(period.into(), sender)
            .unwrap()
            .unwrap()
            .nonce,
        1
    );
    assert!(
        final_chain
            .account_at_block(0.into(), receiver)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        (*final_chain
            .account_at_block(period.into(), receiver)
            .unwrap()
            .unwrap()
            .balance
            .as_u256()),
        U256::from(13u64)
    );
    assert!(
        final_chain
            .account_at_block((period + 1).into(), sender)
            .unwrap_err()
            .to_string()
            .contains("account snapshot unavailable")
    );
    assert_eq!(balance_of(&final_chain, receiver), U256::from(13u64));
    assert_eq!(balance_of(&final_chain, beneficiary_bytes), U256::zero());

    drop(final_chain);
    drop(storage);

    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain(
        storage.clone(),
        block_gas_limit,
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![],
    );
    assert_eq!(final_chain.last_block_number().unwrap(), period);
    assert_eq!(final_chain.account(sender).unwrap().unwrap().nonce, 1);
    assert_eq!(
        balance_of(&final_chain, sender),
        U256::from(1_000_000u64) - U256::from(13u64) - U256::from(VALUE_TRANSFER_GAS * 2)
    );
    assert_eq!(balance_of(&final_chain, receiver), U256::from(13u64));
    assert_eq!(
        final_chain
            .account_at_block(0.into(), sender)
            .unwrap()
            .unwrap()
            .nonce,
        0
    );
    assert_eq!(
        final_chain
            .account_at_block(period.into(), sender)
            .unwrap()
            .unwrap()
            .nonce,
        1
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_rejects_transaction_count_mismatch_without_execution() {
    let path = temp_db_path("finalize-count-mismatch");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let sender = [0x77; 20];
    let signing_key = SigningKey::from_slice(&[10u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 101);
    write_period_data(&storage, period, &pbft_block, &[]);
    let final_chain = new_final_chain(
        storage.clone(),
        100_000,
        0,
        vec![genesis_account(sender, U256::from(100_000u64))],
        vec![],
    );

    let err = final_chain
        .finalize_block(
            pbft_block,
            vec![test_transaction(TestTransactionInput {
                hash_byte: 0xD4,
                sender,
                receiver: Some([0x88; 20]),
                nonce: 0,
                value: U256::from(1u64),
                gas_price: U256::from(1u64),
                gas_limit: 30_000,
                data: vec![],
                rlp: vec![0xc1, 0x83],
            })],
            vec![],
        )
        .unwrap_err();

    assert!(err.to_string().contains("transaction count mismatch"));
    assert_eq!(final_chain.last_block_number().unwrap(), 0);
    assert_eq!(balance_of(&final_chain, sender), U256::from(100_000u64));

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_rejects_non_native_transfer_without_persisting_block() {
    let path = temp_db_path("finalize-non-native");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let sender = [0x99; 20];
    let signing_key = SigningKey::from_slice(&[11u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 111);
    let transaction_rlp = vec![0xc1, 0x84];
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&transaction_rlp),
    );
    let final_chain = new_final_chain(
        storage.clone(),
        100_000,
        0,
        vec![genesis_account(sender, U256::from(100_000u64))],
        vec![],
    );

    let err = final_chain
        .finalize_block(
            pbft_block,
            vec![test_transaction(TestTransactionInput {
                hash_byte: 0xE5,
                sender,
                receiver: None,
                nonce: 0,
                value: U256::zero(),
                gas_price: U256::from(1u64),
                gas_limit: 30_000,
                data: vec![0x01],
                rlp: transaction_rlp,
            })],
            vec![],
        )
        .unwrap_err();

    assert!(
        err.to_string()
            .contains("currently supports only native value transfers")
    );
    assert_eq!(final_chain.last_block_number().unwrap(), 0);
    assert_eq!(final_chain.transaction_location([0xE5; 32]).unwrap(), None);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn transaction_read_reports_an_invalid_stored_system_hash() {
    let path = temp_db_path("system-hash-width");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let chain = new_final_chain(storage.clone(), 1_000_000, 0, Vec::new(), Vec::new());
    storage
        .transaction()
        .write_period_system_hashes(1, &[0xc1, 0x01])
        .unwrap();
    assert_eq!(
        chain
            .transaction_rlps_with_system_marker(1.into())
            .unwrap_err()
            .to_string(),
        "invalid finalized system transaction hash size: expected 32, got 1"
    );
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}
