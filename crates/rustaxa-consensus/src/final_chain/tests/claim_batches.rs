use super::*;

#[test]
fn finalize_block_supports_auto_claim_on_dpos_stake_mutation() {
    let path = temp_db_path("finalize-dpos-mutation-with-pending-reward");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x68; 20];
    let receiver = [0x69; 20];
    let signing_key = SigningKey::from_slice(&[20u8; 32]).unwrap();
    let first_period = 1u64;
    let first_pbft = signed_pbft_block(&signing_key, first_period, 201);
    let transaction_rlp = vec![0xc1, 0xC1];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xC1,
        sender: validator,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(1u64),
        gas_price: U256::zero(),
        gas_limit: 50_000,
        data: vec![],
        rlp: transaction_rlp.clone(),
    });
    let transaction_hash = transaction.hash;
    write_period_data(
        &storage,
        first_period,
        &first_pbft,
        std::slice::from_ref(&transaction_rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(validator, U256::from(1_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            [0x6a; 20],
            2_500,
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

    final_chain
        .finalize_block(
            first_pbft,
            vec![transaction],
            vec![FinalizationDagBlock {
                author: validator,
                difficulty: 0,
                transaction_hashes: vec![transaction_hash],
            }],
        )
        .unwrap();
    assert_single_delegation(
        &final_chain,
        first_period,
        validator,
        validator,
        U256::from(10_000u64),
        U256::from(150u64),
    );
    let first_period_contract_balance = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);

    let second_period = 2u64;
    let second_pbft = signed_pbft_block(&signing_key, second_period, 202);
    let delegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC2,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::from(1_000u64),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: delegate_input(validator),
        rlp: vec![0xc1, 0xC2],
    });
    write_period_data(
        &storage,
        second_period,
        &second_pbft,
        std::slice::from_ref(&delegate_tx.rlp),
    );

    let (_header_rlp, receipts) = final_chain
        .finalize_block(second_pbft, vec![delegate_tx], vec![])
        .unwrap();
    let logs = receipt_logs(&receipts[0]);
    assert_eq!(logs.len(), 2);
    assert_dpos_amount_log(
        &logs[0],
        DPOS_REWARDS_CLAIMED_TOPIC,
        vec![address_topic(validator), address_topic(validator)],
        U256::from(150u64),
    );
    assert_dpos_amount_log(
        &logs[1],
        DPOS_DELEGATED_TOPIC,
        vec![address_topic(validator), address_topic(validator)],
        U256::from(1_000u64),
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        first_period_contract_balance - U256::from(150u64) + U256::from(1_000u64)
    );
    assert_eq!(balance_of(&final_chain, validator), U256::from(999_149u64));

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_supports_claim_all_rewards() {
    let path = temp_db_path("finalize-dpos-claim-all-rewards");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x70; 20];
    let receiver = [0x71; 20];
    let signing_key = SigningKey::from_slice(&[21u8; 32]).unwrap();
    let first_period = 1u64;
    let first_pbft = signed_pbft_block(&signing_key, first_period, 203);
    let transaction_rlp = vec![0xc1, 0xD1];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xD1,
        sender: validator,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(1u64),
        gas_price: U256::zero(),
        gas_limit: 50_000,
        data: vec![],
        rlp: transaction_rlp.clone(),
    });
    let transaction_hash = transaction.hash;
    write_period_data(
        &storage,
        first_period,
        &first_pbft,
        std::slice::from_ref(&transaction_rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(validator, U256::from(1_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            [0x72; 20],
            2_500,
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
            fix_claim_all_block_num: u64::MAX.into(),
            ..Default::default()
        },
    )
    .unwrap();

    final_chain
        .finalize_block(
            first_pbft,
            vec![transaction],
            vec![FinalizationDagBlock {
                author: validator,
                difficulty: 0,
                transaction_hashes: vec![transaction_hash],
            }],
        )
        .unwrap();
    assert_single_delegation(
        &final_chain,
        first_period,
        validator,
        validator,
        U256::from(10_000u64),
        U256::from(150u64),
    );
    let first_period_contract_balance = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);

    let second_period = 2u64;
    let second_pbft = signed_pbft_block(&signing_key, second_period, 204);
    let claim_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD2,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: claim_all_rewards_input(),
        rlp: vec![0xc1, 0xD2],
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
    let claim_all_gas =
        expected_native_contract_tx_gas(&final_chain, second_period.into(), &claim_tx);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, claim_all_gas, claim_all_gas)
    );
    let logs = receipt_logs(&receipts[0]);
    assert_eq!(logs.len(), 1);
    assert_dpos_amount_log(
        &logs[0],
        DPOS_REWARDS_CLAIMED_TOPIC,
        vec![address_topic(validator), address_topic(validator)],
        U256::from(150u64),
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        first_period_contract_balance - U256::from(150u64)
    );
    assert_eq!(
        balance_of(&final_chain, validator),
        U256::from(1_000_149u64)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_supports_legacy_batch_claim_all_rewards() {
    let path = temp_db_path("finalize-dpos-claim-all-rewards-batch");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x70; 20];
    let receiver = [0x71; 20];
    let signing_key = SigningKey::from_slice(&[21u8; 32]).unwrap();
    let first_period = 1u64;
    let first_pbft = signed_pbft_block(&signing_key, first_period, 207);
    let transaction_rlp = vec![0xc1, 0xD3];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xD3,
        sender: validator,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(1u64),
        gas_price: U256::zero(),
        gas_limit: 50_000,
        data: vec![],
        rlp: transaction_rlp.clone(),
    });
    let transaction_hash = transaction.hash;
    write_period_data(
        &storage,
        first_period,
        &first_pbft,
        std::slice::from_ref(&transaction_rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(validator, U256::from(1_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            [0x72; 20],
            2_500,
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

    final_chain
        .finalize_block(
            first_pbft,
            vec![transaction],
            vec![FinalizationDagBlock {
                author: validator,
                difficulty: 0,
                transaction_hashes: vec![transaction_hash],
            }],
        )
        .unwrap();
    assert_single_delegation(
        &final_chain,
        first_period,
        validator,
        validator,
        U256::from(10_000u64),
        U256::from(150u64),
    );
    let first_period_contract_balance = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);

    let second_period = 2u64;
    let second_pbft = signed_pbft_block(&signing_key, second_period, 208);
    let claim_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD4,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: claim_all_rewards_batch_input(0),
        rlp: vec![0xc1, 0xD4],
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
    let claim_all_gas =
        expected_native_contract_tx_gas(&final_chain, second_period.into(), &claim_tx);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, claim_all_gas, claim_all_gas)
    );
    let logs = receipt_logs(&receipts[0]);
    assert_eq!(logs.len(), 1);
    assert_dpos_amount_log(
        &logs[0],
        DPOS_REWARDS_CLAIMED_TOPIC,
        vec![address_topic(validator), address_topic(validator)],
        U256::from(150u64),
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        first_period_contract_balance - U256::from(150u64)
    );
    assert_eq!(
        balance_of(&final_chain, validator),
        U256::from(1_000_149u64)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
