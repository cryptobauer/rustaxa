use super::*;

pub(super) fn slashing_call_request(block_number: u64, input: Vec<u8>) -> FinalChainCallRequest {
    FinalChainCallRequest {
        block_number: block_number.into(),
        sender: [0u8; 20],
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        value: U256::zero().into(),
        gas_price: U256::zero().into(),
        gas_limit: 1_000_000.into(),
        input,
    }
}

pub(super) fn commit_double_voting_proof_input(vote_a: &[u8], vote_b: &[u8]) -> Vec<u8> {
    let tail_a = abi_bytes_tail(vote_a);
    let tail_b = abi_bytes_tail(vote_b);
    let offset_a = 64u64;
    let offset_b = offset_a + tail_a.len() as u64;
    let mut input = SLASHING_COMMIT_DOUBLE_VOTING_PROOF_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_u64(offset_a));
    input.extend_from_slice(&abi_word_from_u64(offset_b));
    input.extend_from_slice(&tail_a);
    input.extend_from_slice(&tail_b);
    input
}

pub(super) fn get_jail_block_input(validator: [u8; 20]) -> Vec<u8> {
    let mut input = SLASHING_GET_JAIL_BLOCK_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(validator));
    input
}

pub(super) fn get_jailed_validators_input() -> Vec<u8> {
    SLASHING_GET_JAILED_VALIDATORS_SELECTOR.to_vec()
}

pub(super) fn assert_finalize_block_executes_slashing(magnolia_period: u64, cacti_period: u64) {
    assert_finalize_block_executes_slashing_for_stage(
        magnolia_period,
        cacti_period,
        rustaxa_types::evm_correction::CorrectionStage::Historical,
    );
}

pub(super) fn assert_finalize_block_executes_slashing_for_stage(
    magnolia_period: u64,
    cacti_period: u64,
    stage: rustaxa_types::evm_correction::CorrectionStage,
) {
    let path = temp_db_path("finalize-slashing-double-vote");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator_key = SigningKey::from_slice(&[0x51; 32]).unwrap();
    let validator_h160 = address_from_signing_key(&validator_key);
    let mut validator = [0u8; 20];
    validator.copy_from_slice(validator_h160.as_bytes());
    let submitter = [0x52; 20];
    let period = 1u64;
    let block_signing_key = SigningKey::from_slice(&[0x53; 32]).unwrap();
    let pbft = signed_pbft_block(&block_signing_key, period, 241);
    let sortition = legacy_vrf_sortition_rlp(period, 2, 4, 0x5a);
    let vote_a = signed_legacy_pbft_vote(&validator_key, H256::from_low_u64_be(100), &sortition);
    let vote_b = signed_legacy_pbft_vote(&validator_key, H256::from_low_u64_be(101), &sortition);
    let input = commit_double_voting_proof_input(&vote_a, &vote_b);
    let first_tx_rlp = vec![0xc1, 0xD1];
    let second_tx_rlp = vec![0xc1, 0xD2];
    let first_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD1,
        sender: submitter,
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: input.clone(),
        rlp: first_tx_rlp.clone(),
    });
    let duplicate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD2,
        sender: submitter,
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: input,
        rlp: second_tx_rlp.clone(),
    });
    write_period_data(
        &storage,
        period,
        &pbft,
        &[first_tx_rlp.clone(), second_tx_rlp.clone()],
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        300_000.into(),
        0,
        vec![genesis_account(submitter, U256::from(1_000_000u64))],
        vec![genesis_validator(validator, U256::from(10_000u64))],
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
            magnolia_period: magnolia_period.into(),
            cacti_period: cacti_period.into(),
            magnolia_jail_time: 2,
            cacti_jail_time: 2,
            ..Default::default()
        },
    )
    .unwrap()
    .with_correction_stage(stage);

    let (_header, receipts) = final_chain
        .finalize_block(pbft, vec![first_tx.clone(), duplicate_tx.clone()], vec![])
        .unwrap();
    let first_tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &first_tx);
    let duplicate_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &duplicate_tx);

    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, first_tx_gas, first_tx_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[1]),
        (0, duplicate_tx_gas, first_tx_gas + duplicate_tx_gas)
    );
    let logs = receipt_logs(&receipts[0]);
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].address, SLASHING_CONTRACT_ADDRESS);
    assert_eq!(
        logs[0].topics,
        vec![
            SLASHING_JAILED_TOPIC,
            address_topic(validator),
            u64_topic(period),
            u64_topic(period + 2)
        ]
    );
    assert_eq!(
        logs[0].data,
        abi_word_from_u64(u64::from(SLASHING_DOUBLE_VOTING_BEHAVIOUR)).to_vec()
    );
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(period.into(), validator)
            .unwrap(),
        0
    );
    assert_eq!(
        final_chain
            .dpos_eligible_total_vote_count(period.into())
            .unwrap(),
        0
    );
    let jail_block = final_chain
        .call(slashing_call_request(
            period,
            get_jail_block_input(validator),
        ))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&jail_block.code_retval),
        U256::from(period + 2)
    );
    let jailed_validators = final_chain
        .call(slashing_call_request(period, get_jailed_validators_input()))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&jailed_validators.code_retval[0..32]),
        U256::from(32)
    );
    assert_eq!(
        u256_from_big_endian(&jailed_validators.code_retval[32..64]),
        U256::from(1)
    );
    assert_eq!(&jailed_validators.code_retval[76..96], &validator);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

pub(super) fn finalize_block_does_not_double_charge_duplicate_slashing_proof_value_for_stage(
    stage: rustaxa_types::evm_correction::CorrectionStage,
) {
    let path = temp_db_path("finalize-slashing-double-vote-duplicate-value");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator_key = SigningKey::from_slice(&[0x62; 32]).unwrap();
    let validator_h160 = address_from_signing_key(&validator_key);
    let mut validator = [0u8; 20];
    validator.copy_from_slice(validator_h160.as_bytes());
    let submitter = [0x63; 20];
    let period = 1u64;
    let block_signing_key = SigningKey::from_slice(&[0x64; 32]).unwrap();
    let pbft = signed_pbft_block(&block_signing_key, period, 243);
    let sortition = legacy_vrf_sortition_rlp(period, 2, 4, 0x5c);
    let vote_a = signed_legacy_pbft_vote(&validator_key, H256::from_low_u64_be(300), &sortition);
    let vote_b = signed_legacy_pbft_vote(&validator_key, H256::from_low_u64_be(301), &sortition);
    let input = commit_double_voting_proof_input(&vote_a, &vote_b);
    let first_value = U256::from(777u64);
    let duplicate_value = U256::from(888u64);
    let gas_price = U256::from(3u64);
    let first_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD4,
        sender: submitter,
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        nonce: 0,
        value: first_value,
        gas_price,
        gas_limit: 100_000,
        data: input.clone(),
        rlp: vec![0xc1, 0xd4],
    });
    let duplicate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD5,
        sender: submitter,
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        nonce: 1,
        value: duplicate_value,
        gas_price,
        gas_limit: 100_000,
        data: input,
        rlp: vec![0xc1, 0xd5],
    });
    write_period_data(
        &storage,
        period,
        &pbft,
        &[first_tx.rlp.clone(), duplicate_tx.rlp.clone()],
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        300_000.into(),
        0,
        vec![genesis_account(submitter, U256::from(1_000_000u64))],
        vec![genesis_validator(validator, U256::from(10_000u64))],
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
            magnolia_period: 1.into(),
            cacti_period: 1.into(),
            magnolia_jail_time: 2,
            cacti_jail_time: 2,
            ..Default::default()
        },
    )
    .unwrap()
    .with_correction_stage(stage);

    let (_header, receipts) = final_chain
        .finalize_block(pbft, vec![first_tx.clone(), duplicate_tx.clone()], vec![])
        .unwrap();
    let first_tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &first_tx);
    let duplicate_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &duplicate_tx);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, first_tx_gas, first_tx_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[1]),
        (0, duplicate_tx_gas, first_tx_gas + duplicate_tx_gas)
    );
    assert_eq!(
        balance_of(&final_chain, submitter),
        U256::from(1_000_000u64)
            .checked_sub(
                (U256::from(first_tx_gas)
                    .checked_add(U256::from(duplicate_tx_gas))
                    .unwrap())
                .checked_mul(gas_price)
                .unwrap()
            )
            .expect("submitter sender balance must remain non-negative")
            - first_value
    );
    assert_eq!(
        balance_of(&final_chain, SLASHING_CONTRACT_ADDRESS),
        first_value
    );
    let slashing_account = final_chain
        .account(SLASHING_CONTRACT_ADDRESS)
        .unwrap()
        .unwrap();
    assert_eq!(slashing_account.nonce, 1);
    assert_eq!(*slashing_account.balance.as_u256(), first_value);

    let header_before_restart = final_chain.block_header(period.into()).unwrap().unwrap();
    drop(final_chain);
    drop(storage);

    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let restart_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        300_000.into(),
        0,
        vec![genesis_account(submitter, U256::from(1_000_000u64))],
        vec![genesis_validator(validator, U256::from(10_000u64))],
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
            magnolia_period: 1.into(),
            cacti_period: 1.into(),
            magnolia_jail_time: 2,
            cacti_jail_time: 2,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        restart_chain.block_header(period.into()).unwrap().unwrap(),
        header_before_restart
    );
    assert_eq!(
        restart_chain
            .transaction_receipt_rlp(period.into(), 1.into())
            .unwrap()
            .unwrap(),
        receipts[1].clone()
    );
    assert_eq!(
        restart_chain
            .account(SLASHING_CONTRACT_ADDRESS)
            .unwrap()
            .unwrap()
            .nonce,
        1
    );
    assert_eq!(
        balance_of(&restart_chain, SLASHING_CONTRACT_ADDRESS),
        first_value
    );
    assert_eq!(restart_chain.account(submitter).unwrap().unwrap().nonce, 2);

    drop(restart_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

pub(super) fn finalize_block_does_not_charge_value_on_invalid_slashing_proof_and_preserves_state_for_stage(
    stage: rustaxa_types::evm_correction::CorrectionStage,
) {
    let path = temp_db_path("finalize-slashing-double-vote-invalid-proof");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator_key = SigningKey::from_slice(&[0x72; 32]).unwrap();
    let validator_h160 = address_from_signing_key(&validator_key);
    let mut validator = [0u8; 20];
    validator.copy_from_slice(validator_h160.as_bytes());
    let submitter = [0x73; 20];
    let period = 1u64;
    let block_signing_key = SigningKey::from_slice(&[0x74; 32]).unwrap();
    let pbft = signed_pbft_block(&block_signing_key, period, 244);
    let tx_value = U256::from(555u64);
    let gas_price = U256::from(2u64);
    let malformed_input = SLASHING_COMMIT_DOUBLE_VOTING_PROOF_SELECTOR.to_vec();
    let malformed_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD6,
        sender: submitter,
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        nonce: 0,
        value: tx_value,
        gas_price,
        gas_limit: 100_000,
        data: malformed_input,
        rlp: vec![0xc1, 0xd6],
    });
    write_period_data(
        &storage,
        period,
        &pbft,
        std::slice::from_ref(&malformed_tx.rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        300_000.into(),
        0,
        vec![genesis_account(submitter, U256::from(1_000_000u64))],
        vec![genesis_validator(validator, U256::from(10_000u64))],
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
            magnolia_period: 1.into(),
            cacti_period: 1.into(),
            magnolia_jail_time: 2,
            cacti_jail_time: 2,
            ..Default::default()
        },
    )
    .unwrap()
    .with_correction_stage(stage);
    let tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &malformed_tx);
    let gas_cost = U256::from(tx_gas)
        .checked_mul(gas_price)
        .expect("gas usage should fit in balance domain");

    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft, vec![malformed_tx.clone()], vec![])
        .unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipt_fields(&receipts[0]), (0, tx_gas, tx_gas));
    assert_eq!(
        balance_of(&final_chain, submitter),
        U256::from(1_000_000u64).checked_sub(gas_cost).unwrap()
    );
    assert_eq!(
        balance_of(&final_chain, SLASHING_CONTRACT_ADDRESS),
        U256::zero()
    );
    assert!(
        final_chain
            .account(SLASHING_CONTRACT_ADDRESS)
            .unwrap()
            .is_none()
    );
    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    assert!(snapshot.slashing_double_voting_proofs.is_empty());
    assert!(snapshot.slashing_jail_blocks.is_empty());
    assert!(snapshot.slashing_jailed_validators.is_empty());
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(period.into(), validator)
            .unwrap(),
        10
    );
    assert_eq!(
        final_chain
            .dpos_eligible_total_vote_count(period.into())
            .unwrap(),
        10
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
