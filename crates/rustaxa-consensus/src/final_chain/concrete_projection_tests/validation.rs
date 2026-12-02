//! Checks transaction effects and the reward projection against native state.

use super::*;

#[test]
fn concrete_transaction_storage_rejects_untouched_row_drift() {
    let path = temp_db_path("untouched-storage-drift");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![],
        U256::one(),
        U256::one(),
        U256::one(),
    );
    let snapshot = final_chain
        .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
        .unwrap();
    let rows = vec![FinalChainConcreteStorageProjection {
        contract: DPOS_CONTRACT_ADDRESS,
        key: [0xa5; 32],
        value: vec![0x01],
    }];

    let error =
        validate_concrete_precompile_storage_transition(&snapshot, &snapshot, true, &rows, "TEST")
            .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("FINAL_CHAIN_CONCRETE_STORAGE_TOMBSTONE_MISMATCH")
    );
    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn concrete_native_account_effect_rejects_unverified_nonce_or_balance() {
    let address = [0x41; 20];
    let mut before = HashMap::from([(address, empty_account())]);
    before
        .get_mut(&address)
        .unwrap()
        .balance
        .replace_after_mutation(U256::from(100u64));
    let mut expected = before.clone();
    expected.get_mut(&address).unwrap().nonce = 1.into();
    expected
        .get_mut(&address)
        .unwrap()
        .balance
        .replace_after_mutation(U256::from(90u64));

    let missing = validate_concrete_native_account_effect(&before, &expected, &[]).unwrap_err();
    assert!(missing.to_string().contains("ACCOUNT_EFFECT_MISSING"));

    let mut account = RlpStream::new_list(5);
    account.append(&1u64);
    account.append(&U256::from(89u64));
    account.append_empty_data();
    account.append_empty_data();
    account.append(&0u64);
    let mismatch = validate_concrete_native_account_effect(
        &before,
        &expected,
        &[FinalChainConcreteAccountProjection {
            address,
            raw_account_rlp: account.out().to_vec(),
        }],
    )
    .unwrap_err();
    assert!(mismatch.to_string().contains("ACCOUNT_EFFECT_MISMATCH"));
}

#[test]
fn concrete_rewards_reject_minted_total_and_dpos_balance_mismatches() {
    let expected_reward = DposTokenAmount::from(U256::from(10u64));
    let reward_error = validate_concrete_total_reward(&[9], expected_reward).unwrap_err();
    assert!(
        reward_error
            .to_string()
            .contains("FINAL_CHAIN_CONCRETE_TOTAL_REWARD_MISMATCH")
    );

    let mut before = HashMap::from([(DPOS_CONTRACT_ADDRESS, empty_account())]);
    before
        .get_mut(&DPOS_CONTRACT_ADDRESS)
        .unwrap()
        .balance
        .replace_after_mutation(U256::from(100u64));
    let mut expected = before.clone();
    expected
        .get_mut(&DPOS_CONTRACT_ADDRESS)
        .unwrap()
        .balance
        .replace_after_mutation(U256::from(110u64));

    let mut wrong_account = RlpStream::new_list(5);
    wrong_account.append(&0u64);
    wrong_account.append(&U256::from(109u64));
    wrong_account.append_empty_data();
    wrong_account.append_empty_data();
    wrong_account.append(&0u64);
    let error = validate_concrete_native_account_effect(
        &before,
        &expected,
        &[FinalChainConcreteAccountProjection {
            address: DPOS_CONTRACT_ADDRESS,
            raw_account_rlp: wrong_account.out().to_vec(),
        }],
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("FINAL_CHAIN_CONCRETE_NATIVE_ACCOUNT_EFFECT_MISMATCH")
    );
}

#[test]
fn concrete_fee_rewards_skip_absent_delayed_eligibility_validator() {
    let path = temp_db_path("concrete-absent-validator-fee-reward");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let present = [0x42; 20];
    let absent = [0x43; 20];
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![genesis_validator(present, U256::from(10_000u64))],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    let snapshot = final_chain
        .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
        .unwrap();
    let mut rewards = BTreeMap::from([
        (present, DposTokenAmount::from(U256::from(3u64))),
        (absent, DposTokenAmount::from(U256::from(5u64))),
    ]);
    retain_existing_validator_fee_rewards(&mut rewards, &snapshot);
    assert_eq!(
        rewards,
        BTreeMap::from([(present, DposTokenAmount::from(U256::from(3u64)))])
    );
    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
