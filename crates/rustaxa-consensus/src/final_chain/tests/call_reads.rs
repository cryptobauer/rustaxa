use super::*;

mod fee_custody;

#[test]
fn phalaenopsis_escrow_transfer_requires_exact_selector_and_activation() {
    let owner = [0x44; 20];
    let phalaenopsis_period = 10;
    let cornus_period = 11;
    let exact = DPOS_PHALA_ESCROW_TRANSFER_SELECTOR.to_vec();

    let pre_fork = decode_dpos_transaction_for_execution(
        &exact,
        owner,
        (phalaenopsis_period - 1).into(),
        u64::MAX.into(),
        cornus_period.into(),
        phalaenopsis_period.into(),
    );
    assert!(matches!(pre_fork, DposTransaction::UnrecognizedInput));

    let at_fork = decode_dpos_transaction_for_execution(
        &exact,
        owner,
        phalaenopsis_period.into(),
        u64::MAX.into(),
        cornus_period.into(),
        phalaenopsis_period.into(),
    );
    assert!(matches!(
        at_fork,
        DposTransaction::PhalaenopsisEscrowTransfer
    ));
    assert_eq!(
        dpos_transaction_required_gas(
            &at_fork,
            phalaenopsis_period.into(),
            u64::MAX.into(),
            cornus_period.into(),
            None,
        )
        .unwrap()
        .as_u64(),
        DPOS_PHALA_ESCROW_TRANSFER_GAS
    );
    assert!(dpos_transaction_is_payable(&at_fork));

    let mut trailing = exact.clone();
    trailing.push(0);
    let trailing = decode_dpos_transaction_for_execution(
        &trailing,
        owner,
        phalaenopsis_period.into(),
        u64::MAX.into(),
        cornus_period.into(),
        phalaenopsis_period.into(),
    );
    assert!(matches!(trailing, DposTransaction::UnrecognizedInput));

    let post_cornus = decode_dpos_transaction_for_execution(
        &exact,
        owner,
        cornus_period.into(),
        u64::MAX.into(),
        cornus_period.into(),
        phalaenopsis_period.into(),
    );
    assert!(matches!(
        post_cornus,
        DposTransaction::PhalaenopsisEscrowTransfer
    ));
    assert!(dpos_transaction_is_payable(&post_cornus));
}

#[test]
fn reads_batch_one_indexes() {
    let path = temp_db_path("batch-one-indexes");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let mut batch = storage.create_write_batch();
    let block_number = 42u64;
    let block_hash = [0xAB; 32];

    storage
        .batch_put_raw(
            &mut batch,
            Column::FinalChainMeta,
            &FinalChain::DB_META_LAST_NUMBER.to_le_bytes(),
            &block_number.to_le_bytes(),
        )
        .unwrap();
    storage
        .batch_put_raw(
            &mut batch,
            Column::FinalChainBlkHashByNumber,
            &block_number.to_le_bytes(),
            &block_hash,
        )
        .unwrap();
    storage
        .batch_put_raw(
            &mut batch,
            Column::FinalChainBlkNumberByHash,
            &block_hash,
            &block_number.to_le_bytes(),
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();

    let final_chain = new_final_chain(storage.clone(), 0, 0, vec![], vec![]);

    assert_eq!(final_chain.last_block_number().unwrap(), block_number);
    assert_eq!(
        final_chain.block_hash(block_number.into()).unwrap(),
        Some(block_hash.to_vec())
    );
    assert_eq!(
        final_chain.block_number(block_hash).unwrap(),
        Some(block_number)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn reads_batch_two_indexes() {
    let path = temp_db_path("batch-two-indexes");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let mut batch = storage.create_write_batch();
    let block_number = 0u64;
    let block_gas_limit = 1000u64;
    let genesis_timestamp = 1234u64;
    let header = header_data_rlp(5, U256::from(6u64));
    let tx_period = 7u64;
    let tx_hash = [0xCD; 32];
    let tx_location = vec![0xC2, 0x07, 0x03];
    let period_data = vec![0xC8, 0xC0, 0xC0, 0xC0, 0xC4, 0x81, 0xAA, 0x81, 0xBB];

    storage
        .batch_put_raw(
            &mut batch,
            Column::FinalChainBlkByNumber,
            &block_number.to_le_bytes(),
            &header,
        )
        .unwrap();
    storage
        .batch_put_raw(&mut batch, Column::TrxPeriod, &tx_hash, &tx_location)
        .unwrap();
    storage
        .batch_put_raw(
            &mut batch,
            Column::PeriodData,
            &tx_period.to_le_bytes(),
            &period_data,
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();

    let final_chain = new_final_chain(
        storage.clone(),
        block_gas_limit,
        genesis_timestamp,
        vec![],
        vec![],
    );

    let full_header = final_chain
        .block_header(block_number.into())
        .unwrap()
        .unwrap();
    let full_header_rlp = Rlp::new(&full_header);
    assert_eq!(full_header_rlp.item_count().unwrap(), 13);
    assert_eq!(
        full_header_rlp.val_at::<H256>(1).unwrap(),
        H256::from_low_u64_be(1)
    );
    assert_eq!(full_header_rlp.val_at::<u64>(7).unwrap(), block_number);
    assert_eq!(full_header_rlp.val_at::<u64>(8).unwrap(), block_gas_limit);
    assert_eq!(
        full_header_rlp.val_at::<u64>(10).unwrap(),
        genesis_timestamp
    );
    assert_eq!(
        final_chain.transaction_location(tx_hash).unwrap(),
        Some(tx_location)
    );
    assert_eq!(final_chain.transaction_count(tx_period.into()).unwrap(), 2);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn call_reads_genesis_dpos_precompile_methods() {
    let path = temp_db_path("call-genesis-dpos");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x10; 20];
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![genesis_validator(validator, U256::from(10_000u64))],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );

    let total_votes = final_chain
        .call(dpos_call_request(
            0,
            DPOS_GET_TOTAL_ELIGIBLE_VOTES_SELECTOR.to_vec(),
        ))
        .unwrap();
    assert_eq!(total_votes.code_err, "");
    assert_eq!(total_votes.gas_used.as_u64(), DPOS_DEFAULT_METHOD_GAS);
    assert_eq!(
        u256_from_big_endian(&total_votes.code_retval),
        U256::from(10u64)
    );

    let eligible = final_chain
        .call(dpos_call_request(
            0,
            dpos_eligibility_address_input(DPOS_IS_VALIDATOR_ELIGIBLE_SELECTOR, validator),
        ))
        .unwrap();
    assert_eq!(eligible.code_err, "");
    assert_eq!(eligible.gas_used.as_u64(), DPOS_DEFAULT_METHOD_GAS);
    assert_eq!(u256_from_big_endian(&eligible.code_retval), U256::one());

    let validator_votes = final_chain
        .call(dpos_call_request(
            0,
            dpos_eligibility_address_input(DPOS_GET_VALIDATOR_ELIGIBLE_VOTES_SELECTOR, validator),
        ))
        .unwrap();
    assert_eq!(validator_votes.code_err, "");
    assert_eq!(validator_votes.gas_used.as_u64(), DPOS_DEFAULT_METHOD_GAS);
    assert_eq!(
        u256_from_big_endian(&validator_votes.code_retval),
        U256::from(10u64)
    );

    let missing_eligible = final_chain
        .call(dpos_call_request(
            0,
            dpos_eligibility_address_input(DPOS_IS_VALIDATOR_ELIGIBLE_SELECTOR, [0x99; 20]),
        ))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&missing_eligible.code_retval),
        U256::zero()
    );

    let mut trailing_input =
        dpos_eligibility_address_input(DPOS_GET_VALIDATOR_ELIGIBLE_VOTES_SELECTOR, validator);
    trailing_input.extend_from_slice(&[0xaa; 32]);
    let trailing = final_chain
        .call(dpos_call_request(0, trailing_input))
        .unwrap();
    assert_eq!(trailing.code_err, "");
    assert_eq!(
        u256_from_big_endian(&trailing.code_retval),
        U256::from(10u64)
    );

    let malformed = final_chain
        .call(dpos_call_request(
            0,
            DPOS_IS_VALIDATOR_ELIGIBLE_SELECTOR.to_vec(),
        ))
        .unwrap();
    assert!(!malformed.code_err.is_empty());
    assert_eq!(malformed.gas_used.as_u64(), DPOS_DEFAULT_METHOD_GAS);

    let mut nonpayable = dpos_call_request(
        0,
        dpos_eligibility_address_input(DPOS_IS_VALIDATOR_ELIGIBLE_SELECTOR, validator),
    );
    nonpayable.value = U256::one().into();
    let nonpayable = final_chain.call(nonpayable).unwrap();
    assert_eq!(nonpayable.code_err, "DPoS method is not payable");
    assert_eq!(nonpayable.gas_used.as_u64(), 0);

    let validator_info = final_chain
        .call(dpos_call_request(0, get_validator_input(validator)))
        .unwrap();
    assert_eq!(validator_info.code_err, "");
    assert_eq!(validator_info.code_retval.len(), 352);
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[0..32]),
        U256::from(32u64)
    );
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[32..64]),
        U256::from(10_000u64)
    );
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[64..96]),
        U256::zero()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn fixed_singleton_calls_preserve_fork_decode_and_lookup_ordering() {
    let pre_path = temp_db_path("fixed-singleton-call-pre-cornus");
    let pre_storage = Arc::new(Storage::new(Config::new(pre_path.clone())).unwrap());
    let validator = [0x51; 20];
    let delegator = [0x52; 20];
    let dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        ..Default::default()
    };
    let pre_chain = FinalChain::new_with_rewards_config(
        pre_storage.clone(),
        1_000_000.into(),
        0,
        vec![],
        vec![genesis_validator(validator, U256::from(10_000u64))],
        dpos_config.clone(),
        FinalChainRewardsConfig {
            cornus_period: 1.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let mut payable_validator = dpos_call_request(0, get_validator_input(validator));
    payable_validator.value = U256::from(7).into();
    let payable_validator = pre_chain.call(payable_validator).unwrap();
    assert_eq!(payable_validator.code_err, "");
    assert_eq!(payable_validator.gas_used.as_u64(), DPOS_GET_METHOD_GAS);

    let missing_validator = pre_chain
        .call(dpos_call_request(0, get_validator_input([0x99; 20])))
        .unwrap();
    assert_eq!(missing_validator.code_err, "Validator does not exist");
    assert_eq!(missing_validator.gas_used.as_u64(), DPOS_GET_METHOD_GAS);

    let malformed_validator = pre_chain
        .call(dpos_call_request(0, DPOS_GET_VALIDATOR_SELECTOR.to_vec()))
        .unwrap();
    assert!(!malformed_validator.code_err.is_empty());
    assert_eq!(malformed_validator.gas_used.as_u64(), DPOS_GET_METHOD_GAS);

    let pre_cornus_v2 = pre_chain
        .call(dpos_call_request(
            0,
            get_undelegation_v2_input(delegator, validator, 1),
        ))
        .unwrap();
    assert_eq!(pre_cornus_v2.code_err, "Method not supported");
    assert_eq!(pre_cornus_v2.gas_used.as_u64(), 0);
    let malformed_pre_cornus_v2 = pre_chain
        .call(dpos_call_request(
            0,
            DPOS_GET_UNDELEGATION_V2_SELECTOR.to_vec(),
        ))
        .unwrap();
    assert_eq!(malformed_pre_cornus_v2.code_err, "Method not supported");
    assert_eq!(malformed_pre_cornus_v2.gas_used.as_u64(), 0);

    let cornus_path = temp_db_path("fixed-singleton-call-cornus");
    let cornus_storage = Arc::new(Storage::new(Config::new(cornus_path.clone())).unwrap());
    let cornus_chain = FinalChain::new_with_rewards_config(
        cornus_storage.clone(),
        1_000_000.into(),
        0,
        vec![],
        vec![genesis_validator(validator, U256::from(10_000u64))],
        dpos_config,
        FinalChainRewardsConfig {
            cornus_period: 0.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let mut snapshot = cornus_chain.dpos_snapshot(0.into()).unwrap();
    assert_eq!(
        create_undelegation_v2(
            &mut snapshot,
            delegator,
            validator,
            stored_amount(U256::from(321u64)),
            77,
        )
        .unwrap(),
        1
    );
    cornus_chain
        .insert_dpos_snapshot(0.into(), snapshot)
        .unwrap();

    let mut permissive_v2 = get_undelegation_v2_input(delegator, validator, 1);
    permissive_v2[4] = 0xa1;
    permissive_v2[36] = 0xb2;
    permissive_v2[68] = 0xc3;
    permissive_v2.extend_from_slice(&[0xdd; 32]);
    let existing = cornus_chain
        .call(dpos_call_request(0, permissive_v2))
        .unwrap();
    assert_eq!(existing.code_err, "");
    assert_eq!(existing.gas_used.as_u64(), DPOS_GET_METHOD_GAS);
    assert_eq!(existing.code_retval.len(), 5 * 32);
    assert_eq!(
        u256_from_big_endian(&existing.code_retval[0..32]),
        U256::from(321u64)
    );
    assert_eq!(
        u256_from_big_endian(&existing.code_retval[32..64]),
        U256::from(77u64)
    );
    assert_eq!(
        &existing.code_retval[64..96],
        &abi_word_from_address(validator)
    );
    assert_eq!(
        u256_from_big_endian(&existing.code_retval[96..128]),
        U256::one()
    );
    assert_eq!(
        u256_from_big_endian(&existing.code_retval[128..160]),
        U256::one()
    );

    let missing_v2 = cornus_chain
        .call(dpos_call_request(
            0,
            get_undelegation_v2_input(delegator, validator, 2),
        ))
        .unwrap();
    assert_eq!(missing_v2.code_err, "Undelegation does not exist");
    assert_eq!(missing_v2.gas_used.as_u64(), DPOS_GET_METHOD_GAS);
    let malformed_v2 = cornus_chain
        .call(dpos_call_request(
            0,
            DPOS_GET_UNDELEGATION_V2_SELECTOR.to_vec(),
        ))
        .unwrap();
    assert!(!malformed_v2.code_err.is_empty());
    assert_eq!(malformed_v2.gas_used.as_u64(), DPOS_GET_METHOD_GAS);

    let mut nonpayable_v2 =
        dpos_call_request(0, get_undelegation_v2_input(delegator, validator, 1));
    nonpayable_v2.value = U256::one().into();
    let nonpayable_v2 = cornus_chain.call(nonpayable_v2).unwrap();
    assert_eq!(nonpayable_v2.code_err, "DPoS method is not payable");
    assert_eq!(nonpayable_v2.gas_used.as_u64(), 0);

    let mut corrupt_snapshot = pre_chain.dpos_snapshot(0.into()).unwrap();
    corrupt_snapshot.total_stakes.remove(&validator);
    pre_chain
        .insert_dpos_snapshot(0.into(), corrupt_snapshot.clone())
        .unwrap();
    let direct_error = pre_chain
        .call(dpos_call_request(0, get_validator_input(validator)))
        .unwrap_err();
    assert!(direct_error.to_string().contains("orphan rows found"));
    let native_error = pre_chain
        .apply_dpos_fixed_singleton_read(
            &corrupt_snapshot,
            0.into(),
            DposTransaction::GetValidator(Ok(validator)),
        )
        .unwrap_err();
    assert!(native_error.to_string().contains("orphan rows found"));

    let orphan_key = SigningKey::from_slice(&[81u8; 32]).unwrap();
    let orphan_validator: [u8; 20] = address_from_signing_key(&orphan_key).into();
    let mut marker_only_snapshot = corrupt_snapshot;
    marker_only_snapshot
        .redelegate_same_validator_corruption
        .insert(orphan_validator);
    pre_chain
        .insert_dpos_snapshot(0.into(), marker_only_snapshot.clone())
        .unwrap();
    let marker_direct_error = pre_chain
        .call(dpos_call_request(0, get_validator_input(orphan_validator)))
        .unwrap_err();
    assert!(
        marker_direct_error
            .to_string()
            .contains("orphan rows found")
    );
    let marker_native_error = pre_chain
        .apply_dpos_fixed_singleton_read(
            &marker_only_snapshot,
            0.into(),
            DposTransaction::GetValidator(Ok(orphan_validator)),
        )
        .unwrap_err();
    assert!(
        marker_native_error
            .to_string()
            .contains("orphan rows found")
    );

    let registration_input = register_validator_input(
        orphan_validator,
        &register_validator_proof(&orphan_key, orphan_validator, None),
        [0x81; 32],
        2_500,
        "orphan validator",
        "orphan endpoint",
    );
    let mut registration = decode_dpos_register_validator(&registration_input, [0x54; 20]).unwrap();
    registration.stake = u256_to_big_endian(U256::from(10_000u64));
    let registration_error = pre_chain
        .apply_dpos_registration(&mut marker_only_snapshot, registration, 0.into())
        .unwrap_err();
    assert!(registration_error.to_string().contains("orphan rows found"));

    drop(pre_chain);
    drop(pre_storage);
    drop(cornus_chain);
    drop(cornus_storage);
    let _ = std::fs::remove_dir_all(pre_path);
    let _ = std::fs::remove_dir_all(cornus_path);
}
