use super::*;

fn addr(byte: u8) -> [u8; 20] {
    [byte; 20]
}

#[test]
fn next_block_checkpoint_advances_without_recompute() {
    let mut graph = DposRewardGraph::new();
    graph.nodes.insert(
        NodeKey {
            validator: addr(8),
            block: 5,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(1_u8)),
            count: 1,
        },
    );
    graph.nodes.insert(
        NodeKey {
            validator: addr(8),
            block: 6,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(1_u8)),
            // Positive orphan counts are consensus-visible and must not be
            // recomputed merely because no live reference points here.
            count: 1,
        },
    );
    graph.write_cursor(addr(8), addr(1), 5).unwrap();
    graph.next_block(10).unwrap();
    assert_eq!(
        graph
            .nodes
            .get(&NodeKey {
                validator: addr(8),
                block: 5
            })
            .unwrap()
            .count,
        2
    );
    assert_eq!(graph.current_block().unwrap(), 10);
    assert!(matches!(
        graph.next_block(9).unwrap_err(),
        DposRewardGraphError::CheckpointRegression { .. }
    ));
}

#[test]
fn exact_floor_math_for_reward_steps() {
    let head_rps = BigUint::from(10_u8);
    let pool = BigUint::from(7_u8);
    let max_stake = BigUint::from(3_u8);
    let total_stake = BigUint::from(2_u8);
    let current = reward_per_stake(&head_rps, pool, max_stake, total_stake).unwrap();
    assert_eq!(current, BigUint::from(20_u8));

    let reward = reward_from_cursor_principal(
        &current,
        &BigUint::from(8_u8),
        BigUint::from(100_u8),
        BigUint::from(7_u8),
    )
    .unwrap();
    assert_eq!(reward, BigUint::from(171_u8));
}

#[test]
fn reward_index_keeps_arbitrary_width_and_legacy_floor_order() {
    let head = DposRewardIndex::from(BigUint::from(1_u8) << 300);
    let current = head
        .advance(
            BigUint::from(7_u8),
            BigUint::from(3_u8),
            BigUint::from(2_u8),
        )
        .unwrap();
    assert_eq!(current, (BigUint::from(1_u8) << 300) + BigUint::from(10_u8));
    assert_eq!(
        current
            .reward_since(&head, BigUint::from(100_u8), BigUint::from(7_u8))
            .unwrap(),
        BigUint::from(142_u8)
    );
}

#[test]
fn abi_conversion_mod_2_to_256() {
    let value = (BigUint::from(1_u8) << 300) + BigUint::from(0x1234_u16);
    let out = DposRewardGraph::reward_to_u256_abi(&value);
    let bytes = value.to_bytes_be();
    let tail = &bytes[bytes.len() - 32..];
    assert_eq!(&out[..], tail);
}

#[test]
fn typed_amount_inputs_preserve_zero_maximum_reward_behavior() {
    let mut graph = DposRewardGraph::new();
    graph.nodes.insert(
        NodeKey {
            validator: addr(1),
            block: 1,
        },
        Node {
            reward_per_stake: DposRewardIndex::from(BigUint::from(1_u8)),
            count: 0,
        },
    );

    assert_eq!(
        graph
            .reward_from_cursor(
                &DposRewardIndex::from(BigUint::from(1_u8)),
                DposRewardIndex::from(BigUint::from(1_u8)),
                DposTokenAmount::from(ethereum_types::U256::MAX),
                DposTokenAmount::zero(),
            )
            .unwrap(),
        BigUint::from(0_u8)
    );
}

mod codec;
mod cursors;
mod heads;
