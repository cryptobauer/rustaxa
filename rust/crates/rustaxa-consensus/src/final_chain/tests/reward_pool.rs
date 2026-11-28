use super::*;

#[test]
fn dpos_reward_pool_slots_preserve_every_valid_amount_encoding() {
    let validator = [0x22; 20];
    for (label, bytes) in [
        ("empty", Vec::new()),
        ("minimal", vec![0x45]),
        ("fixed32", [vec![0; 31], vec![0x45]].concat()),
    ] {
        for commission_pool in [true, false] {
            let mut snapshot = sample_dpos_snapshot_with_undelegations();
            let pool = if commission_pool {
                &mut snapshot.commission_rewards
            } else {
                &mut snapshot.delegator_rewards
            };
            pool.insert(
                validator,
                StoredDposTokenAmount::from_snapshot_bytes(&bytes, label).unwrap(),
            );

            let encoded = encode_dpos_snapshot_rlp(&snapshot).unwrap();
            let decoded = decode_dpos_snapshot_rlp(&encoded).unwrap();
            let decoded_pool = if commission_pool {
                &decoded.commission_rewards
            } else {
                &decoded.delegator_rewards
            };
            assert_eq!(decoded_pool[&validator].to_snapshot_bytes(), bytes);
            assert_eq!(encode_dpos_snapshot_rlp(&decoded).unwrap(), encoded);
        }
    }
}

#[test]
fn dpos_reward_pool_slots_reject_malformed_and_duplicate_rows() {
    let snapshot = sample_dpos_snapshot_with_undelegations();
    let encoded = encode_dpos_snapshot_rlp(&snapshot).unwrap();
    let encoded = Rlp::new(&encoded);
    let validator = [0x22; 20];
    for slot in [1_usize, 7] {
        for (label, malformed, expected) in [
            (
                "short-leading-zero",
                vec![0, 1],
                "FINAL_CHAIN_DPOS_STORED_AMOUNT_SHORT_LEADING_ZERO",
            ),
            (
                "oversized",
                vec![0xee; 33],
                "FINAL_CHAIN_DPOS_STORED_AMOUNT_EXCEEDS_U256",
            ),
        ] {
            let mut malformed_map = RlpStream::new_list(1);
            malformed_map.begin_list(2);
            malformed_map.append(&validator.as_slice());
            malformed_map.append(&malformed.as_slice());
            let malformed_map = malformed_map.out();
            let mut candidate = RlpStream::new_list(24);
            for index in 0..24 {
                if index == slot {
                    candidate.append_raw(&malformed_map, 1);
                } else {
                    candidate.append_raw(encoded.at(index).unwrap().as_raw(), 1);
                }
            }
            let error = decode_dpos_snapshot_rlp(&candidate.out()).unwrap_err();
            assert!(
                error.to_string().contains(expected),
                "slot={slot} {label}: {error:#}"
            );
        }

        let mut duplicate_map = RlpStream::new_list(2);
        for amount in [vec![1], vec![2]] {
            duplicate_map.begin_list(2);
            duplicate_map.append(&validator.as_slice());
            duplicate_map.append(&amount.as_slice());
        }
        let duplicate_map = duplicate_map.out();
        let mut candidate = RlpStream::new_list(24);
        for index in 0..24 {
            if index == slot {
                candidate.append_raw(&duplicate_map, 1);
            } else {
                candidate.append_raw(encoded.at(index).unwrap().as_raw(), 1);
            }
        }
        let error = decode_dpos_snapshot_rlp(&candidate.out()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("FINAL_CHAIN_DPOS_STORED_AMOUNT_DUPLICATE_KEY"),
            "slot={slot}: {error:#}"
        );
    }
}

#[test]
fn reward_pool_mutation_canonicalizes_only_the_changed_row() {
    let changed = [0x11; 20];
    let untouched = [0x22; 20];
    let fixed_one = [vec![0; 31], vec![1]].concat();
    let mut pools = BTreeMap::from([
        (changed, stored_amount_bytes(&fixed_one)),
        (untouched, stored_amount_bytes(&fixed_one)),
    ]);

    apply_reward_map(
        &mut pools,
        BTreeMap::from([(changed, DposTokenAmount::from(U256::one()))]),
        "test reward overflow",
    )
    .unwrap();

    assert_eq!(pools[&changed].to_snapshot_bytes(), vec![2]);
    assert_eq!(pools[&untouched].to_snapshot_bytes(), fixed_one);
}

#[test]
fn stored_reward_index_preserves_padding_until_mutation() {
    let cases = [Vec::new(), vec![0], vec![0, 0, 1], {
        let mut bytes = vec![0; 41];
        bytes[40] = 7;
        bytes
    }];
    for bytes in cases {
        let stored = StoredDposRewardIndex::from_snapshot_bytes(&bytes);
        assert_eq!(stored.to_snapshot_bytes(), bytes);
        let canonical = StoredDposRewardIndex::canonical_after_mutation(stored.index);
        let expected = DposRewardIndex::from(BigUint::from_bytes_be(&bytes)).to_canonical_bytes();
        assert_eq!(canonical.to_snapshot_bytes(), expected);
    }
}

#[test]
fn reward_graph_schema_restart_is_exact_and_legacy_schema_hard_fails_mutation() {
    let snapshot = sample_dpos_snapshot_with_undelegations();
    let validator = [0x22; 20];
    let current = encode_dpos_snapshot_rlp(&snapshot).unwrap();
    assert_eq!(Rlp::new(&current).item_count().unwrap(), 24);
    assert_eq!(decode_dpos_snapshot_rlp(&current).unwrap(), snapshot);

    let legacy = encode_legacy_dpos_snapshot_before_reward_graph(&snapshot);
    let mut legacy = decode_dpos_snapshot_rlp(&legacy).unwrap();
    assert!(matches!(
        legacy.reward_reference_graph.current_block(),
        Err(DposRewardGraphError::GraphHistoryIncomplete)
    ));

    let path = temp_db_path("reward-graph-legacy-mutation-guard");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = FinalChain::new_with_rewards_config(
        storage,
        0.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig::default(),
    )
    .unwrap();
    assert!(
        final_chain
            .checkpoint_validator_reward_per_stake(&mut legacy, validator)
            .unwrap_err()
            .to_string()
            .contains("graph history is incomplete")
    );
    drop(final_chain);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn reward_graph_schema_rejects_corrupt_embedded_payload() {
    let snapshot = sample_dpos_snapshot_with_undelegations();
    let legacy = encode_legacy_dpos_snapshot_before_reward_graph(&snapshot);
    let legacy = Rlp::new(&legacy);
    let mut stream = RlpStream::new_list(24);
    for index in 0..23 {
        stream.append_raw(legacy.at(index).unwrap().as_raw(), 1);
    }
    stream.append(&vec![0xc0_u8]);
    assert!(decode_dpos_snapshot_rlp(&stream.out()).is_err());
}

#[test]
fn rewards_planning_rejects_max_head_before_mutating_runtime() {
    let path = temp_db_path("rewards-max-head-overflow");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain(storage.clone(), 1_000_000, 0, Vec::new(), Vec::new());
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut batch,
            Column::FinalChainMeta,
            &FinalChain::DB_META_LAST_NUMBER.to_le_bytes(),
            &u64::MAX.to_le_bytes(),
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();
    let generation = final_chain.rewards_stats_runtime.lock().unwrap().generation;
    let fact = FinalizedRewardsPeriodFact {
        period: u64::MAX,
        block_author: H160::zero(),
        blocks_per_year: 1,
        dpos_eligible_total_vote_count: 0,
        transactions: Vec::new(),
        dag_blocks: Vec::new(),
        cert_votes: Vec::new(),
    };
    let error = final_chain
        .plan_external_evm_rewards_stats([0x66; 32], fact)
        .unwrap_err();
    assert_eq!(error.to_string(), "final-chain last block overflow");
    assert_eq!(
        final_chain.rewards_stats_runtime.lock().unwrap().generation,
        generation
    );
    assert_eq!(final_chain.last_block_number().unwrap(), u64::MAX);

    let metadata = rustaxa_types::PbftBlockMetadata {
        author: H160::zero(),
        period: u64::MAX,
        timestamp: 0,
        extra_data: Vec::new(),
    };
    let native_error = match final_chain.native_rewards_stats_plan(
        &metadata,
        FinalChainBlockNumber::MAX,
        NativeRewardsExecutedInputs {
            finalized_transactions: &[],
            finalized_dag_blocks: &[],
            transaction_fees: &[],
        },
        1,
        Vec::new(),
    ) {
        Ok(_) => panic!("MAX head must reject native rewards planning"),
        Err(error) => error,
    };
    assert_eq!(native_error.to_string(), "final-chain last block overflow");
    assert_eq!(
        final_chain.rewards_stats_runtime.lock().unwrap().generation,
        generation
    );
    drop(final_chain);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn rewards_runtime_rejects_stale_reload_and_durable_head_planning_window() {
    let path = temp_db_path("rewards-runtime-stale-reload");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain(storage.clone(), 1_000_000, 0, Vec::new(), Vec::new());
    let runtime = final_chain
        .rewards_stats_runtime
        .lock()
        .unwrap()
        .runtime
        .clone();

    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut batch,
            Column::FinalChainMeta,
            &FinalChain::DB_META_LAST_NUMBER.to_le_bytes(),
            &2u64.to_le_bytes(),
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();
    assert!(
        final_chain
            .install_rewards_stats_runtime_snapshot(2.into(), runtime.clone())
            .unwrap()
    );
    assert!(
        !final_chain
            .install_rewards_stats_runtime_snapshot(1.into(), runtime)
            .unwrap(),
        "an older reload snapshot must not overwrite a newer runtime"
    );
    assert_eq!(
        final_chain
            .rewards_stats_runtime
            .lock()
            .unwrap()
            .durable_head,
        2.into()
    );

    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut batch,
            Column::FinalChainMeta,
            &FinalChain::DB_META_LAST_NUMBER.to_le_bytes(),
            &3u64.to_le_bytes(),
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();
    let error = final_chain
        .plan_external_evm_rewards_stats(
            [0x77; 32],
            FinalizedRewardsPeriodFact {
                period: 4,
                block_author: H160::from_low_u64_be(7),
                blocks_per_year: 1,
                dpos_eligible_total_vote_count: 0,
                transactions: Vec::new(),
                dag_blocks: Vec::new(),
                cert_votes: Vec::new(),
            },
        )
        .unwrap_err();
    assert!(error.to_string().contains("RUNTIME_HEAD_MISMATCH"));
    assert_eq!(
        final_chain
            .rewards_stats_runtime
            .lock()
            .unwrap()
            .durable_head,
        2.into(),
        "planning must not advance a lagging runtime"
    );

    drop(final_chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn finalize_block_credits_pre_magnolia_fee_to_pbft_beneficiary() {
    let path = temp_db_path("finalize-pre-magnolia-fee");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let receiver = [0x32; 20];
    let signing_key = SigningKey::from_slice(&[8u8; 32]).unwrap();
    let sender: [u8; 20] = address_from_signing_key(&signing_key).into();
    let pbft_block = signed_pbft_block(&signing_key, period, 88);
    let transaction_rlp = vec![0xc1, 0x81];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xB1,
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
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::zero(),
            vote_eligibility_balance_step: DposTokenAmount::zero(),
            validator_maximum_stake: DposTokenAmount::zero(),
            minimum_deposit: DposTokenAmount::zero(),
            commission_change_delta: 0,
            commission_change_frequency: 0,
            delegation_delay: 0,
            dag_vdf_sortition_total_vote_count_until_period: 2.into(),
        },
        FinalChainRewardsConfig {
            magnolia_period: 2.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![transaction], vec![])
        .unwrap();

    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, VALUE_TRANSFER_GAS, VALUE_TRANSFER_GAS)
    );
    assert_eq!(
        balance_of(&final_chain, sender),
        U256::from(1_000_000u64) - U256::from(13u64)
    );
    assert_eq!(balance_of(&final_chain, receiver), U256::from(13u64));
    assert_eq!(
        (*final_chain
            .account_at_block(period.into(), sender)
            .unwrap()
            .unwrap()
            .balance
            .as_u256()),
        U256::from(1_000_000u64) - U256::from(13u64)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_credits_pre_magnolia_fee_to_pbft_beneficiary_for_successful_contract_tx() {
    let path = temp_db_path("finalize-pre-magnolia-contract-success-fee");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let validator = [0x40; 20];
    let sender = [0x41; 20];
    let signing_key = SigningKey::from_slice(&[12u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 90);
    let beneficiary: [u8; 20] = address_from_signing_key(&signing_key).into();
    let gas_price = U256::from(2u64);
    let transaction_rlp = vec![0xc1, 0x82];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xF8,
        sender,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price,
        gas_limit: 100_000,
        data: set_validator_info_input(validator, "pre magnolia", "contract fee success"),
        rlp: transaction_rlp.clone(),
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&transaction_rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            sender,
            0,
            "validator",
            "endpoint",
        )],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
            validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
            minimum_deposit: DposTokenAmount::zero(),
            commission_change_delta: 0,
            commission_change_frequency: 0,
            delegation_delay: 0,
            dag_vdf_sortition_total_vote_count_until_period: 0.into(),
        },
        FinalChainRewardsConfig {
            magnolia_period: 10.into(),
            aspen_part_one_period: u64::MAX.into(),
            aspen_part_two_period: u64::MAX.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![transaction.clone()], vec![])
        .unwrap();
    let tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &transaction);
    let tx_fee = U256::from(tx_gas) * gas_price;

    assert_eq!(receipt_fields(&receipts[0]), (1, tx_gas, tx_gas));
    assert_eq!(balance_of(&final_chain, beneficiary), tx_fee);
    assert_eq!(
        (*final_chain
            .account(sender)
            .unwrap()
            .unwrap()
            .balance
            .as_u256()),
        U256::from(1_000_000u64) - tx_fee
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(10_000u64)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
