use super::*;

#[test]
fn finalize_block_supports_undelegation_v2_cancel_lifecycle() {
    let path = temp_db_path("finalize-dpos-undelegate-v2-cancel");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x62; 20];
    let signing_key = SigningKey::from_slice(&[22u8; 32]).unwrap();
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
    let rewards_config = FinalChainRewardsConfig {
        cornus_period: 0.into(),
        cornus_delegation_locking_period: 10,
        cacti_period: u64::MAX.into(),
        ..Default::default()
    };
    let period_one = 1u64;
    let period_one_block = signed_pbft_block(&signing_key, period_one, 171);
    let undelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD1,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: undelegate_v2_input(validator, U256::from(4_000u64)),
        rlp: vec![0xc1, 0xd1],
    });
    write_period_data(
        &storage,
        period_one,
        &period_one_block,
        std::slice::from_ref(&undelegate_tx.rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![
            genesis_account(validator, U256::from(1_000_000u64)),
            genesis_account(DPOS_CONTRACT_ADDRESS, U256::from(10_000u64)),
        ],
        vec![genesis_validator(validator, U256::from(10_000u64))],
        genesis_dpos_config,
        rewards_config,
    )
    .unwrap();
    final_chain
        .finalize_block(period_one_block, vec![undelegate_tx], vec![])
        .unwrap();

    let period_two = 2u64;
    let period_two_block = signed_pbft_block(&signing_key, period_two, 172);
    let cancel_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD2,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: cancel_undelegate_v2_input(validator, 1),
        rlp: vec![0xc1, 0xd2],
    });
    write_period_data(
        &storage,
        period_two,
        &period_two_block,
        std::slice::from_ref(&cancel_tx.rlp),
    );
    let (_header_rlp, receipts) = final_chain
        .finalize_block(period_two_block, vec![cancel_tx.clone()], vec![])
        .unwrap();
    let cancel_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period_two.into(), &cancel_tx);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, cancel_tx_gas, cancel_tx_gas)
    );
    let logs = receipt_logs(&receipts[0]);
    assert_eq!(logs.len(), 1);
    assert_dpos_amount_log(
        &logs[0],
        DPOS_UNDELEGATE_CANCELED_V2_TOPIC,
        vec![
            address_topic(validator),
            address_topic(validator),
            u64_topic(1),
        ],
        U256::from(4_000u64),
    );
    assert_single_delegation(
        &final_chain,
        period_two,
        validator,
        validator,
        U256::from(10_000u64),
        U256::zero(),
    );
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(period_two.into(), validator)
            .unwrap(),
        10
    );
    let empty_page = final_chain
        .call(dpos_call_request(
            period_two,
            get_undelegations_v2_input(validator, 0),
        ))
        .unwrap();
    assert_eq!(empty_page.gas_used.as_u64(), 0);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
