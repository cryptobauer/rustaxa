use super::*;

#[test]
fn redelegate_source_last_absent_predicate_excludes_other_shapes() {
    let case = oracle_case();
    let (chain, storage, path) = swap_append_chain();
    let (mut session, _, _, _) = setup(&chain, &case, 0);
    let original = session.dpos_state.clone();
    let caller = address(0xd1);
    let source = address(0x31);
    let dest = address(0x32);
    let retained = address(0x33);
    // Mutate every node/count/index/pool/mirror/head bound separately.
    for validator in [source, dest, retained] {
        for shape in 0..10 {
            session.dpos_state = original.clone();
            let state = &mut session.dpos_state;
            match shape {
                0 | 1 => {
                    let key = NodeKey {
                        validator,
                        block: 0,
                    };
                    let mut node = state.reward_reference_graph.load_node(&key).unwrap();
                    if shape == 0 {
                        node.count += 1;
                    } else {
                        node.reward_per_stake = DposRewardIndex::from(BigUint::from(1u8));
                    }
                    state
                        .reward_reference_graph
                        .restore_loaded_node(key, node)
                        .unwrap();
                }
                2 => {
                    let node = Node {
                        count: 1,
                        reward_per_stake: DposRewardIndex::zero(),
                    };
                    state
                        .reward_reference_graph
                        .bootstrap_node(
                            NodeKey {
                                validator,
                                block: 1,
                            },
                            node,
                            false,
                            &[],
                        )
                        .unwrap();
                }
                3 => {
                    state
                        .reward_reference_graph
                        .overwrite_validator_head_stale(validator, 0)
                        .unwrap();
                }
                4 => {
                    state
                        .delegation_reward_cursors
                        .entry(validator)
                        .or_default()
                        .insert(caller, vec![1].into());
                }
                5 => {
                    state
                        .validator_reward_per_stake
                        .insert(validator, vec![1].into());
                }
                6 => {
                    state.delegator_rewards.insert(
                        validator,
                        StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(1)),
                    );
                }
                7 => {
                    state.commission_rewards.insert(
                        validator,
                        StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(1)),
                    );
                }
                8 => {
                    state.redelegate_same_validator_corruption.insert(validator);
                }
                9 => {
                    if validator == dest {
                        state
                            .delegation_reward_cursors
                            .entry(dest)
                            .or_default()
                            .insert(caller, vec![].into());
                    } else {
                        state
                            .delegation_reward_cursors
                            .get_mut(&validator)
                            .unwrap()
                            .remove(&caller);
                    }
                }
                _ => unreachable!(),
            }
            assert!(
                !session
                    .bounded_source_last_absent(caller, source, dest, U256::from(1000))
                    .unwrap(),
                "validator={validator:?} shape={shape}"
            );
        }
    }
    for shape in 0..16 {
        session.dpos_state = original.clone();
        session.pending_period = 1.into();
        let state = &mut session.dpos_state;
        match shape {
            0 => {
                state
                    .delegator_validators
                    .insert(caller, vec![source, retained]);
            }
            1 => {
                state
                    .delegator_validators
                    .insert(caller, vec![retained, source, dest]);
            }
            2 => {
                state
                    .delegator_validators
                    .insert(caller, vec![source, source]);
            }
            3 => {
                state.delegator_validators.remove(&caller);
            }
            4 => {
                state
                    .delegations
                    .get_mut(&retained)
                    .unwrap()
                    .remove(&caller);
            }
            5 => {
                state.delegations.get_mut(&retained).unwrap().insert(
                    caller,
                    StoredDposTokenAmount::canonical_u256_after_mutation(U256::zero()),
                );
            }
            6 => {
                state.delegations.entry(dest).or_default().insert(
                    caller,
                    StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(1)),
                );
            }
            7 => {
                session.pending_period = 2.into();
            }
            8 => {
                state.delegation_ledger_history_complete = false;
            }
            9 => {
                state.redelegate_same_validator_history_complete = false;
            }
            10 => {
                state.reward_reference_graph = DposRewardGraph::incomplete();
            }
            11 => {
                state.total_stakes.insert(
                    source,
                    StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(1000)),
                );
            }
            12 => {
                state
                    .reward_reference_graph
                    .bootstrap_node(
                        NodeKey {
                            validator: source,
                            block: 2,
                        },
                        Node {
                            count: 1,
                            reward_per_stake: DposRewardIndex::zero(),
                        },
                        false,
                        &[],
                    )
                    .unwrap();
                state
                    .reward_reference_graph
                    .write_cursor(source, caller, 2)
                    .unwrap();
            }
            13 => {
                state
                    .reward_reference_graph
                    .write_cursor(dest, caller, 0)
                    .unwrap();
            }
            14 => {
                state
                    .reward_reference_graph
                    .bootstrap_node(
                        NodeKey {
                            validator: retained,
                            block: 2,
                        },
                        Node {
                            count: 1,
                            reward_per_stake: DposRewardIndex::zero(),
                        },
                        false,
                        &[],
                    )
                    .unwrap();
                state
                    .reward_reference_graph
                    .write_cursor(retained, caller, 2)
                    .unwrap();
            }
            15 => {
                state
                    .delegation_reward_cursors
                    .get_mut(&retained)
                    .unwrap()
                    .insert(caller, vec![1].into());
            }
            _ => unreachable!(),
        }
        let result = session.bounded_source_last_absent(caller, source, dest, U256::from(1000));
        if [8, 9, 10].contains(&shape) {
            assert!(result.is_err());
        } else if [12, 14].contains(&shape) {
            assert!(result.is_err() || !result.unwrap());
        } else {
            assert!(!result.unwrap(), "shape={shape}");
        }
    }
    session.dpos_state = original;
    session.pending_period = 1.into();
    for amount in [0, 999, 1001] {
        assert!(
            !session
                .bounded_source_last_absent(caller, source, dest, U256::from(amount))
                .unwrap()
        );
    }
    drop(session);
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}
