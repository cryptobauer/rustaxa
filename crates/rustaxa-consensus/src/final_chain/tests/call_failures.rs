use super::*;

/// The independent envelope must fail the exact accepted B-1 selector-only
/// action, while retaining the normal admission and transaction settlement.
#[test]
fn legacy_selector_only_envelope_failure_preserves_settlement_and_scope() {
    let path = temp_db_path("legacy-selector-only-envelope");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let sender = [0xc7; 20];
    let mut chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            magnolia_period: 0.into(),
            fix_claim_all_block_num: 2.into(),
            cornus_period: FinalChainBlockNumber::MAX,
            aspen_part_one_period: FinalChainBlockNumber::MAX,
            rewards_distribution_frequency: vec![(0.into(), 1)],
            ..Default::default()
        },
    )
    .unwrap();
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xc7,
        sender,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::one(),
        gas_limit: 100_000,
        data: DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR.to_vec(),
        rlp: vec![0xc1, 0xc7],
    });
    let mut snapshot = chain.dpos_snapshot_at_finalized_block(0.into()).unwrap();
    chain
        .advance_reward_reference_graph_block(&mut snapshot, 1.into())
        .unwrap();
    let accounts = chain.current_account_snapshot().unwrap();
    let run = |chain: &FinalChain, period: u64, tx: &FinalizationTransaction| {
        chain
            .execute_native_transactions_from_state(
                period.into(),
                std::slice::from_ref(tx),
                accounts.clone(),
                snapshot.clone(),
                false,
            )
            .unwrap()
    };
    let failure = chain
        .bounded_legacy_claim_all_unpack_failure(1.into(), &transaction)
        .unwrap();
    assert_eq!(failure, DposApplyOutcome::contract_failure());
    assert!(failure.code_retval.is_empty() && failure.logs.is_empty());
    assert_eq!(
        dpos_mutation_action_gas(
            DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR,
            1.into(),
            2.into(),
            FinalChainBlockNumber::MAX
        ),
        None
    );
    let execution = run(&chain, 1, &transaction);
    assert_eq!(intrinsic_gas(&transaction.data, false).unwrap(), 21_208);
    assert_eq!(execution.receipts.len(), 1);
    let receipt = &execution.receipts[0];
    assert_eq!(receipt.status_code, 0);
    assert_eq!(receipt.gas_used.as_u64(), 21_208);
    assert_eq!(receipt.cumulative_gas_used.as_u64(), 21_208);
    assert!(receipt.logs.is_empty() && receipt.new_contract_address.is_none());
    assert_eq!(execution.dpos_snapshot, snapshot);
    let mut expected_accounts = accounts.clone();
    let account = expected_accounts.get_mut(&sender).unwrap();
    account.nonce = FinalChainNonce::from_u64(1);
    account
        .balance
        .replace_after_mutation(U256::from(1_000_000u64 - 21_208));
    assert_eq!(execution.accounts, expected_accounts);
    assert_eq!(execution.transaction_fees.len(), 1);
    assert_eq!(execution.transaction_fees[0].0, transaction.hash);
    assert_eq!(
        execution.transaction_fees[0].1.as_u256(),
        U256::from(21_208u64)
    );

    // Admission precedes unpack: a sub-intrinsic cap consumes only that cap
    // and does not advance the pre-Cornus sender nonce.
    let mut underfunded = transaction.clone();
    underfunded.gas_limit = 1.into();
    let underfunded_result = run(&chain, 1, &underfunded);
    assert_eq!(underfunded_result.receipts[0].status_code, 0);
    assert_eq!(underfunded_result.receipts[0].gas_used.as_u64(), 1);
    assert_eq!(
        underfunded_result.accounts[&sender].nonce,
        FinalChainNonce::zero()
    );
    assert_eq!(
        *underfunded_result.accounts[&sender].balance.as_u256(),
        U256::from(999_999u64)
    );
    assert_eq!(underfunded_result.dpos_snapshot, snapshot);

    // Neighboring lengths and value retain the prior malformed fallback.
    let mut longer = transaction.clone();
    longer.data.push(0);
    assert!(
        chain
            .bounded_legacy_claim_all_unpack_failure(1.into(), &longer)
            .is_none()
    );
    assert_eq!(run(&chain, 1, &longer).receipts[0].status_code, 1);
    let mut nonzero = transaction.clone();
    nonzero.value = U256::one().into();
    assert!(
        chain
            .bounded_legacy_claim_all_unpack_failure(1.into(), &nonzero)
            .is_none()
    );
    assert_eq!(run(&chain, 1, &nonzero).receipts[0].status_code, 1);
    let mut valid_batch = transaction.clone();
    valid_batch.data = claim_all_rewards_batch_input(1);
    assert!(
        chain
            .bounded_legacy_claim_all_unpack_failure(1.into(), &valid_batch)
            .is_none()
    );
    assert_eq!(run(&chain, 1, &valid_batch).receipts[0].status_code, 1);
    let mut noarg = transaction.clone();
    noarg.data = claim_all_rewards_input();
    assert!(
        chain
            .bounded_legacy_claim_all_unpack_failure(1.into(), &noarg)
            .is_none()
    );
    // This checks the prior pure-envelope path only, not the open Go noarg family.
    assert_eq!(run(&chain, 1, &noarg).receipts[0].status_code, 1);
    let mut high_word = valid_batch.clone();
    high_word.data[4] = 1;
    assert!(
        chain
            .bounded_legacy_claim_all_unpack_failure(1.into(), &high_word)
            .is_none()
    );
    assert!(
        chain
            .bounded_legacy_claim_all_unpack_failure(0.into(), &transaction)
            .is_none()
    );
    assert!(
        chain
            .bounded_legacy_claim_all_unpack_failure(2.into(), &transaction)
            .is_none()
    );
    assert_eq!(run(&chain, 0, &transaction).receipts[0].status_code, 1);
    assert_eq!(run(&chain, 2, &transaction).receipts[0].status_code, 0);
    assert!(
        chain
            .bounded_legacy_claim_all_unpack_failure(3.into(), &transaction)
            .is_none()
    );
    assert_eq!(run(&chain, 3, &transaction).receipts[0].status_code, 0);
    chain.rewards_config.magnolia_period = 2.into();
    assert!(
        chain
            .bounded_legacy_claim_all_unpack_failure(1.into(), &transaction)
            .is_none()
    );
    assert_eq!(run(&chain, 1, &transaction).receipts[0].status_code, 1);
    chain.rewards_config.magnolia_period = 0.into();
    chain.dpos_cornus_period = 1.into();
    assert!(
        chain
            .bounded_legacy_claim_all_unpack_failure(1.into(), &transaction)
            .is_none()
    );
    assert_eq!(run(&chain, 1, &transaction).receipts[0].status_code, 1);
    drop(chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
