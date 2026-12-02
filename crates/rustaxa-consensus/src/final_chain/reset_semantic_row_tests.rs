//! Checks whether recorded frame resets cover a native storage change.

use super::*;
use crate::native_projection_context::{LifecycleErasedMutation, LifecycleTransactionRaw};
use rustaxa_types::concrete_state::ConcreteStorageKey;

fn erased() -> LifecycleTransactionRaw {
    let mut delta = LifecycleTransactionRaw::default();
    delta.erased.insert(
        ([1; 20], ConcreteStorageKey([2; 32])),
        vec![LifecycleErasedMutation {
            sequence: 7,
            observed: 3,
            reset: 4,
            value: vec![9],
        }],
    );
    delta
}

#[test]
fn exact_key_invocation_value_and_reset_are_required() {
    let delta = erased();
    let key = ([1; 20], [2; 32]);
    assert!(reset_covers_semantic_change(
        &delta,
        key,
        7,
        Some(&vec![vec![9]])
    ));
    assert!(!reset_covers_semantic_change(
        &delta,
        key,
        8,
        Some(&vec![vec![9]])
    ));
    assert!(!reset_covers_semantic_change(
        &delta,
        ([1; 20], [3; 32]),
        7,
        Some(&vec![vec![9]])
    ));
    assert!(!reset_covers_semantic_change(
        &delta,
        ([4; 20], [2; 32]),
        7,
        Some(&vec![vec![9]])
    ));
    assert!(!reset_covers_semantic_change(
        &delta,
        key,
        7,
        Some(&vec![vec![8]])
    ));
}

#[test]
fn later_put_or_delete_requires_a_surviving_row() {
    let key = ([1; 20], [2; 32]);
    for value in [vec![1], vec![]] {
        let mut delta = erased();
        delta
            .values
            .insert((key.0, ConcreteStorageKey(key.1)), value);
        assert!(!reset_covers_semantic_change(
            &delta,
            key,
            7,
            Some(&vec![vec![9]])
        ));
    }
}

#[test]
fn reset_before_observation_and_unmatched_later_change_do_not_cover() {
    let key = ([1; 20], [2; 32]);
    let mut delta = erased();
    delta
        .erased
        .get_mut(&(key.0, ConcreteStorageKey(key.1)))
        .unwrap()[0]
        .reset = 2;
    assert!(!reset_covers_semantic_change(
        &delta,
        key,
        7,
        Some(&vec![vec![9]])
    ));
    assert!(!reset_covers_semantic_change(
        &erased(),
        key,
        8,
        Some(&vec![vec![9]])
    ));
}
