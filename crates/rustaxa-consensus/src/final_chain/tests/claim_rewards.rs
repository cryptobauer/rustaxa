use super::*;

#[test]
fn finalize_block_supports_claim_rewards() {
    let path = temp_db_path("finalize-dpos-claim-rewards");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x73; 20];
    let receiver = [0x74; 20];
    let signing_key = SigningKey::from_slice(&[22u8; 32]).unwrap();
    let first_period = 1u64;
    let first_pbft = signed_pbft_block(&signing_key, first_period, 205);
    let transaction_rlp = vec![0xc1, 0xE1];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xE1,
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
            [0x75; 20],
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
    let second_pbft = signed_pbft_block(&signing_key, second_period, 206);
    let claim_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE2,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: claim_rewards_input(validator),
        rlp: vec![0xc1, 0xE2],
    });
    write_period_data(
        &storage,
        second_period,
        &second_pbft,
        std::slice::from_ref(&claim_tx.rlp),
    );

    let (_header_rlp, receipts) = final_chain
        .finalize_block(second_pbft, vec![claim_tx], vec![])
        .unwrap();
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
fn finalize_block_fails_claim_rewards_for_missing_delegation() {
    let path = temp_db_path("finalize-dpos-claim-rewards-missing-delegation");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x73; 20];
    let missing_validator = [0x74; 20];
    let signing_key = SigningKey::from_slice(&[22u8; 32]).unwrap();
    let first_period = 1u64;
    let second_period = 2u64;
    let first_pbft = signed_pbft_block(&signing_key, first_period, 205);
    let second_pbft = signed_pbft_block(&signing_key, second_period, 206);
    write_period_data(&storage, first_period, &first_pbft, &[]);

    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(validator, U256::from(1_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            [0x75; 20],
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
            rewards_distribution_frequency: vec![(10_000u64.into(), 1)],
            ..Default::default()
        },
    )
    .unwrap();

    let _ = final_chain
        .finalize_block(first_pbft, vec![], vec![])
        .unwrap();
    let gas_price = U256::from(3u64);
    let sender_balance_before = balance_of(&final_chain, validator);
    let dpos_contract_balance_before = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);
    let snapshot_before = final_chain.dpos_snapshot(first_period.into()).unwrap();

    let failed_claim_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE2,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price,
        gas_limit: 100_000,
        data: claim_rewards_input(missing_validator),
        rlp: vec![0xc1, 0xE2],
    });
    let failed_claim_gas =
        expected_native_contract_tx_gas(&final_chain, second_period.into(), &failed_claim_tx);
    write_period_data(
        &storage,
        second_period,
        &second_pbft,
        std::slice::from_ref(&failed_claim_tx.rlp),
    );

    let (_header_rlp, receipts) = final_chain
        .finalize_block(second_pbft, vec![failed_claim_tx], vec![])
        .unwrap();

    assert_eq!(receipts.len(), 1);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (0, failed_claim_gas, failed_claim_gas)
    );
    assert!(receipt_logs(&receipts[0]).is_empty());
    let snapshot_after = final_chain.dpos_snapshot(second_period.into()).unwrap();
    assert_eq!(snapshot_after.total_stakes, snapshot_before.total_stakes);
    assert_eq!(
        snapshot_after.total_vote_count,
        snapshot_before.total_vote_count
    );
    assert_eq!(snapshot_after.delegations, snapshot_before.delegations);
    assert_eq!(
        snapshot_after.delegation_reward_cursors,
        snapshot_before.delegation_reward_cursors
    );
    assert_eq!(
        snapshot_after.delegator_rewards,
        snapshot_before.delegator_rewards
    );
    assert_eq!(
        snapshot_after.validator_reward_per_stake,
        snapshot_before.validator_reward_per_stake
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        dpos_contract_balance_before
    );
    assert_eq!(final_chain.account(validator).unwrap().unwrap().nonce, 1);
    assert_eq!(
        balance_of(&final_chain, validator),
        sender_balance_before - U256::from(failed_claim_gas) * gas_price
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
