use super::*;

#[test]
fn finalize_block_reward_split_uses_same_block_setcommission_and_preserves_failed_path() {
    let path = temp_db_path("finalize-dpos-setcommission-minted-reward-split-success");
    let failed_path = temp_db_path("finalize-dpos-setcommission-minted-reward-split-failed");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let sender = [0x71; 20];
    let receiver = [0x72; 20];
    let validator = [0x73; 20];
    let owner = [0x74; 20];
    let initial_commission = 2_500u16;
    let updated_commission = 5_000u16;
    let genesis_validator = genesis_validator_with_metadata(
        validator,
        U256::from(10_000u64),
        owner,
        initial_commission,
        "validator",
        "endpoint",
    );
    let signing_key = SigningKey::from_slice(&[18u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 181);
    let set_commission_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD1,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: set_commission_input(validator, updated_commission),
        rlp: vec![0xc1, 0xD1],
    });
    let transfer_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD2,
        sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(1u64),
        gas_price: U256::zero(),
        gas_limit: 50_000,
        data: vec![],
        rlp: vec![0xc1, 0xD2],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[set_commission_tx.rlp.clone(), transfer_tx.rlp.clone()],
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![genesis_validator],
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
            committee_size: 100,
            magnolia_period: 0.into(),
            aspen_part_one_period: u64::MAX.into(),
            aspen_part_two_period: u64::MAX.into(),
            max_block_author_reward_percent: 0,
            dag_proposers_reward_percent: 100,
            yield_percentage: 20,
            dpos_blocks_per_year: 10,
            rewards_distribution_frequency: vec![(0.into(), 1)],
            ..Default::default()
        },
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            pbft_block.clone(),
            vec![set_commission_tx.clone(), transfer_tx.clone()],
            vec![FinalizationDagBlock {
                author: validator,
                difficulty: 0,
                transaction_hashes: vec![set_commission_tx.hash, transfer_tx.hash],
            }],
        )
        .unwrap();
    assert_eq!(receipts.len(), 2);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (
            1,
            expected_native_contract_tx_gas(&final_chain, period.into(), &set_commission_tx),
            expected_native_contract_tx_gas(&final_chain, period.into(), &set_commission_tx)
        )
    );
    let updated_snapshot = final_chain
        .dpos_snapshot_at_finalized_block(period.into())
        .unwrap();
    assert_eq!(
        updated_snapshot
            .commission_rewards
            .get(&validator)
            .map(|reward| reward.as_u256())
            .unwrap_or_default(),
        U256::from(100u64)
    );
    assert_eq!(
        updated_snapshot
            .delegator_rewards
            .get(&validator)
            .map(|reward| reward.as_u256())
            .unwrap_or_default(),
        U256::from(100u64)
    );
    let updated_validator_info = final_chain
        .call(dpos_call_request(period, get_validator_input(validator)))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&updated_validator_info.code_retval[64..96]),
        U256::from(100u64)
    );
    assert_eq!(
        u256_from_big_endian(&updated_validator_info.code_retval[96..128]),
        U256::from(updated_commission)
    );

    drop(final_chain);
    drop(storage);
    let storage = Arc::new(Storage::new(Config::new(failed_path.clone())).unwrap());
    let failed_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            owner,
            initial_commission,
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
            committee_size: 100,
            magnolia_period: 0.into(),
            aspen_part_one_period: u64::MAX.into(),
            aspen_part_two_period: u64::MAX.into(),
            max_block_author_reward_percent: 0,
            dag_proposers_reward_percent: 100,
            yield_percentage: 20,
            dpos_blocks_per_year: 10,
            rewards_distribution_frequency: vec![(0.into(), 1)],
            ..Default::default()
        },
    )
    .unwrap();
    let failed_commission_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE1,
        sender,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: set_commission_input(validator, updated_commission),
        rlp: vec![0xc1, 0xE1],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[failed_commission_tx.rlp.clone(), transfer_tx.rlp.clone()],
    );
    let failed_receipts = failed_chain
        .finalize_block(
            pbft_block,
            vec![failed_commission_tx.clone(), transfer_tx.clone()],
            vec![FinalizationDagBlock {
                author: validator,
                difficulty: 0,
                transaction_hashes: vec![failed_commission_tx.hash, transfer_tx.hash],
            }],
        )
        .unwrap()
        .1;
    assert_eq!(receipt_fields(&failed_receipts[0]).0, 0);
    let failed_snapshot = failed_chain
        .dpos_snapshot_at_finalized_block(period.into())
        .unwrap();
    assert_eq!(
        failed_snapshot
            .commission_rewards
            .get(&validator)
            .map(|reward| reward.as_u256())
            .unwrap_or_default(),
        U256::from(50u64)
    );
    assert_eq!(
        failed_snapshot
            .delegator_rewards
            .get(&validator)
            .map(|reward| reward.as_u256())
            .unwrap_or_default(),
        U256::from(150u64)
    );
    let failed_validator_info = failed_chain
        .call(dpos_call_request(period, get_validator_input(validator)))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&failed_validator_info.code_retval[96..128]),
        U256::from(initial_commission as u64)
    );

    drop(failed_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_dir_all(failed_path);
}

#[test]
fn finalize_block_supports_claim_commission_rewards() {
    let path = temp_db_path("finalize-dpos-claim-commission-rewards");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let first_period = 1u64;
    let second_period = 2u64;
    let sender = [0x24; 20];
    let receiver = [0x25; 20];
    let validator = [0x26; 20];
    let owner = [0x27; 20];
    let genesis_validator = genesis_validator_with_metadata(
        validator,
        U256::from(10_000u64),
        owner,
        0,
        "validator",
        "endpoint",
    );
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        minimum_deposit: DposTokenAmount::zero(),
        commission_change_delta: 0,
        commission_change_frequency: 0,
        delegation_delay: 0,
        dag_vdf_sortition_total_vote_count_until_period: 0.into(),
    };
    let signing_key = SigningKey::from_slice(&[33u8; 32]).unwrap();
    let first_pbft = signed_pbft_block(&signing_key, first_period, 221);
    let first_transaction_rlp = vec![0xc1, 0x91];
    let first_transaction = test_transaction(TestTransactionInput {
        hash_byte: 0x91,
        sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(1u64),
        gas_price: U256::from(2u64),
        gas_limit: 50_000,
        data: vec![],
        rlp: first_transaction_rlp.clone(),
    });
    write_period_data(
        &storage,
        first_period,
        &first_pbft,
        std::slice::from_ref(&first_transaction_rlp),
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![genesis_validator],
        genesis_dpos_config,
    )
    .unwrap();

    final_chain
        .finalize_block(
            first_pbft,
            vec![first_transaction.clone()],
            vec![FinalizationDagBlock {
                author: validator,
                difficulty: 0,
                transaction_hashes: vec![first_transaction.hash],
            }],
        )
        .unwrap();
    let commission_reward = U256::from(VALUE_TRANSFER_GAS * 2);
    let validator_info = final_chain
        .call(dpos_call_request(
            first_period,
            get_validator_input(validator),
        ))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[64..96]),
        commission_reward
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(10_000u64) + commission_reward
    );

    let second_pbft = signed_pbft_block(&signing_key, second_period, 222);
    let claim_tx = test_transaction(TestTransactionInput {
        hash_byte: 0x92,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: claim_commission_rewards_input(validator),
        rlp: vec![0xc1, 0x92],
    });
    write_period_data(
        &storage,
        second_period,
        &second_pbft,
        std::slice::from_ref(&claim_tx.rlp),
    );

    let (_header_rlp, receipts) = final_chain
        .finalize_block(second_pbft, vec![claim_tx.clone()], vec![])
        .unwrap();
    let claim_tx_gas =
        expected_native_contract_tx_gas(&final_chain, second_period.into(), &claim_tx);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, claim_tx_gas, claim_tx_gas)
    );
    let logs = receipt_logs(&receipts[0]);
    assert_eq!(logs.len(), 1);
    assert_dpos_amount_log(
        &logs[0],
        DPOS_COMMISSION_REWARDS_CLAIMED_TOPIC,
        vec![address_topic(owner), address_topic(validator)],
        commission_reward,
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(10_000u64)
    );
    assert_eq!(balance_of(&final_chain, owner), commission_reward);
    let validator_info = final_chain
        .call(dpos_call_request(
            second_period,
            get_validator_input(validator),
        ))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[64..96]),
        U256::zero()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
