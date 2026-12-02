use super::*;

#[test]
fn count_validation_rolls_back_on_overflow_without_mutating_state() {
    let mut graph = DposRewardGraph::new();
    graph.nodes.insert(
        NodeKey {
            validator: addr(30),
            block: 1,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(1_u8)),
            count: u32::MAX,
        },
    );

    assert!(matches!(
        graph.write_cursor(addr(30), addr(31), 1),
        Err(DposRewardGraphError::CountOverflow { .. })
    ));
    assert_eq!(
        graph
            .nodes
            .get(&NodeKey {
                validator: addr(30),
                block: 1
            })
            .unwrap()
            .count,
        u32::MAX
    );
    assert!(matches!(
        graph.read_cursor(&addr(30), &addr(31)),
        Err(DposRewardGraphError::MissingCursor { .. })
    ));
}

#[test]
fn decrement_count_removes_node_when_zero() {
    let mut graph = DposRewardGraph::new();
    graph.nodes.insert(
        NodeKey {
            validator: addr(40),
            block: 3,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(1_u8)),
            count: 0,
        },
    );

    graph.attach_validator_head(addr(40), 3).unwrap();
    assert!(graph.nodes.contains_key(&NodeKey {
        validator: addr(40),
        block: 3
    }));
    graph.detach_validator_head(&addr(40)).unwrap();
    assert!(!graph.nodes.contains_key(&NodeKey {
        validator: addr(40),
        block: 3
    }));
}

#[test]
fn loaded_node_restore_reproduces_repeated_full_redelegation_count() {
    let validator = addr(41);
    let delegator = addr(42);
    let key = NodeKey {
        validator,
        block: 7,
    };
    let mut graph = DposRewardGraph::new();
    graph
        .bootstrap_node(
            key,
            Node {
                reward_per_stake: DposRewardIndex::from(BigUint::from(99_u8)),
                count: 2,
            },
            true,
            &[delegator],
        )
        .unwrap();
    let loaded = graph.load_node(&key).unwrap();

    graph.delete_cursor(&validator, &delegator).unwrap();
    assert_eq!(graph.load_node(&key).unwrap().count, 1);
    graph.restore_loaded_node(key, loaded).unwrap();
    graph
        .write_or_create_cursor(validator, delegator, key.block)
        .unwrap();

    assert_eq!(graph.load_node(&key).unwrap().count, 3);
    assert_eq!(graph.read_cursor(&validator, &delegator).unwrap(), 7);
}

#[test]
fn undelegation_loaded_node_restore_preserves_count_one_and_current_head() {
    let validator = addr(43);
    let delegator = addr(44);
    for count in [1, 2] {
        let mut graph = DposRewardGraph::new();
        if count == 1 {
            graph
                .bootstrap_node(
                    NodeKey {
                        validator,
                        block: 0,
                    },
                    Node {
                        reward_per_stake: DposRewardIndex::zero(),
                        count: 1,
                    },
                    true,
                    &[],
                )
                .unwrap();
        }
        graph.next_block(1).unwrap();
        let key = NodeKey {
            validator,
            block: 1,
        };
        let loaded = Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(1_u8) << 300usize),
            count,
        };
        graph
            .bootstrap_node(key, loaded.clone(), count == 2, &[delegator])
            .unwrap();
        let head = graph.read_validator_head(&validator).unwrap();
        graph.delete_cursor(&validator, &delegator).unwrap();
        assert_eq!(
            graph.nodes.get(&key).map(|node| node.count),
            (count > 1).then_some(count - 1)
        );
        graph
            .restore_undelegation_node(key, delegator, loaded.clone())
            .unwrap();
        assert_eq!(graph.load_node(&key).unwrap(), loaded);
        assert_eq!(graph.read_validator_head(&validator).unwrap(), head);
        assert!(matches!(
            graph.read_cursor(&validator, &delegator),
            Err(DposRewardGraphError::MissingCursor { .. })
        ));
        let encoded = encode_dpos_reward_graph(&graph).unwrap();
        assert_eq!(decode_dpos_reward_graph(&encoded).unwrap(), graph);
    }
}

#[test]
fn undelegation_loaded_node_restore_rejects_changed_image_and_replay_atomically() {
    let validator = addr(48);
    let delegator = addr(49);
    let key = NodeKey {
        validator,
        block: 0,
    };
    let loaded = Node {
        reward_per_stake: DposRewardIndex::from(BigUint::from(99_u8)),
        count: 2,
    };
    let mut graph = DposRewardGraph::new();
    graph
        .bootstrap_node(key, loaded.clone(), true, &[delegator])
        .unwrap();
    let before = graph.clone();
    assert!(
        graph
            .restore_undelegation_node(key, delegator, loaded.clone())
            .is_err()
    );
    assert_eq!(graph, before);
    graph.delete_cursor(&validator, &delegator).unwrap();
    for invalid in [
        Node {
            count: 0,
            ..loaded.clone()
        },
        Node {
            count: 3,
            ..loaded.clone()
        },
        Node {
            reward_per_stake: DposRewardIndex::zero(),
            ..loaded.clone()
        },
    ] {
        let before = graph.clone();
        assert!(
            graph
                .restore_undelegation_node(key, delegator, invalid)
                .is_err()
        );
        assert_eq!(graph, before);
    }
    let before = graph.clone();
    assert!(
        graph
            .restore_undelegation_node(NodeKey { block: 1, ..key }, delegator, loaded.clone())
            .is_err()
    );
    assert_eq!(graph, before);
    graph
        .restore_undelegation_node(key, delegator, loaded.clone())
        .unwrap();
    let restored = graph.clone();
    assert!(
        graph
            .restore_undelegation_node(key, delegator, loaded)
            .is_err()
    );
    assert_eq!(graph, restored);
}

#[test]
fn repeated_same_block_claims_inflate_count() {
    let mut graph = DposRewardGraph::new();
    graph.nodes.insert(
        NodeKey {
            validator: addr(6),
            block: 4,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(2_u8)),
            count: 0,
        },
    );
    graph.attach_validator_head(addr(6), 4).unwrap();
    graph.write_cursor(addr(6), addr(2), 4).unwrap();
    graph.write_cursor(addr(6), addr(2), 4).unwrap();
    graph.write_cursor(addr(6), addr(2), 4).unwrap();
    assert_eq!(
        graph
            .nodes
            .get(&NodeKey {
                validator: addr(6),
                block: 4
            })
            .unwrap()
            .count,
        4
    );
}

#[test]
fn count_under_and_overflow() {
    let mut graph = DposRewardGraph::new();
    graph.nodes.insert(
        NodeKey {
            validator: addr(10),
            block: 1,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(1_u8)),
            count: u32::MAX,
        },
    );

    assert!(matches!(
        graph.write_cursor(addr(10), addr(2), 1),
        Err(DposRewardGraphError::CountOverflow { .. })
    ));

    graph
        .nodes
        .get_mut(&NodeKey {
            validator: addr(10),
            block: 1,
        })
        .unwrap()
        .count = 0;
    assert!(graph.write_cursor(addr(10), addr(2), 1).is_ok());
    assert!(matches!(
        graph.delete_cursor(&addr(10), &addr(3)),
        Err(DposRewardGraphError::MissingCursor { .. })
    ));
}

#[test]
fn repeated_same_block_claims_track_cursor_reuse_as_additive() {
    let mut graph = DposRewardGraph::new();
    graph.nodes.insert(
        NodeKey {
            validator: addr(11),
            block: 2,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(5_u8)),
            count: 0,
        },
    );
    graph.attach_validator_head(addr(11), 2).unwrap();
    graph.write_cursor(addr(11), addr(22), 2).unwrap();
    for _ in 0..4 {
        graph.write_cursor(addr(11), addr(22), 2).unwrap();
    }
    assert_eq!(
        graph
            .nodes
            .get(&NodeKey {
                validator: addr(11),
                block: 2
            })
            .unwrap()
            .count,
        6
    );

    graph.delete_cursor(&addr(11), &addr(22)).unwrap();
    assert_eq!(
        graph
            .nodes
            .get(&NodeKey {
                validator: addr(11),
                block: 2
            })
            .unwrap()
            .count,
        5
    );

    graph
        .write_cursor(addr(11), addr(22), 2)
        .unwrap_or_else(|_| panic!("recreate cursor"));
    assert_eq!(
        graph
            .nodes
            .get(&NodeKey {
                validator: addr(11),
                block: 2
            })
            .unwrap()
            .count,
        6
    );
}
