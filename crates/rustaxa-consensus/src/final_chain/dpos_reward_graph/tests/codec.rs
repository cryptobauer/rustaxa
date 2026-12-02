use super::*;

#[test]
fn deterministic_codec_roundtrip() {
    let mut graph = DposRewardGraph::new();
    graph.nodes.insert(
        NodeKey {
            validator: addr(1),
            block: 10,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(11_u64)),
            count: 3,
        },
    );
    graph.nodes.insert(
        NodeKey {
            validator: addr(2),
            block: 15,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(7_u64)),
            count: 2,
        },
    );
    graph.validator_heads.insert(addr(1), 10);
    graph.validator_heads.insert(addr(2), 15);
    graph.delegation_cursors.insert((addr(1), addr(3)), 10);
    graph.delegation_cursors.insert((addr(1), addr(4)), 10);
    graph.current_block = 123;

    let encoded = encode_dpos_reward_graph(&graph).unwrap();
    let decoded = decode_dpos_reward_graph(&encoded).unwrap();
    assert_eq!(graph, decoded);

    let encoded_again = encode_dpos_reward_graph(&decoded).unwrap();
    assert_eq!(encoded, encoded_again);
}

#[test]
fn rejects_legacy_schema_that_cannot_be_deterministically_repaired() {
    let mut stream = RlpStream::new_list(4);
    stream.append(&SCHEMA_VERSION);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    let legacy = stream.out().to_vec();
    assert!(decode_dpos_reward_graph(&legacy).is_err());
}

#[test]
fn rejects_malformed_noncanonical_and_duplicates_and_dangling() {
    let mut stream = RlpStream::new_list(7);
    let mut nodes = RlpStream::new_list(1);
    let mut bad_node = RlpStream::new_list(3);
    bad_node.append(&addr(1).to_vec());
    bad_node.append(&1_u64);
    bad_node.append(&Vec::<u8>::new());
    nodes.append_raw(&bad_node.out(), 1);
    stream.append(&0xff_u8);
    stream.append_raw(&nodes.out(), 1);
    let empty = RlpStream::new_list(0).out().to_vec();
    stream.append_raw(&empty, 1);
    stream.append_raw(&empty, 1);
    stream.append_raw(&empty, 1);
    stream.append(&false);
    stream.append(&0_u8);
    assert!(decode_dpos_reward_graph(&stream.out()).is_err());

    let mut duplicate = RlpStream::new_list(7);
    let mut nodes = RlpStream::new_list(2);
    let mut node = RlpStream::new_list(4);
    node.append(&addr(2).to_vec());
    node.append(&1_u64);
    node.append(&Vec::<u8>::new());
    node.append(&Vec::<u8>::new());
    let node = node.out().to_vec();
    nodes.append_raw(&node, 1);
    nodes.append_raw(&node, 1);
    duplicate.append(&SCHEMA_VERSION);
    duplicate.append_raw(&nodes.out(), 1);
    duplicate.append_raw(&empty, 1);
    duplicate.append_raw(&empty, 1);
    duplicate.append_raw(&empty, 1);
    duplicate.append(&true);
    duplicate.append(&0_u8);
    let duplicate_err = decode_dpos_reward_graph(&duplicate.out()).unwrap_err();
    assert!(
        matches!(duplicate_err, DposRewardGraphError::DuplicateNode { .. }),
        "{:?}",
        duplicate_err
    );

    let mut dangling = RlpStream::new_list(7);
    let nodes = RlpStream::new_list(0);
    let mut heads = RlpStream::new_list(1);
    let mut head = RlpStream::new_list(2);
    head.append(&addr(3).to_vec());
    head.append(&9_u64);
    heads.append_raw(&head.out(), 1);
    dangling.append(&SCHEMA_VERSION);
    dangling.append_raw(&nodes.out(), 1);
    dangling.append_raw(&heads.out(), 1);
    dangling.append_raw(&empty, 1);
    dangling.append_raw(&empty, 1);
    dangling.append(&true);
    dangling.append(&0_u8);
    assert!(matches!(
        decode_dpos_reward_graph(&dangling.out()).unwrap_err(),
        DposRewardGraphError::DanglingHead { .. }
    ));
}

#[test]
fn rejects_noncanonical_zero_encodings_and_schema_shape() {
    let mut stream = RlpStream::new_list(7);
    let mut nodes = RlpStream::new_list(1);
    let mut node = RlpStream::new_list(4);
    node.append(&addr(1).to_vec());
    node.append(&1_u64);
    node.append(&vec![0_u8]);
    node.append(&0_u8);
    nodes.append_raw(&node.out(), 1);
    stream.append(&SCHEMA_VERSION);
    stream.append_raw(&nodes.out(), 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.append(&false);
    stream.append(&0_u8);
    assert!(matches!(
        decode_dpos_reward_graph(&stream.out()).unwrap_err(),
        DposRewardGraphError::InvalidRlp(msg) if msg.contains("non-canonical")
    ));

    let mut trailing = encode_dpos_reward_graph(&DposRewardGraph::new()).unwrap();
    trailing.push(0x80);
    assert!(matches!(
        decode_dpos_reward_graph(&trailing),
        Err(DposRewardGraphError::InvalidRlp(_))
    ));

    let mut non_list = RlpStream::new_list(7);
    non_list.append(&SCHEMA_VERSION);
    non_list.append(&Vec::<u8>::new());
    non_list.append_raw(&[0xC0], 1);
    non_list.append_raw(&[0xC0], 1);
    non_list.append_raw(&[0xC0], 1);
    non_list.append(&false);
    non_list.append(&0_u8);
    assert!(matches!(
        decode_dpos_reward_graph(&non_list.out()),
        Err(DposRewardGraphError::InvalidRlp(msg)) if msg.contains("must be an RLP list")
    ));

    let mut unsorted = RlpStream::new_list(7);
    let mut nodes = RlpStream::new_list(2);
    for validator in [addr(2), addr(1)] {
        let mut node = RlpStream::new_list(4);
        node.append(&validator.to_vec());
        node.append(&1_u64);
        node.append(&Vec::<u8>::new());
        node.append(&1_u32);
        nodes.append_raw(&node.out(), 1);
    }
    unsorted.append(&SCHEMA_VERSION);
    unsorted.append_raw(&nodes.out(), 1);
    unsorted.append_raw(&[0xC0], 1);
    unsorted.append_raw(&[0xC0], 1);
    unsorted.append_raw(&[0xC0], 1);
    unsorted.append(&false);
    unsorted.append(&0_u8);
    assert!(matches!(
        decode_dpos_reward_graph(&unsorted.out()),
        Err(DposRewardGraphError::InvalidRlp(msg)) if msg.contains("strictly sorted")
    ));
}

#[test]
fn genesis_graph_encodes_and_decodes() {
    let graph = DposRewardGraph::new();
    let encoded = encode_dpos_reward_graph(&graph).unwrap();
    let decoded = decode_dpos_reward_graph(&encoded).unwrap();
    assert_eq!(decoded, graph);
    assert_eq!(decoded.current_block().unwrap(), 0);
}

#[test]
fn incomplete_history_is_codec_only_and_rejects_authority() {
    let graph = DposRewardGraph::incomplete();
    let decoded = decode_dpos_reward_graph(&encode_dpos_reward_graph(&graph).unwrap()).unwrap();
    assert!(!decoded.history_complete);

    let mut decoded = decoded;
    assert!(matches!(
        decoded.bootstrap_node(
            NodeKey {
                validator: addr(12),
                block: 2,
            },
            Node {
                reward_per_stake: DposRewardIndex::from(BigUint::from(3_u8)),
                count: 1,
            },
            true,
            &[],
        ),
        Err(DposRewardGraphError::GraphHistoryIncomplete)
    ));
    assert!(matches!(
        decoded.reward_per_stake(
            &DposRewardIndex::zero(),
            DposTokenAmount::zero(),
            DposTokenAmount::from(ethereum_types::U256::from(1_u8)),
            DposTokenAmount::from(ethereum_types::U256::from(1_u8)),
        ),
        Err(DposRewardGraphError::GraphHistoryIncomplete)
    ));
    assert!(matches!(
        decoded.reward_from_cursor(
            &DposRewardIndex::zero(),
            DposRewardIndex::from(BigUint::from(1_u8)),
            DposTokenAmount::from(ethereum_types::U256::from(1_u8)),
            DposTokenAmount::from(ethereum_types::U256::from(1_u8)),
        ),
        Err(DposRewardGraphError::GraphHistoryIncomplete)
    ));
    assert!(matches!(
        decoded.current_block(),
        Err(DposRewardGraphError::GraphHistoryIncomplete)
    ));
    assert!(matches!(
        decoded.is_stale_head(&addr(12)),
        Err(DposRewardGraphError::GraphHistoryIncomplete)
    ));
}

#[test]
fn explicit_count_and_current_block_roundtrip() {
    let mut graph = DposRewardGraph::new();
    graph.nodes.insert(
        NodeKey {
            validator: addr(13),
            block: 42,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(4_u8)),
            count: 7,
        },
    );
    graph.current_block = 9000;

    let encoded = encode_dpos_reward_graph(&graph).unwrap();
    let decoded = decode_dpos_reward_graph(&encoded).unwrap();
    assert_eq!(decoded.current_block().unwrap(), 9000);
    assert_eq!(
        decoded
            .nodes
            .get(&NodeKey {
                validator: addr(13),
                block: 42
            })
            .unwrap()
            .count,
        7
    );
}

#[test]
fn large_rps_storage_is_preserved() {
    let mut graph = DposRewardGraph::new();
    let huge: BigUint = (BigUint::from(1_u8) << 300) + BigUint::from(17_u8);
    graph.nodes.insert(
        NodeKey {
            validator: addr(1),
            block: 1,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(huge.clone()),
            count: 1,
        },
    );
    graph.attach_validator_head(addr(1), 1).unwrap();
    let encoded = encode_dpos_reward_graph(&graph).unwrap();
    let decoded = decode_dpos_reward_graph(&encoded).unwrap();
    assert_eq!(
        decoded
            .nodes
            .get(&NodeKey {
                validator: addr(1),
                block: 1
            })
            .unwrap()
            .reward_per_stake,
        huge
    );
}
