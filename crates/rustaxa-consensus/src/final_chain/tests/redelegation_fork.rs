use super::*;

#[test]
fn finalize_block_applies_redelegate_correction_at_activation_block() {
    let path = temp_db_path("finalize-dpos-redelegate-hardfork-fix");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period_one = 1u64;
    let period_two = 2u64;
    let period_three = 3u64;
    let validator_key = SigningKey::from_slice(&[0xD1u8; 32]).unwrap();
    let validator: [u8; 20] = address_from_signing_key(&validator_key).into();
    let owner_key = SigningKey::from_slice(&[0xD0u8; 32]).unwrap();
    let owner: [u8; 20] = address_from_signing_key(&owner_key).into();
    let pbft_signing_key = SigningKey::from_slice(&[0xD2u8; 32]).unwrap();
    let period_one_block = signed_pbft_block(&pbft_signing_key, period_one, 201);
    let period_two_block = signed_pbft_block(&pbft_signing_key, period_two, 202);
    let period_three_block = signed_pbft_block(&pbft_signing_key, period_three, 203);
    let pre_fix_redelegation = test_transaction(TestTransactionInput {
        hash_byte: 0xD3,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 150_000,
        data: redelegate_input(validator, validator, U256::from(1_000u64)),
        rlp: vec![0xc1, 0xD3],
    });
    let fix_block_redelegation = test_transaction(TestTransactionInput {
        hash_byte: 0xD4,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 150_000,
        data: redelegate_input(validator, validator, U256::from(1_000u64)),
        rlp: vec![0xc1, 0xD4],
    });
    let post_fix_redelegation = test_transaction(TestTransactionInput {
        hash_byte: 0xD5,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 2,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 150_000,
        data: redelegate_input(validator, validator, U256::from(1_000u64)),
        rlp: vec![0xc1, 0xD5],
    });
    let post_fix_claim = test_transaction(TestTransactionInput {
        hash_byte: 0xD6,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 3,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 150_000,
        data: claim_rewards_input(validator),
        rlp: vec![0xc1, 0xD6],
    });
    write_period_data(
        &storage,
        period_one,
        &period_one_block,
        std::slice::from_ref(&pre_fix_redelegation.rlp),
    );
    write_period_data(
        &storage,
        period_two,
        &period_two_block,
        std::slice::from_ref(&fix_block_redelegation.rlp),
    );
    write_period_data(
        &storage,
        period_three,
        &period_three_block,
        &[
            post_fix_redelegation.rlp.clone(),
            post_fix_claim.rlp.clone(),
        ],
    );
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(10_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        minimum_deposit: DposTokenAmount::zero(),
        commission_change_delta: 0,
        commission_change_frequency: 0,
        delegation_delay: 0,
        dag_vdf_sortition_total_vote_count_until_period: 0.into(),
    };
    let rewards_config = FinalChainRewardsConfig {
        fix_redelegate_block_num: period_two.into(),
        redelegations: vec![RedelegationCorrection {
            validator,
            delegator: validator,
            amount: DposTokenAmount::from(U256::from(1_000u64)),
        }],
        ..Default::default()
    };
    let rewards_config_clone = rewards_config.clone();
    let mut genesis_validator = genesis_validator_with_metadata(
        validator,
        U256::from(15_000u64),
        validator,
        2_500,
        "validator",
        "endpoint",
    );
    genesis_validator.metadata.owner = owner;
    genesis_validator.delegations = vec![
        (owner, u256_to_big_endian(U256::from(10_000u64))),
        (validator, u256_to_big_endian(U256::from(5_000u64))),
    ];
    let genesis_validator_clone = genesis_validator.clone();
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![
            genesis_account(owner, U256::from(11_000u64)),
            genesis_account(validator, U256::from(2_000_000u64)),
        ],
        vec![genesis_validator_clone],
        genesis_dpos_config.clone(),
        rewards_config_clone,
    )
    .unwrap();
    final_chain
        .dpos_snapshots
        .lock()
        .unwrap()
        .get_mut(&0.into())
        .unwrap()
        .delegator_rewards
        .insert(validator, stored_amount(U256::from(1_000u64)));
    let validator_balance_before = balance_of(&final_chain, validator);

    let _ = final_chain
        .finalize_block(period_one_block, vec![pre_fix_redelegation], vec![])
        .unwrap();

    let snapshot_one = final_chain.dpos_snapshot(period_one.into()).unwrap();
    assert_eq!(
        u256_from_big_endian(
            &snapshot_one
                .total_stakes
                .get(&validator)
                .expect("missing first validator stake")
                .to_snapshot_bytes(),
        ),
        U256::from(16_000u64)
    );
    assert_eq!(snapshot_one.total_vote_count, 1);
    assert_eq!(snapshot_one.vote_counts.get(&validator), Some(&1));
    assert_eq!(
        snapshot_one
            .delegator_rewards
            .get(&validator)
            .map(|rewards| rewards.as_u256()),
        Some(U256::from(1_000u64))
    );
    assert_eq!(
        balance_of(&final_chain, validator),
        validator_balance_before + U256::from(333u64)
    );
    let (_, period_two_receipts) = final_chain
        .finalize_block(period_two_block, vec![fix_block_redelegation], vec![])
        .unwrap();
    assert_eq!(receipt_fields(&period_two_receipts[0]).0, 1);
    let snapshot_two = final_chain.dpos_snapshot(period_two.into()).unwrap();
    assert_eq!(
        u256_from_big_endian(
            &snapshot_two
                .total_stakes
                .get(&validator)
                .expect("missing second validator stake")
                .to_snapshot_bytes(),
        ),
        U256::from(16_000u64)
    );
    assert_eq!(snapshot_two.total_vote_count, 1);
    assert_eq!(snapshot_two.vote_counts.get(&validator), Some(&1));
    assert_eq!(
        snapshot_two.delegations[&validator][&validator].as_u256(),
        U256::from(5_000u64),
        "the fix-block correction must not subtract authoritative principal"
    );
    assert_eq!(
        snapshot_two
            .delegator_rewards
            .get(&validator)
            .map(|rewards| rewards.as_u256()),
        Some(U256::from(1_000u64))
    );
    assert_eq!(
        balance_of(&final_chain, validator),
        validator_balance_before + U256::from(333u64)
    );

    let (_, receipts) = final_chain
        .finalize_block(
            period_three_block,
            vec![post_fix_redelegation, post_fix_claim],
            vec![],
        )
        .unwrap();
    assert_eq!(receipt_fields(&receipts[0]).0, 0);
    assert_eq!(receipt_fields(&receipts[1]).0, 1);
    let snapshot_three = final_chain.dpos_snapshot(period_three.into()).unwrap();
    assert_eq!(
        u256_from_big_endian(
            &snapshot_three
                .total_stakes
                .get(&validator)
                .expect("missing third validator stake")
                .to_snapshot_bytes(),
        ),
        U256::from(16_000u64)
    );
    assert_eq!(snapshot_three.total_vote_count, 1);
    assert_eq!(snapshot_three.vote_counts.get(&validator), Some(&1));
    assert!(
        snapshot_three
            .delegator_rewards
            .get(&validator)
            .is_none_or(|rewards| rewards.as_u256().is_zero())
    );
    assert_eq!(
        balance_of(&final_chain, validator),
        validator_balance_before + U256::from(645u64)
    );

    drop(final_chain);
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(validator, U256::from(2_000_000u64))],
        vec![genesis_validator],
        genesis_dpos_config,
        rewards_config,
    )
    .unwrap();
    let snapshot_three_after_restart = final_chain.dpos_snapshot(period_three.into()).unwrap();
    assert_eq!(
        u256_from_big_endian(
            &snapshot_three_after_restart
                .total_stakes
                .get(&validator)
                .expect("missing restart validator stake")
                .to_snapshot_bytes(),
        ),
        U256::from(16_000u64)
    );
    assert_eq!(snapshot_three_after_restart.total_vote_count, 1);
    assert_eq!(
        snapshot_three_after_restart.vote_counts.get(&validator),
        Some(&1)
    );
    assert_eq!(
        snapshot_three_after_restart.delegations[&validator][&validator].as_u256(),
        U256::from(5_000u64)
    );
    assert!(
        snapshot_three_after_restart
            .delegator_rewards
            .get(&validator)
            .is_none_or(|rewards| rewards.as_u256().is_zero())
    );
    assert_eq!(
        balance_of(&final_chain, validator),
        validator_balance_before + U256::from(645u64)
    );
    let mut snapshot_one_after_restart = final_chain.dpos_snapshot(period_one.into()).unwrap();
    let mut accounts_after_restart = final_chain.current_account_snapshot().unwrap();
    let err = final_chain
        .apply_dpos_redelegate(
            &mut snapshot_one_after_restart,
            &mut accounts_after_restart,
            validator,
            validator,
            validator,
            u256_to_big_endian(U256::from(1_000u64)),
            period_one.into(),
        )
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("repeated reward-bearing same-validator redelegation")
    );
    assert!(
        snapshot_three_after_restart
            .redelegate_same_validator_corruption
            .contains(&validator)
    );

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
