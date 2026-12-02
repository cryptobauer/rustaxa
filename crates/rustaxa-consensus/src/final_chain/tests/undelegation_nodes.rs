use super::*;

#[test]
fn v1_undelegation_helpers_preserve_zero_order_paging_and_mixed_counts() {
    let delegator = [0x41; 20];
    let query_snapshot = sample_dpos_snapshot_with_undelegations();
    let query_validator = [0x22; 20];
    let path = temp_db_path("v1-undelegation-magnolia-count-boundary");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        0.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            magnolia_period: 10.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let pre_magnolia = final_chain
        .encode_dpos_validator_basic_info_payload(&query_snapshot, query_validator, 9.into())
        .unwrap();
    let post_magnolia = final_chain
        .encode_dpos_validator_basic_info_payload(&query_snapshot, query_validator, 10.into())
        .unwrap();
    assert_eq!(u256_from_big_endian(&pre_magnolia[128..160]), U256::zero());
    assert_eq!(
        u256_from_big_endian(&post_magnolia[128..160]),
        U256::from(2u64)
    );

    let mut snapshot = query_snapshot;
    snapshot.undelegations.clear();
    snapshot.undelegations_v2.clear();

    for index in 1u8..=21 {
        create_undelegation(
            &mut snapshot,
            delegator,
            [index; 20],
            stored_amount(if index == 1 {
                U256::zero()
            } else {
                U256::from(index)
            }),
            u64::from(index),
        )
        .unwrap();
    }

    let ordered = dpos_undelegations_for_delegator(&snapshot, delegator);
    assert_eq!(ordered.len(), 21);
    assert_eq!(ordered[0].validator, [1; 20]);
    assert_eq!(ordered[0].amount.as_u256(), U256::zero());
    assert_eq!(ordered[20].validator, [21; 20]);
    assert_eq!(
        dpos_undelegations_storage_read_count(&snapshot, delegator, 0).unwrap(),
        20
    );
    assert_eq!(
        dpos_undelegations_storage_read_count(&snapshot, delegator, 1).unwrap(),
        1
    );
    assert_eq!(
        dpos_undelegations_storage_read_count(&snapshot, delegator, 2).unwrap(),
        1
    );

    snapshot.undelegations_v2.insert(
        delegator,
        vec![DposValidatorUndelegationsV2 {
            validator: [1; 20],
            entries: vec![DposUndelegationV2Entry {
                id: 1,
                amount: stored_amount(U256::from(7u64)),
                block: 30,
            }],
        }],
    );
    assert_eq!(
        dpos_undelegations_count_for_validator(&snapshot, [1; 20]),
        2
    );

    let removed = remove_undelegation(&mut snapshot, delegator, [1; 20]).unwrap();
    assert_eq!(removed.amount.as_u256(), U256::zero());
    assert_eq!(
        dpos_undelegations_for_delegator(&snapshot, delegator)[0].validator,
        [21; 20]
    );
    assert_eq!(
        dpos_undelegations_count_for_validator(&snapshot, [1; 20]),
        1
    );
    snapshot
        .total_stakes
        .insert([1; 20], stored_amount(U256::zero()));
    snapshot
        .commission_rewards
        .insert([1; 20], stored_amount(U256::zero()));
    snapshot.vote_counts.insert([1; 20], 0);
    assert!(snapshot.total_stakes.contains_key(&[1; 20]));

    assert!(remove_undelegation_v2(&mut snapshot, delegator, [1; 20], 1));
    assert_eq!(
        dpos_undelegations_count_for_validator(&snapshot, [1; 20]),
        0
    );
    snapshot
        .redelegate_same_validator_corruption
        .insert([1; 20]);
    let corrupt_before = snapshot.clone();
    assert!(
        remove_dpos_validator(&mut snapshot, [1; 20], false)
            .unwrap_err()
            .to_string()
            .contains("missing validator head")
    );
    assert_eq!(snapshot, corrupt_before);
    let graph_block = snapshot.reward_reference_graph.current_block().unwrap();
    snapshot
        .reward_reference_graph
        .bootstrap_node(
            NodeKey {
                validator: [1; 20],
                block: graph_block,
            },
            Node {
                reward_per_stake: DposRewardIndex::zero(),
                count: 1,
            },
            true,
            &[],
        )
        .unwrap();
    remove_dpos_validator(&mut snapshot, [1; 20], false).unwrap();
    assert!(!snapshot.total_stakes.contains_key(&[1; 20]));
    assert!(
        !snapshot
            .redelegate_same_validator_corruption
            .contains(&[1; 20])
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn undelegation_loaded_node_v1_v2_preserves_go_full_partial_and_terminal_branches() {
    let validator = [0x33; 20];
    for v2 in [false, true] {
        for case in ["retained", "terminal", "commission", "partial", "older"] {
            let boundary = if matches!(case, "terminal" | "commission") {
                1_000
            } else {
                0
            };
            let (chain, storage, path) = undelegation_loaded_node_chain(
                "undelegation-loaded-node-branches",
                boundary,
                false,
            );
            let committed = chain.dpos_snapshot(0.into()).unwrap();
            let mut snapshot = committed.clone();
            if case == "commission" {
                snapshot
                    .commission_rewards
                    .insert(validator, stored_amount(U256::one()));
            }
            let block = u64::from(case == "older");
            snapshot.reward_reference_graph.next_block(block).unwrap();
            let amount = if case == "partial" { 5_000 } else { 10_000 };
            let mut accounts = chain.current_account_snapshot().unwrap();
            let outcome = if v2 {
                chain.apply_dpos_undelegate_v2(
                    &mut snapshot,
                    &mut accounts,
                    validator,
                    validator,
                    u256_to_big_endian(U256::from(amount as u64)),
                    block.into(),
                )
            } else {
                chain.apply_dpos_undelegate(
                    &mut snapshot,
                    &mut accounts,
                    validator,
                    validator,
                    u256_to_big_endian(U256::from(amount as u64)),
                    block.into(),
                )
            }
            .unwrap();
            assert_eq!(outcome.status_code, 1, "{case}, v2={v2}");
            if case == "terminal" {
                assert!(!snapshot.total_stakes.contains_key(&validator));
                assert!(
                    snapshot
                        .reward_reference_graph
                        .load_node(&NodeKey { validator, block })
                        .is_err()
                );
            } else {
                let count = match case {
                    "partial" => 3,
                    "older" => 1,
                    _ => 2,
                };
                assert_eq!(
                    snapshot
                        .reward_reference_graph
                        .load_node(&NodeKey { validator, block })
                        .unwrap()
                        .count,
                    count,
                    "{case}, v2={v2}"
                );
                assert_eq!(
                    snapshot
                        .delegations
                        .get(&validator)
                        .and_then(|rows| rows.get(&validator))
                        .is_some(),
                    case == "partial"
                );
            }
            let encoded = encode_dpos_snapshot_rlp(&snapshot).unwrap();
            assert_eq!(decode_dpos_snapshot_rlp(&encoded).unwrap(), snapshot);
            assert_eq!(chain.dpos_snapshot(0.into()).unwrap(), committed);
            drop(chain);
            drop(storage);
            std::fs::remove_dir_all(path).unwrap();
        }
    }
}

#[test]
fn undelegation_loaded_node_consecutive_calls_preserve_state_and_failure_isolation() {
    let (chain, storage, path) =
        undelegation_loaded_node_chain("undelegation-loaded-node-repeat", 0, true);
    let validator = [0x33; 20];
    let committed = chain.dpos_snapshot(0.into()).unwrap();
    let mut snapshot = committed.clone();
    let mut accounts = chain.current_account_snapshot().unwrap();
    for delegator in [validator, [0x34; 20]] {
        let outcome = chain
            .apply_dpos_undelegate_v2(
                &mut snapshot,
                &mut accounts,
                delegator,
                validator,
                u256_to_big_endian(U256::from(5_000u64)),
                0.into(),
            )
            .unwrap();
        assert_eq!(outcome.status_code, 1);
        assert_eq!(
            snapshot
                .reward_reference_graph
                .load_node(&NodeKey {
                    validator,
                    block: 0
                })
                .unwrap()
                .count,
            3
        );
        let before = snapshot.clone();
        let accounts_before = accounts.clone();
        let repeated = chain
            .apply_dpos_undelegate_v2(
                &mut snapshot,
                &mut accounts,
                delegator,
                validator,
                u256_to_big_endian(U256::from(5_000u64)),
                0.into(),
            )
            .unwrap();
        assert_eq!(
            repeated.contract_error,
            Some(DposContractError::NonExistentDelegation)
        );
        assert_eq!(snapshot, before);
        assert_eq!(accounts, accounts_before);
    }
    assert_eq!(chain.dpos_snapshot(0.into()).unwrap(), committed);
    let encoded = encode_dpos_snapshot_rlp(&snapshot).unwrap();
    assert_eq!(decode_dpos_snapshot_rlp(&encoded).unwrap(), snapshot);
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn apply_dpos_undelegate_v2_premagnolia_terminal_removal_keeps_v2_queue_and_last_id_on_snapshot_roundtrip()
 {
    let path =
        temp_db_path("dpos-undelegate-v2-premagnolia-terminal-remove-undelegation-v2-restart");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x33; 20];
    let rewards_config = FinalChainRewardsConfig {
        magnolia_period: 1_000.into(),
        ..Default::default()
    };
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(validator, U256::from(1_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            validator,
            0,
            "validator",
            "endpoint",
        )],
        GenesisDposConfig::default(),
        rewards_config.clone(),
    )
    .unwrap();
    let mut snapshot = final_chain.dpos_snapshot(0.into()).unwrap();
    snapshot
        .commission_rewards
        .insert(validator, stored_amount(U256::zero()));
    let mut accounts = HashMap::new();
    accounts.insert(DPOS_CONTRACT_ADDRESS, empty_account());

    let outcome = final_chain
        .apply_dpos_undelegate_v2(
            &mut snapshot,
            &mut accounts,
            validator,
            validator,
            u256_to_big_endian(U256::from(10_000u64)),
            10.into(),
        )
        .unwrap();
    assert_eq!(outcome.status_code, 1);
    assert_eq!(outcome.code_retval, abi_word_from_u64(1).to_vec());
    assert!(!snapshot.total_stakes.contains_key(&validator));
    assert!(!snapshot.delegations.contains_key(&validator));
    assert!(!snapshot.delegator_validators.contains_key(&validator));
    assert_eq!(snapshot.undelegation_v2_last_ids.get(&validator), Some(&1));
    assert_eq!(
        u256_from_big_endian(
            snapshot
                .undelegations_v2
                .get(&validator)
                .expect("missing V2 undelegation queue")
                .iter()
                .find(|group| group.validator == validator)
                .expect("missing validator V2 queue group")
                .entries
                .iter()
                .find(|entry| entry.id == 1)
                .expect("missing V2 undelegation id")
                .amount
                .to_snapshot_bytes()
                .as_slice(),
        ),
        U256::from(10_000u64)
    );

    let mut snapshot =
        decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&snapshot).unwrap()).unwrap();
    assert!(!snapshot.total_stakes.contains_key(&validator));
    assert!(!snapshot.delegations.contains_key(&validator));
    assert_eq!(snapshot.undelegation_v2_last_ids.get(&validator), Some(&1));
    assert!(
        snapshot
            .undelegations_v2
            .get(&validator)
            .is_some_and(|delegations| delegations.iter().any(|group| {
                group.validator == validator
                    && group.entries.iter().any(|entry| {
                        entry.id == 1 && entry.amount.as_u256() == U256::from(10_000u64)
                    })
            }))
    );
    let next_id = create_undelegation_v2(
        &mut snapshot,
        validator,
        validator,
        stored_amount(U256::from(1u64)),
        20,
    )
    .unwrap();
    assert_eq!(next_id, 2);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
