use super::*;

#[test]
fn redelegate_both_current_four_exact_predicate_excludes_other_authority() {
    let case = oracle_case();
    let (mut chain, storage, path) = swap_append_chain();
    let (session, _, _) = setup(&chain, &case, 3, true);
    let original = session.dpos_state.clone();
    drop(session);
    let source = address(0x31);
    let dest = address(0x32);
    let caller = address(0xaa);
    let owner = address(0xa1);
    for shape in 0..42 {
        let mut state = original.clone();
        let mut block = 1.into();
        let change_node = |state: &mut DposSnapshot, validator, count, index| {
            let key = NodeKey {
                validator,
                block: 1,
            };
            let mut node = state.reward_reference_graph.load_node(&key).unwrap();
            node.count = count;
            node.reward_per_stake = if index {
                BigUint::from(1u8).into()
            } else {
                DposRewardIndex::zero()
            };
            state
                .reward_reference_graph
                .restore_loaded_node(key, node)
                .unwrap();
        };
        match shape {
            0 => change_node(&mut state, source, 5, false),
            1 => change_node(&mut state, dest, 5, false),
            2 => {
                state
                    .reward_reference_graph
                    .delete_cursor(&dest, &owner)
                    .unwrap();
                change_node(&mut state, dest, 3, false);
            }
            3 => {
                state
                    .reward_reference_graph
                    .bootstrap_node(
                        NodeKey {
                            validator: source,
                            block: 0,
                        },
                        Node {
                            count: 1,
                            reward_per_stake: DposRewardIndex::zero(),
                        },
                        false,
                        &[owner],
                    )
                    .unwrap();
                change_node(&mut state, source, 4, false);
            }
            4 => {
                state
                    .reward_reference_graph
                    .delete_cursor(&source, &owner)
                    .unwrap();
                change_node(&mut state, source, 4, false);
            }
            5 => state.validator_metadata.get_mut(&dest).unwrap().owner = address(0x99),
            6 => state.validator_metadata.get_mut(&source).unwrap().owner = caller,
            7 => {
                state.delegations.get_mut(&source).unwrap().insert(
                    address(0x99),
                    StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(1)),
                );
            }
            8 => {
                state.total_stakes.insert(
                    address(0x33),
                    StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(1)),
                );
            }
            9 => {
                state
                    .delegator_validators
                    .insert(caller, vec![dest, source]);
            }
            10 => {
                state.delegator_validators.insert(owner, vec![dest, source]);
            }
            11 => {
                state
                    .delegator_validators
                    .insert(owner, vec![source, dest, address(0x33)]);
            }
            12 => {
                state
                    .delegation_reward_cursors
                    .get_mut(&source)
                    .unwrap()
                    .remove(&owner);
            }
            13 => {
                state
                    .delegation_reward_cursors
                    .get_mut(&dest)
                    .unwrap()
                    .remove(&caller);
            }
            14 => {
                state
                    .delegation_reward_cursors
                    .get_mut(&source)
                    .unwrap()
                    .insert(owner, vec![1].into());
            }
            15 => {
                state
                    .delegation_reward_cursors
                    .get_mut(&dest)
                    .unwrap()
                    .insert(caller, vec![1].into());
            }
            16 => {
                state
                    .validator_reward_per_stake
                    .insert(source, vec![1].into());
            }
            17 => {
                state.validator_reward_per_stake.remove(&dest);
            }
            18 => change_node(&mut state, source, 4, true),
            19 => change_node(&mut state, dest, 4, true),
            20 => {
                state.delegator_rewards.insert(
                    source,
                    StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(1)),
                );
            }
            21 => {
                state.commission_rewards.insert(
                    dest,
                    StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(1)),
                );
            }
            22 => {
                state
                    .reward_reference_graph
                    .overwrite_validator_head_stale(source, 1)
                    .unwrap();
            }
            23 => {
                state
                    .reward_reference_graph
                    .overwrite_validator_head_stale(dest, 1)
                    .unwrap();
            }
            24 => block = 2.into(),
            25 => state.delegation_ledger_history_complete = false,
            26 => state.redelegate_same_validator_history_complete = false,
            27 => state.reward_reference_graph = DposRewardGraph::incomplete(),
            28 => {
                state.total_stakes.insert(
                    source,
                    StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(1601)),
                );
            }
            29 => {
                state.redelegate_same_validator_corruption.insert(source);
            }
            30 => {
                state
                    .redelegate_same_validator_corruption
                    .insert(address(0x99));
            }
            31 => {
                state
                    .delegation_reward_cursors
                    .get_mut(&source)
                    .unwrap()
                    .insert(address(0x99), vec![].into());
            }
            32 => {
                state.validator_metadata.remove(&source);
            }
            33 => {
                state.vrf_keys.remove(&dest);
            }
            34 => {
                state
                    .reward_reference_graph
                    .bootstrap_node(
                        NodeKey {
                            validator: dest,
                            block: 0,
                        },
                        Node {
                            count: 1,
                            reward_per_stake: DposRewardIndex::zero(),
                        },
                        false,
                        &[],
                    )
                    .unwrap();
            }
            35 => {
                for account in [caller, owner] {
                    state
                        .reward_reference_graph
                        .delete_cursor(&source, &account)
                        .unwrap();
                }
                state
                    .reward_reference_graph
                    .delete_validator_head(&source)
                    .unwrap();
            }
            36 => state.validator_order.reverse(),
            37 => {
                state.delegator_validators.insert(address(0x99), vec![]);
            }
            38 => {
                state
                    .delegation_reward_cursors
                    .insert(address(0x33), Default::default());
            }
            39 => {
                state.commission_rewards.insert(
                    address(0x33),
                    StoredDposTokenAmount::canonical_u256_after_mutation(U256::zero()),
                );
            }
            40 | 41 => {
                // Independently valid unequal3/4 and4/3 graphs, with the same
                // heads/cursors. Do not use restore_loaded_node to lower count.
                let mut graph = DposRewardGraph::new();
                graph.next_block(1).unwrap();
                for validator in [source, dest] {
                    let lowered =
                        (shape == 40 && validator == source) || (shape == 41 && validator == dest);
                    graph
                        .bootstrap_node(
                            NodeKey {
                                validator,
                                block: 1,
                            },
                            Node {
                                count: if lowered { 3 } else { 4 },
                                reward_per_stake: DposRewardIndex::zero(),
                            },
                            true,
                            &[caller, owner],
                        )
                        .unwrap();
                }
                state.reward_reference_graph = graph;
            }
            _ => unreachable!(),
        }
        let result = chain.bounded_both_current_four_loaded_source_node(
            &state,
            caller,
            source,
            dest,
            U256::from(700),
            block,
        );
        if [4, 25, 26, 27, 28].contains(&shape) {
            assert!(result.is_err(), "shape{shape}");
        } else {
            assert!(result.unwrap().is_none(), "shape{shape}");
        }
    }
    let mut zero = original.clone();
    zero.delegator_rewards.insert(
        source,
        StoredDposTokenAmount::canonical_u256_after_mutation(U256::zero()),
    );
    zero.commission_rewards.insert(
        dest,
        StoredDposTokenAmount::canonical_u256_after_mutation(U256::zero()),
    );
    assert!(
        chain
            .bounded_both_current_four_loaded_source_node(
                &zero,
                caller,
                source,
                dest,
                U256::from(700),
                1.into()
            )
            .unwrap()
            .is_some()
    );
    let saved = chain.rewards_config.clone();
    let ficus = chain.ficus_activation_period;
    for fork in 0..4 {
        chain.rewards_config = saved.clone();
        chain.ficus_activation_period = ficus;
        match fork {
            0 => chain.rewards_config.fix_redelegate_block_num = 1.into(),
            1 => chain.rewards_config.magnolia_period = FinalChainBlockNumber::MAX,
            2 => chain.ficus_activation_period = FinalChainBlockNumber::MAX,
            3 => chain.rewards_config.aspen_part_two_period = 0.into(),
            _ => unreachable!(),
        }
        assert!(
            chain
                .bounded_both_current_four_loaded_source_node(
                    &original,
                    caller,
                    source,
                    dest,
                    U256::from(700),
                    1.into()
                )
                .unwrap()
                .is_none()
        );
    }
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}
