use super::*;

#[test]
fn apply_slashing_double_voting_proof_uses_delayed_validator_membership() {
    let path = temp_db_path("slashing-proof-delayed-membership");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let signing_key = SigningKey::from_slice(&[0x72; 32]).unwrap();
    let validator_h160 = address_from_signing_key(&signing_key);
    let mut validator = [0u8; 20];
    validator.copy_from_slice(validator_h160.as_bytes());
    let dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: U256::one().into(),
        delegation_delay: 1,
        ..Default::default()
    };
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![],
        vec![genesis_validator(validator, U256::from(10_000u64))],
        dpos_config,
        FinalChainRewardsConfig {
            magnolia_period: 0.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let delayed_snapshot = final_chain.dpos_snapshot(0.into()).unwrap();
    let mut current_snapshot = delayed_snapshot.clone();
    current_snapshot.total_stakes.remove(&validator);
    let vote_a = signed_legacy_pbft_vote(
        &signing_key,
        H256::from_low_u64_be(201),
        &legacy_vrf_sortition_rlp(10, 2, 4, 0x66),
    );
    let vote_b = signed_legacy_pbft_vote(
        &signing_key,
        H256::from_low_u64_be(202),
        &legacy_vrf_sortition_rlp(10, 2, 4, 0x66),
    );
    let proof = verify_legacy_double_voting_proof_call_data(&commit_double_voting_proof_input(
        &vote_a, &vote_b,
    ))
    .unwrap();
    let proof_key = *proof.proof_key.as_fixed_bytes();

    let rejected = final_chain
        .apply_slashing_double_voting_proof(&mut current_snapshot, None, 2.into(), proof.clone())
        .unwrap();
    assert_eq!(rejected.status_code, 0);
    assert!(
        !current_snapshot
            .slashing_double_voting_proofs
            .contains(&proof_key)
    );

    let accepted = final_chain
        .apply_slashing_double_voting_proof(
            &mut current_snapshot,
            Some(&delayed_snapshot),
            2.into(),
            proof,
        )
        .unwrap();
    assert_eq!(accepted.status_code, 1);
    assert!(
        current_snapshot
            .slashing_double_voting_proofs
            .contains(&proof_key)
    );
    assert!(
        current_snapshot
            .slashing_jail_blocks
            .contains_key(&validator)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_does_not_charge_value_on_invalid_slashing_proof_and_preserves_state() {
    finalize_block_does_not_charge_value_on_invalid_slashing_proof_and_preserves_state_for_stage(
        rustaxa_types::evm_correction::CorrectionStage::Historical,
    );
}

#[test]
fn slashing_uses_magnolia_then_cacti_jail_rules_at_boundary() {
    let path = temp_db_path("slashing-cacti-boundary");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator_key = SigningKey::from_slice(&[0x61; 32]).unwrap();
    let validator_h160 = address_from_signing_key(&validator_key);
    let mut validator = [0u8; 20];
    validator.copy_from_slice(validator_h160.as_bytes());
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        300_000.into(),
        0,
        vec![],
        vec![genesis_validator(validator, U256::from(10_000u64))],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
            validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
            ..Default::default()
        },
        FinalChainRewardsConfig {
            magnolia_period: 1.into(),
            cacti_period: 3.into(),
            magnolia_jail_time: 7,
            cacti_jail_time: 11,
            ..Default::default()
        },
    )
    .unwrap();
    let vote_period = 1;
    let sortition = legacy_vrf_sortition_rlp(vote_period, 2, 4, 0x6a);
    let proof_before_cacti =
        verify_legacy_double_voting_proof_call_data(&commit_double_voting_proof_input(
            &signed_legacy_pbft_vote(&validator_key, H256::from_low_u64_be(200), &sortition),
            &signed_legacy_pbft_vote(&validator_key, H256::from_low_u64_be(201), &sortition),
        ))
        .unwrap();
    let mut snapshot = final_chain.dpos_snapshot(0.into()).unwrap();

    let before_cacti = final_chain
        .apply_slashing_double_voting_proof(&mut snapshot, None, 2.into(), proof_before_cacti)
        .unwrap();
    assert_eq!(before_cacti.status_code, 1);
    assert_eq!(snapshot.slashing_jail_blocks[&validator], 2 + 7);
    assert_eq!(
        final_chain.dpos_effective_vote_count(&snapshot, 2.into(), validator),
        10,
        "pre-Cacti jailing must not remove the validator's eligible votes"
    );

    let proof_at_cacti =
        verify_legacy_double_voting_proof_call_data(&commit_double_voting_proof_input(
            &signed_legacy_pbft_vote(&validator_key, H256::from_low_u64_be(202), &sortition),
            &signed_legacy_pbft_vote(&validator_key, H256::from_low_u64_be(203), &sortition),
        ))
        .unwrap();
    let at_cacti = final_chain
        .apply_slashing_double_voting_proof(&mut snapshot, None, 3.into(), proof_at_cacti)
        .unwrap();
    assert_eq!(at_cacti.status_code, 1);
    assert_eq!(snapshot.slashing_jail_blocks[&validator], 3 + 11);
    assert_eq!(
        final_chain.dpos_effective_vote_count(&snapshot, 3.into(), validator),
        0
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_underfunded_malformed_slashing_skips_decode_and_continues() {
    let path = temp_db_path("finalize-underfunded-malformed-slashing");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let malformed_sender = [0xAA; 20];
    let transfer_sender = [0xAB; 20];
    let receiver = [0xAC; 20];
    let signing_key = SigningKey::from_slice(&[0xAD; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 123);
    let malformed_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE6,
        sender: malformed_sender,
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::one(),
        gas_limit: 30_000,
        data: vec![0xde, 0xad],
        rlp: vec![0xc1, 0xe6],
    });
    let transfer_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE7,
        sender: transfer_sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::one(),
        gas_price: U256::one(),
        gas_limit: 30_000,
        data: vec![],
        rlp: vec![0xc1, 0xe7],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[malformed_tx.rlp.clone(), transfer_tx.rlp.clone()],
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![
            genesis_account(malformed_sender, U256::from(100u64)),
            genesis_account(transfer_sender, U256::from(100_000u64)),
        ],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            cornus_period: 1.into(),
            magnolia_period: 1.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![malformed_tx, transfer_tx], vec![])
        .unwrap();
    let transfer_gas = intrinsic_gas(&[], false).unwrap();
    assert_eq!(receipt_fields(&receipts[0]), (0, 100, 100));
    assert_eq!(
        receipt_fields(&receipts[1]),
        (1, transfer_gas, 100 + transfer_gas)
    );
    assert_eq!(
        final_chain
            .account(malformed_sender)
            .unwrap()
            .unwrap()
            .nonce,
        1
    );
    assert_eq!(balance_of(&final_chain, malformed_sender), U256::zero());
    assert_eq!(
        final_chain.account(transfer_sender).unwrap().unwrap().nonce,
        1
    );
    assert_eq!(
        balance_of(&final_chain, transfer_sender),
        U256::from(100_000u64) - U256::from(transfer_gas) - U256::one()
    );
    assert_eq!(balance_of(&final_chain, receiver), U256::one());

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
