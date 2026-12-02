use super::*;

#[test]
fn delegation_pages_preserve_graph_rewards_order_wrapping_gas_and_corruption_rules() {
    let path = temp_db_path("delegation-page-graph-semantics");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let delegator = [0xa1; 20];
    let expected_order = (1u8..=21)
        .rev()
        .map(|index| [index; 20])
        .collect::<Vec<_>>();
    let validators = expected_order
        .iter()
        .map(|validator| {
            let mut genesis = genesis_validator(*validator, U256::from(10_000u64));
            genesis.delegations = vec![(delegator, u256_to_big_endian(U256::from(10_000u64)))];
            genesis
        })
        .collect::<Vec<_>>();
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        vec![genesis_account(delegator, U256::from(1_000_000u64))],
        validators,
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
            validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
            ..Default::default()
        },
        FinalChainRewardsConfig {
            cornus_period: 1.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let page_zero_input = get_delegations_input(delegator, 0);
    let page_zero = final_chain
        .call(dpos_call_request(0, page_zero_input.clone()))
        .unwrap();
    let (entries, is_end) = delegation_page_entries(&page_zero.code_retval);
    assert_eq!(page_zero.gas_used.as_u64(), 100_000);
    assert!(!is_end);
    assert_eq!(
        entries
            .iter()
            .map(|(validator, _, _)| *validator)
            .collect::<Vec<_>>(),
        expected_order[..20]
    );
    assert!(
        entries
            .iter()
            .all(|(_, stake, reward)| *stake == U256::from(10_000u64) && reward.is_zero())
    );

    let page_one = final_chain
        .call(dpos_call_request(0, get_delegations_input(delegator, 1)))
        .unwrap();
    assert_eq!(page_one.gas_used.as_u64(), 5_000);
    assert_eq!(
        delegation_page_entries(&page_one.code_retval),
        (
            vec![(expected_order[20], U256::from(10_000u64), U256::zero())],
            true
        )
    );
    let out_of_range = final_chain
        .call(dpos_call_request(0, get_delegations_input(delegator, 2)))
        .unwrap();
    assert_eq!(out_of_range.gas_used.as_u64(), 5_000);
    assert_eq!(
        delegation_page_entries(&out_of_range.code_retval),
        (vec![], true)
    );

    let high_batch = final_chain
        .call(dpos_call_request(
            0,
            get_delegations_input(delegator, 0x8000_0000),
        ))
        .unwrap();
    assert_eq!(high_batch.gas_used.as_u64(), 5_000);
    assert_eq!(high_batch.code_retval, page_zero.code_retval);

    let mut permissive = page_zero_input.clone();
    permissive[4] = 0xaa;
    permissive[36..64].fill(0xff);
    permissive[64..68].fill(0);
    permissive.extend_from_slice(&[0xbb, 0xcc]);
    assert_eq!(
        final_chain
            .call(dpos_call_request(0, permissive))
            .unwrap()
            .code_retval,
        page_zero.code_retval
    );
    let malformed = final_chain
        .call(dpos_call_request(0, DPOS_GET_DELEGATIONS_SELECTOR.to_vec()))
        .unwrap();
    assert_eq!(malformed.gas_used.as_u64(), 0);
    assert!(!malformed.code_err.is_empty());
    assert!(malformed.code_retval.is_empty());
    let mut pre_cornus_value = dpos_call_request(0, page_zero_input.clone());
    pre_cornus_value.value = U256::one().into();
    assert!(
        final_chain
            .call(pre_cornus_value)
            .unwrap()
            .code_err
            .is_empty()
    );
    let mut cornus_value = dpos_call_request(1, page_zero_input.clone());
    cornus_value.value = U256::one().into();
    let cornus_value = final_chain.call(cornus_value).unwrap();
    assert_eq!(cornus_value.gas_used.as_u64(), 0);
    assert_eq!(cornus_value.code_err, "DPoS method is not payable");

    let native_read_input = page_zero_input.clone();
    let native = final_chain
        .execute_native_transactions(
            1u64.into(),
            &[
                test_transaction(TestTransactionInput {
                    hash_byte: 0x8f,
                    sender: delegator,
                    receiver: Some(DPOS_CONTRACT_ADDRESS),
                    nonce: 0,
                    value: U256::zero(),
                    gas_price: U256::zero(),
                    gas_limit: 200_000,
                    data: undelegate_input(expected_order[0], U256::from(10_000u64)),
                    rlp: vec![0xc1, 0x8f],
                }),
                test_transaction(TestTransactionInput {
                    hash_byte: 0x90,
                    sender: delegator,
                    receiver: Some(DPOS_CONTRACT_ADDRESS),
                    nonce: 1,
                    value: U256::zero(),
                    gas_price: U256::zero(),
                    gas_limit: 200_000,
                    data: undelegate_input(expected_order[1], U256::from(10_000u64)),
                    rlp: vec![0xc1, 0x90],
                }),
                test_transaction(TestTransactionInput {
                    hash_byte: 0x91,
                    sender: delegator,
                    receiver: Some(DPOS_CONTRACT_ADDRESS),
                    nonce: 2,
                    value: U256::zero(),
                    gas_price: U256::zero(),
                    gas_limit: 200_000,
                    data: native_read_input.clone(),
                    rlp: vec![0xc1, 0x91],
                }),
            ],
        )
        .unwrap();
    assert_eq!(
        native
            .receipts
            .iter()
            .map(|receipt| receipt.status_code)
            .collect::<Vec<_>>(),
        vec![1, 1, 1]
    );
    assert_eq!(
        native.receipts[2].gas_used.as_u64(),
        intrinsic_gas(&native_read_input, false).unwrap() + 95_000
    );

    let first_validator = expected_order[0];
    let mut reward_snapshot = final_chain.dpos_snapshot(0.into()).unwrap();
    reward_snapshot
        .delegator_rewards
        .insert(first_validator, stored_amount(U256::from(100u64)));
    let reward_page = final_chain
        .encode_dpos_delegations_from_snapshot(&reward_snapshot, delegator, 0)
        .unwrap();
    assert_eq!(
        delegation_page_entries(&reward_page).0[0].2,
        U256::from(100u64)
    );

    let mut zero_stake = reward_snapshot.clone();
    zero_stake.reward_reference_graph.next_block(1).unwrap();
    zero_stake
        .reward_reference_graph
        .bootstrap_node(
            NodeKey {
                validator: first_validator,
                block: 1,
            },
            Node {
                reward_per_stake: DposRewardIndex::from(BigUint::from(300_u64)),
                count: 1,
            },
            true,
            &[],
        )
        .unwrap();
    zero_stake
        .total_stakes
        .insert(first_validator, stored_amount(U256::zero()));
    zero_stake.delegator_rewards.remove(&first_validator);
    let zero_page = final_chain
        .encode_dpos_delegations_from_snapshot(&zero_stake, delegator, 0)
        .unwrap();
    assert_eq!(delegation_page_entries(&zero_page).0[0].2, U256::zero());

    let mut duplicate = reward_snapshot.clone();
    duplicate
        .delegator_validators
        .get_mut(&delegator)
        .unwrap()
        .push(first_validator);
    assert!(
        final_chain
            .encode_dpos_delegations_from_snapshot(&duplicate, delegator, 0)
            .unwrap_err()
            .to_string()
            .contains("duplicate validator")
    );
    let mut missing_principal = reward_snapshot.clone();
    missing_principal
        .delegations
        .get_mut(&first_validator)
        .unwrap()
        .remove(&delegator);
    assert!(
        final_chain
            .encode_dpos_delegations_from_snapshot(&missing_principal, delegator, 0)
            .unwrap_err()
            .to_string()
            .contains("missing principal")
    );
    let mut missing_validator = reward_snapshot.clone();
    missing_validator.total_stakes.remove(&first_validator);
    assert!(
        final_chain
            .encode_dpos_delegations_from_snapshot(&missing_validator, delegator, 0)
            .unwrap_err()
            .to_string()
            .contains("missing validator row")
    );
    let mut missing_cursor = reward_snapshot.clone();
    missing_cursor
        .reward_reference_graph
        .delete_cursor(&first_validator, &delegator)
        .unwrap();
    assert!(
        final_chain
            .encode_dpos_delegations_from_snapshot(&missing_cursor, delegator, 0)
            .unwrap_err()
            .to_string()
            .contains("missing cursor")
    );
    let mut incomplete = reward_snapshot;
    incomplete.reward_reference_graph = DposRewardGraph::incomplete();
    for (page_delegator, batch) in [(delegator, 0), (delegator, 2), ([0xff; 20], 0)] {
        assert!(
            final_chain
                .encode_dpos_delegations_from_snapshot(&incomplete, page_delegator, batch)
                .unwrap_err()
                .to_string()
                .contains("graph history is incomplete")
        );
    }

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn genesis_dpos_principal_mismatch_is_rejected_before_header_publication() {
    let path = temp_db_path("genesis-principal-mismatch-no-publication");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let mut first = genesis_validator([0x31; 20], U256::from(12));
    first.delegations = vec![([0x41; 20], u256_to_big_endian(U256::from(5)))];
    let mut second = genesis_validator([0x32; 20], U256::from(8));
    second.delegations.clear();
    let result = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        vec![genesis_account(DPOS_CONTRACT_ADDRESS, U256::from(3))],
        vec![first, second],
        GenesisDposConfig {
            eligibility_balance_threshold: U256::one().into(),
            vote_eligibility_balance_step: U256::one().into(),
            validator_maximum_stake: U256::from(1_000).into(),
            ..Default::default()
        },
        FinalChainRewardsConfig::default(),
    );
    let error = match result {
        Ok(_) => panic!("inconsistent principal ledger accepted"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("FINAL_CHAIN_DPOS_PRINCIPAL_AGGREGATE_MISMATCH")
    );
    assert!(storage.final_chain().block_header_raw(0).unwrap().is_none());
    assert!(
        storage
            .final_chain()
            .dpos_snapshot_raw(0)
            .unwrap()
            .is_none()
    );
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}
