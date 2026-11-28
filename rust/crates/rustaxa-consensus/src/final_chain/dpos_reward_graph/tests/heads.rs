use super::*;

#[test]
fn stale_head_and_rebind_contract_is_enforced() {
    let mut graph = DposRewardGraph::new();
    graph.nodes.insert(
        NodeKey {
            validator: addr(20),
            block: 1,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(1_u8)),
            count: 0,
        },
    );
    graph.nodes.insert(
        NodeKey {
            validator: addr(20),
            block: 2,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(7_u8)),
            // The buggy same-validator redelegation transcript already
            // counted both the delegation and logical validator refs.
            count: 2,
        },
    );
    graph.delegation_cursors.insert((addr(20), addr(21)), 2);
    graph.attach_validator_head(addr(20), 1).unwrap();
    graph.detach_validator_head(&addr(20)).unwrap();
    assert!(graph.is_stale_head(&addr(20)).unwrap());
    assert_eq!(graph.validator_heads.get(&addr(20)).copied(), Some(1));
    assert!(!graph.nodes.contains_key(&NodeKey {
        validator: addr(20),
        block: 1,
    }));
    let stale_roundtrip =
        decode_dpos_reward_graph(&encode_dpos_reward_graph(&graph).unwrap()).unwrap();
    assert_eq!(stale_roundtrip, graph);

    graph
        .rebind_stale_validator_head(addr(20), addr(21), 2)
        .unwrap();
    assert!(!graph.is_stale_head(&addr(20)).unwrap());
    assert_eq!(graph.validator_heads.get(&addr(20)).copied(), Some(2));
    assert_eq!(
        graph
            .nodes
            .get(&NodeKey {
                validator: addr(20),
                block: 2,
            })
            .unwrap()
            .count,
        2
    );

    let mut conflict = DposRewardGraph::new();
    conflict.nodes.insert(
        NodeKey {
            validator: addr(21),
            block: 2,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(1_u8)),
            count: 1,
        },
    );
    conflict.stale_validator_heads.insert(addr(21));
    conflict.validator_heads.insert(addr(21), 2);
    let encoded_conflict = encode_dpos_reward_graph(&conflict).unwrap();
    assert_eq!(
        decode_dpos_reward_graph(&encoded_conflict).unwrap(),
        conflict
    );
    assert!(matches!(
        conflict.rebind_stale_validator_head(addr(21), addr(22), 2),
        Err(DposRewardGraphError::StaleHeadConflict { .. })
    ));
    conflict.delegation_cursors.insert((addr(21), addr(22)), 2);
    assert!(matches!(
        conflict.rebind_stale_validator_head(addr(21), addr(22), 2),
        Err(DposRewardGraphError::MissingStaleHead { .. })
    ));
    assert!(conflict.validator_heads.remove(&addr(21)).is_some());
    assert!(matches!(
        encode_dpos_reward_graph(&conflict),
        Err(DposRewardGraphError::MissingStaleHead { .. })
    ));
    assert!(matches!(
        graph.rebind_stale_validator_head(addr(20), addr(21), 2),
        Err(DposRewardGraphError::MissingStaleHead { .. })
    ));
}

#[test]
fn bootstrap_live_head_keeps_stale_node_for_other_cursor() {
    let validator = addr(45);
    let owner = addr(46);
    let redelegator = addr(47);
    let mut graph = DposRewardGraph::new();
    graph
        .bootstrap_node(
            NodeKey {
                validator,
                block: 0,
            },
            Node {
                reward_per_stake: DposRewardIndex::from(BigUint::from(1_u8)),
                count: 3,
            },
            true,
            &[owner, redelegator],
        )
        .unwrap();
    graph
        .bootstrap_node(
            NodeKey {
                validator,
                block: 1,
            },
            Node {
                reward_per_stake: DposRewardIndex::from(BigUint::from(2_u8)),
                count: 2,
            },
            true,
            &[redelegator],
        )
        .unwrap();
    graph.stale_validator_heads.insert(validator);
    graph.validator_heads.insert(validator, 0);
    graph
        .nodes
        .get_mut(&NodeKey {
            validator,
            block: 0,
        })
        .unwrap()
        .count = 1;
    graph
        .nodes
        .get_mut(&NodeKey {
            validator,
            block: 1,
        })
        .unwrap()
        .count = 1;
    graph.delegation_cursors.insert((validator, owner), 0);
    graph.delegation_cursors.insert((validator, redelegator), 1);

    graph
        .bootstrap_node(
            NodeKey {
                validator,
                block: 2,
            },
            Node {
                reward_per_stake: DposRewardIndex::from(BigUint::from(3_u8)),
                count: 2,
            },
            true,
            &[redelegator],
        )
        .unwrap();

    assert!(graph.nodes.contains_key(&NodeKey {
        validator,
        block: 0
    }));
    assert_eq!(
        graph
            .nodes
            .get(&NodeKey {
                validator,
                block: 0,
            })
            .unwrap()
            .count,
        1
    );
    assert!(!graph.nodes.contains_key(&NodeKey {
        validator,
        block: 1,
    }));
    assert_eq!(
        graph
            .nodes
            .get(&NodeKey {
                validator,
                block: 2,
            })
            .unwrap()
            .count,
        2
    );
    assert_eq!(graph.read_cursor(&validator, &owner).unwrap(), 0);
    assert_eq!(graph.read_cursor(&validator, &redelegator).unwrap(), 2);
    assert_eq!(graph.read_validator_head(&validator).unwrap(), 2);
    assert!(!graph.is_stale_head(&validator).unwrap());
}

#[test]
fn normal_and_force_validator_deletion_preserve_distinct_legacy_results() {
    let normal_validator = addr(43);
    let force_validator = addr(44);
    let mut graph = DposRewardGraph::new();
    for validator in [normal_validator, force_validator] {
        graph
            .bootstrap_node(
                NodeKey {
                    validator,
                    block: 8,
                },
                Node {
                    reward_per_stake: DposRewardIndex::from(BigUint::from(1_u8)),
                    count: 2,
                },
                true,
                &[],
            )
            .unwrap();
    }

    graph.delete_validator_head(&normal_validator).unwrap();
    assert_eq!(
        graph
            .load_node(&NodeKey {
                validator: normal_validator,
                block: 8,
            })
            .unwrap()
            .count,
        1
    );
    graph.force_delete_validator_head(&force_validator).unwrap();
    assert!(matches!(
        graph.load_node(&NodeKey {
            validator: force_validator,
            block: 8,
        }),
        Err(DposRewardGraphError::MissingNode { .. })
    ));
}

#[test]
fn registration_reinitializes_same_block_orphan_but_rejects_live_references() {
    let validator = addr(45);
    let delegator = addr(46);
    let key = NodeKey {
        validator,
        block: 9,
    };
    let mut graph = DposRewardGraph::new();
    graph
        .bootstrap_node(
            key,
            Node {
                reward_per_stake: DposRewardIndex::from(BigUint::from(77_u8)),
                count: 2,
            },
            true,
            &[],
        )
        .unwrap();
    graph.delete_validator_head(&validator).unwrap();
    assert_eq!(graph.load_node(&key).unwrap().count, 1);

    graph
        .register_validator(
            key,
            Node {
                reward_per_stake: DposRewardIndex::from(BigUint::from(0_u8)),
                count: 2,
            },
            &[delegator],
        )
        .unwrap();
    assert_eq!(
        graph.load_node(&key).unwrap().reward_per_stake,
        DposRewardIndex::zero()
    );
    assert_eq!(graph.load_node(&key).unwrap().count, 2);
    assert_eq!(graph.read_validator_head(&validator).unwrap(), 9);
    assert_eq!(graph.read_cursor(&validator, &delegator).unwrap(), 9);

    let before = graph.clone();
    assert!(matches!(
        graph.register_validator(
            key,
            Node {
                reward_per_stake: DposRewardIndex::from(BigUint::from(1_u8)),
                count: 1
            },
            &[]
        ),
        Err(DposRewardGraphError::DuplicateHead { .. })
    ));
    assert_eq!(graph, before);
}

#[test]
fn public_bootstrap_inserts_node_and_references_atomically() {
    let mut graph = DposRewardGraph::new();
    let key = NodeKey {
        validator: addr(40),
        block: 7,
    };
    graph
        .bootstrap_node(
            key,
            Node {
                reward_per_stake: DposRewardIndex::from(BigUint::from(9_u8)),
                count: 4,
            },
            true,
            &[addr(41), addr(42)],
        )
        .unwrap();
    assert_eq!(graph.validator_heads.get(&addr(40)), Some(&7));
    assert_eq!(graph.read_validator_head(&addr(40)).unwrap(), 7);
    assert_eq!(
        graph.delegation_cursors.get(&(addr(40), addr(41))),
        Some(&7)
    );
    assert_eq!(graph.nodes.get(&key).unwrap().count, 4);

    let next_key = NodeKey {
        validator: addr(40),
        block: 8,
    };
    graph
        .bootstrap_node(
            next_key,
            Node {
                reward_per_stake: DposRewardIndex::from(BigUint::from(10_u8)),
                count: 2,
            },
            true,
            &[addr(41)],
        )
        .unwrap();
    assert_eq!(graph.read_validator_head(&addr(40)).unwrap(), 8);
    assert_eq!(graph.read_cursor(&addr(40), &addr(41)).unwrap(), 8);
    assert_eq!(graph.read_cursor(&addr(40), &addr(42)).unwrap(), 7);
    assert_eq!(graph.nodes.get(&key).unwrap().count, 2);
    assert_eq!(graph.nodes.get(&next_key).unwrap().count, 2);

    let before = graph.clone();
    assert!(matches!(
        graph.bootstrap_node(
            key,
            Node {
                reward_per_stake: DposRewardIndex::from(BigUint::from(10_u8)),
                count: 1,
            },
            false,
            &[],
        ),
        Err(DposRewardGraphError::DuplicateNode { .. })
    ));
    assert_eq!(graph, before);
    assert!(matches!(
        graph.read_validator_head(&addr(99)),
        Err(DposRewardGraphError::MissingHead { .. })
    ));
}

#[test]
fn attach_detach_delete_paths() {
    let mut graph = DposRewardGraph::new();
    graph.nodes.insert(
        NodeKey {
            validator: addr(9),
            block: 2,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(1_u8)),
            count: 0,
        },
    );
    graph.attach_validator_head(addr(9), 2).unwrap();
    graph.write_cursor(addr(9), addr(1), 2).unwrap();
    assert_eq!(graph.read_cursor(&addr(9), &addr(1)).unwrap(), 2);
    assert_eq!(
        graph
            .nodes
            .get(&NodeKey {
                validator: addr(9),
                block: 2
            })
            .unwrap()
            .count,
        2
    );

    graph.delete_cursor(&addr(9), &addr(1)).unwrap();
    assert_eq!(
        graph
            .nodes
            .get(&NodeKey {
                validator: addr(9),
                block: 2
            })
            .unwrap()
            .count,
        1
    );

    graph.detach_validator_head(&addr(9)).unwrap();
    assert!(graph.is_stale_head(&addr(9)).unwrap());
    assert_eq!(graph.validator_heads.get(&addr(9)).copied(), Some(2));
}
