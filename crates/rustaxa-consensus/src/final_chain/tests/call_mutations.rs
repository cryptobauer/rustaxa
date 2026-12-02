use super::*;

#[test]
fn call_routes_all_dpos_mutation_selectors_through_transient_envelope() {
    let path = temp_db_path("call-routes-all-dpos-mutations");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x10; 20];
    let mut final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![genesis_validator(validator, U256::from(10_000u64))],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    final_chain.dpos_phalaenopsis_period = 0.into();
    let selectors_and_action_gas = [
        (
            DPOS_REGISTER_VALIDATOR_SELECTOR,
            DPOS_REGISTER_VALIDATOR_GAS,
        ),
        (DPOS_DELEGATE_SELECTOR, DPOS_DELEGATE_GAS),
        (DPOS_UNDELEGATE_SELECTOR, DPOS_UNDELEGATE_GAS),
        (DPOS_CONFIRM_UNDELEGATE_SELECTOR, DPOS_DEFAULT_METHOD_GAS),
        (DPOS_CANCEL_UNDELEGATE_SELECTOR, DPOS_UNDELEGATE_GAS),
        (DPOS_UNDELEGATE_V2_SELECTOR, DPOS_UNDELEGATE_GAS),
        (DPOS_CONFIRM_UNDELEGATE_V2_SELECTOR, DPOS_DEFAULT_METHOD_GAS),
        (DPOS_CANCEL_UNDELEGATE_V2_SELECTOR, DPOS_UNDELEGATE_GAS),
        (DPOS_REDELEGATE_SELECTOR, DPOS_REDELEGATE_GAS),
        (DPOS_CLAIM_REWARDS_SELECTOR, DPOS_CLAIM_REWARDS_GAS),
        (
            DPOS_CLAIM_COMMISSION_REWARDS_SELECTOR,
            DPOS_CLAIM_COMMISSION_REWARDS_GAS,
        ),
        (
            DPOS_SET_VALIDATOR_INFO_SELECTOR,
            DPOS_SET_VALIDATOR_INFO_GAS,
        ),
        (DPOS_SET_COMMISSION_SELECTOR, DPOS_SET_COMMISSION_GAS),
        (DPOS_CLAIM_ALL_REWARDS_SELECTOR, 0),
        (DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR, 0),
        (
            DPOS_PHALA_ESCROW_TRANSFER_SELECTOR,
            DPOS_PHALA_ESCROW_TRANSFER_GAS,
        ),
    ];
    let accounts_before = final_chain.account_snapshot_map_at_block(0.into()).unwrap();
    let dpos_before = final_chain
        .dpos_snapshot_at_finalized_block(0.into())
        .unwrap();

    for (selector, action_gas) in selectors_and_action_gas {
        let outcome = final_chain
            .call(dpos_call_request(0, selector.to_vec()))
            .unwrap();
        assert_eq!(
            outcome.gas_used.as_u64(),
            intrinsic_gas(&selector, false).unwrap() + action_gas,
            "selector 0x{} did not use the transient mutation envelope",
            selector_hex(selector)
        );
        assert!(outcome.consensus_err.is_empty());
        assert!(outcome.logs.is_empty());
        if !matches!(
            selector,
            DPOS_CLAIM_ALL_REWARDS_SELECTOR
                | DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR
                | DPOS_PHALA_ESCROW_TRANSFER_SELECTOR
        ) {
            assert!(
                !outcome.code_err.is_empty(),
                "malformed selector 0x{} must remain a code failure",
                selector_hex(selector)
            );
        }
    }

    final_chain.rewards_config.fix_claim_all_block_num = 0.into();
    let mut retired_batch_request =
        dpos_call_request(0, DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR.to_vec());
    retired_batch_request.value = U256::one().into();
    let retired_batch = final_chain.call(retired_batch_request).unwrap();
    assert_eq!(retired_batch.code_err, "no method with id: 0x09b72e00");
    assert_eq!(
        retired_batch.gas_used.as_u64(),
        intrinsic_gas(&DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR, false).unwrap()
    );

    final_chain.dpos_phalaenopsis_period = u64::MAX.into();
    let mut inactive_phala_request =
        dpos_call_request(0, DPOS_PHALA_ESCROW_TRANSFER_SELECTOR.to_vec());
    inactive_phala_request.value = U256::one().into();
    let inactive_phala = final_chain.call(inactive_phala_request).unwrap();
    assert_eq!(inactive_phala.code_err, "no method with id: 0x44df8e70");
    assert_eq!(
        inactive_phala.gas_used.as_u64(),
        intrinsic_gas(&DPOS_PHALA_ESCROW_TRANSFER_SELECTOR, false).unwrap()
    );

    assert_eq!(
        final_chain.account_snapshot_map_at_block(0.into()).unwrap(),
        accounts_before
    );
    assert_eq!(
        final_chain
            .dpos_snapshot_at_finalized_block(0.into())
            .unwrap(),
        dpos_before
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn dpos_mutation_call_enforces_atomic_historical_gas_and_value_envelope() {
    let path = temp_db_path("dpos-mutation-call-envelope");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x10; 20];
    let sender = [0x20; 20];
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![genesis_validator(validator, U256::from(10_000u64))],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    let input = delegate_input(validator);
    let intrinsic = intrinsic_gas(&input, false).unwrap();
    let required = intrinsic + DPOS_DELEGATE_GAS;
    let value = U256::from(1_000u64);
    let set_sender_balance = |balance: U256| {
        let mut snapshots = final_chain.account_snapshots.lock().unwrap();
        let snapshot = snapshots.get_mut(&0.into()).unwrap();
        let mut account = snapshot.get(&sender).cloned().unwrap_or_else(empty_account);
        account.balance.replace_after_mutation(balance);
        snapshot.insert(sender, account);
    };
    let request = |gas_limit: u64, request_value: U256| {
        let mut request = dpos_call_request(0, input.clone());
        request.sender = sender;
        request.value = request_value.into();
        request.gas_price = U256::one().into();
        request.gas_limit = gas_limit.into();
        request
    };

    set_sender_balance(U256::from(required - 1));
    let gas_short = final_chain.call(request(required, U256::zero())).unwrap();
    assert_eq!(
        gas_short.consensus_err,
        "insufficient balance to pay for gas"
    );
    assert_eq!(gas_short.gas_used.as_u64(), required - 1);

    set_sender_balance(U256::MAX);
    let mut overflowing_gas_cap = request(2, U256::zero());
    overflowing_gas_cap.gas_price = U256::MAX.into();
    let overflowing_gas_cap = final_chain.call(overflowing_gas_cap).unwrap();
    assert_eq!(
        overflowing_gas_cap.consensus_err,
        "insufficient balance to pay for gas"
    );
    assert_eq!(overflowing_gas_cap.gas_used.as_u64(), 1);

    set_sender_balance(U256::from(required) + value - U256::one());
    let value_short = final_chain.call(request(required, value)).unwrap();
    assert_eq!(
        value_short.consensus_err,
        "insufficient balance for transfer"
    );
    assert_eq!(value_short.gas_used.as_u64(), required);

    set_sender_balance(U256::from(intrinsic - 1));
    let intrinsic_precedes_value = final_chain
        .call(request(intrinsic - 1, U256::one()))
        .unwrap();
    assert_eq!(
        intrinsic_precedes_value.consensus_err,
        "intrinsic gas too low"
    );
    assert_eq!(intrinsic_precedes_value.gas_used.as_u64(), intrinsic - 1);

    set_sender_balance(U256::from(required) + value);
    let intrinsic_short = final_chain
        .call(request(intrinsic - 1, U256::zero()))
        .unwrap();
    assert_eq!(intrinsic_short.consensus_err, "intrinsic gas too low");
    assert_eq!(intrinsic_short.gas_used.as_u64(), intrinsic - 1);

    let action_short = final_chain
        .call(request(required - 1, U256::zero()))
        .unwrap();
    assert_eq!(action_short.code_err, "out of gas");
    assert_eq!(action_short.gas_used.as_u64(), intrinsic);

    let accounts_before = final_chain.account_snapshot_map_at_block(0.into()).unwrap();
    let dpos_before = final_chain
        .dpos_snapshot_at_finalized_block(0.into())
        .unwrap();
    let success = final_chain.call(request(required, value)).unwrap();
    assert_eq!(success.gas_used.as_u64(), required);
    assert!(success.code_err.is_empty());
    assert!(success.consensus_err.is_empty());
    assert_eq!(success.logs.len(), 1);
    assert_eq!(
        final_chain.account_snapshot_map_at_block(0.into()).unwrap(),
        accounts_before
    );
    assert_eq!(
        final_chain
            .dpos_snapshot_at_finalized_block(0.into())
            .unwrap(),
        dpos_before
    );

    {
        final_chain
            .account_snapshots
            .lock()
            .unwrap()
            .insert(1.into(), accounts_before.clone());
        let mut block_one_dpos = dpos_before.clone();
        block_one_dpos.total_stakes.remove(&validator);
        block_one_dpos.validator_metadata.remove(&validator);
        block_one_dpos.delegations.remove(&validator);
        final_chain
            .dpos_snapshots
            .lock()
            .unwrap()
            .insert(1.into(), block_one_dpos);
    }
    let mut historical = request(required, value);
    historical.block_number = 1.into();
    let historical = final_chain.call(historical).unwrap();
    assert_eq!(historical.code_err, "Validator does not exist");

    final_chain
        .account_snapshots
        .lock()
        .unwrap()
        .remove(&1.into());
    let mut missing_accounts = request(required, value);
    missing_accounts.block_number = 1.into();
    assert!(
        final_chain
            .call(missing_accounts)
            .unwrap_err()
            .to_string()
            .contains("account snapshot unavailable for block 1")
    );

    final_chain
        .account_snapshots
        .lock()
        .unwrap()
        .insert(1.into(), accounts_before);
    final_chain.dpos_snapshots.lock().unwrap().remove(&1.into());
    let mut missing_dpos = request(required, value);
    missing_dpos.block_number = 1.into();
    assert!(
        final_chain
            .call(missing_dpos)
            .unwrap_err()
            .to_string()
            .contains("DPoS snapshot for finalized block 1 is not implemented")
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn abi_word_helpers_truncate_high_bytes_like_legacy_go_abi() {
    let mut input = vec![0u8; 36];
    input[4] = 0x01;

    assert_eq!(
        decode_abi_word_as_u16(&input, 4, "setCommission commission").unwrap(),
        0
    );
    assert_eq!(
        decode_abi_u32_argument(&input, 4, "getValidators(uint32)").unwrap(),
        0
    );
    assert_eq!(
        decode_abi_word_as_u64(&input, 4, "confirmUndelegateV2 id").unwrap(),
        0
    );
    assert!(
        decode_abi_word_as_canonical_u32(&input, 4, "claimAllRewards(uint32) batch")
            .unwrap_err()
            .to_string()
            .contains("exceeds uint32 range")
    );
}
