use super::*;
use crate::{account_version_prefix, versioned_key};
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;

#[test]
fn projection_preserves_order_and_first_dependency_error() {
    let path = TestPath::new();
    let first = address(1);
    let second = address(2);
    let nibble = |address| usize::from(account_version_prefix(address)[0] >> 4);
    let companion = |target| {
        let prefix = account_version_prefix(target)[0];
        (3..=255)
            .map(address)
            .find(|candidate| {
                let proposed = account_version_prefix(*candidate)[0];
                proposed >> 4 == prefix >> 4 && proposed != prefix
            })
            .unwrap()
    };
    assert_ne!(nibble(first), nibble(second));
    let absent = (3..=255)
        .map(address)
        .find(|candidate| ![nibble(first), nibble(second)].contains(&nibble(*candidate)))
        .unwrap();
    let owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        [0x34; 32],
        ConcreteStateMutationBatch {
            accounts: [first, companion(first), second, companion(second)]
                .into_iter()
                .map(|address| ConcreteAccountMutation::Upsert {
                    address,
                    record: account(u64::from(address[19]), 11),
                })
                .collect(),
            ..Default::default()
        },
        Vec::new(),
    )
    .unwrap();
    let committed = owner.observation().unwrap().committed;
    let db = &owner.writer.db;
    let nodes = db.cf_handle("2").unwrap();
    let root = db.get_cf(&nodes, committed.state_root).unwrap().unwrap();
    let branch = rlp::Rlp::new(&root);
    assert_eq!(branch.item_count().unwrap(), 16);
    let child = |address| {
        <[u8; 32]>::try_from(branch.at(nibble(address)).unwrap().data().unwrap()).unwrap()
    };
    let missing = child(first);
    let malformed = child(second);
    let old_missing = db.get_cf(&nodes, missing).unwrap().unwrap();
    let old_malformed = db.get_cf(&nodes, malformed).unwrap().unwrap();
    let builder = || {
        let mut builder = owner.begin_transition(1.into()).unwrap();
        builder
            .apply_phase(ConcreteObserverPhaseDelta::default())
            .unwrap();
        builder
    };

    let healthy = builder();
    let view = healthy.current_view().unwrap();
    let addresses = [second, absent, first, second];
    let (projected, reused) = view.project_accounts(addresses, |_, row| row).unwrap();
    assert!(reused > 0);
    assert_eq!(
        projected,
        addresses.map(|address| view.account(address).unwrap())
    );
    drop(healthy);

    let values = db.cf_handle("3").unwrap();
    let first_key = versioned_key(account_version_prefix(first), committed.period);
    let first_value = db.get_cf(&values, first_key).unwrap().unwrap();
    let remove_version = || db.delete_cf(&values, first_key).unwrap();
    let damage_children = || {
        db.delete_cf(&nodes, missing).unwrap();
        db.put_cf(&nodes, malformed, [0xc0]).unwrap();
    };
    let damage_root = || db.put_cf(&nodes, committed.state_root, [0xc0]).unwrap();
    let move_descriptor = || {
        db.put(
            DESCRIPTOR_KEY,
            encode_descriptor(ConcreteStateIdentity {
                period: 1.into(),
                ..committed
            }),
        )
        .unwrap();
    };
    let restore = || {
        db.put_cf(&values, first_key, &first_value).unwrap();
        db.put_cf(&nodes, missing, &old_missing).unwrap();
        db.put_cf(&nodes, malformed, &old_malformed).unwrap();
        db.put_cf(&nodes, committed.state_root, &root).unwrap();
        db.put(DESCRIPTOR_KEY, encode_descriptor(committed))
            .unwrap();
    };

    let mut warmed = builder();
    warmed.enable_phase_proof_reuse();
    warmed.enable_prior_account_reuse();
    let view = warmed.current_view().unwrap();
    assert!(matches!(
        view.project_accounts([first], |_, row| row),
        Ok((_, _))
    ));
    let warm_account = view.account(first).unwrap();
    assert!(matches!(warm_account, ConcreteRead::Present(_)));
    remove_version();
    let account_after_loss = view.account(first);
    let second_read = view.project_accounts([first], |_, row| row);
    restore();
    assert_eq!(
        second_read,
        Err(ConcreteReadError::HistoryUnavailable(view_identity(
            committed
        )))
    );
    assert_eq!(account_after_loss.unwrap_err(), second_read.unwrap_err());
    drop(warmed);

    let mut warmed = builder();
    warmed.enable_phase_proof_reuse();
    warmed.enable_prior_account_reuse();
    let current = warmed.current_view().unwrap().account(first).unwrap();
    let ConcreteRead::Present(record) = current else {
        panic!("expected an authenticated account");
    };
    remove_version();
    let write = warmed
        .apply_phase(ConcreteObserverPhaseDelta {
            accounts: vec![ConcreteAccountMutation::Upsert {
                address: first,
                record,
            }],
            ..Default::default()
        })
        .map(|_| ());
    restore();
    assert_eq!(
        write,
        Err(ConcreteReadError::HistoryUnavailable(view_identity(
            committed
        )))
    );

    for (order, change, expected) in [
        (
            [first, second],
            &damage_children as &dyn Fn(),
            ConcreteReadError::HistoryUnavailable(view_identity(committed)),
        ),
        (
            [second, first],
            &damage_children,
            corrupt("physical trie node has invalid list arity"),
        ),
        (
            [first, second],
            &remove_version,
            ConcreteReadError::HistoryUnavailable(view_identity(committed)),
        ),
        (
            [first, second],
            &damage_root,
            corrupt("physical trie node has invalid list arity"),
        ),
        (
            [first, second],
            &move_descriptor,
            corrupt("prepared state prior is no longer the descriptor"),
        ),
    ] {
        let run = |cached| {
            let fresh = builder();
            let view = fresh.current_view().unwrap();
            let addresses = std::iter::once(absent)
                .chain(std::iter::once_with(|| {
                    change();
                    order[0]
                }))
                .chain(std::iter::once(order[1]));
            let projected = std::cell::RefCell::new(Vec::new());
            let result = if cached {
                view.project_accounts(addresses, |address, _| projected.borrow_mut().push(address))
                    .map(|_| ())
            } else {
                addresses
                    .map(|address| {
                        view.account(address)?;
                        projected.borrow_mut().push(address);
                        Ok(())
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map(|_| ())
            };
            restore();
            (result.unwrap_err(), projected.into_inner())
        };
        let scalar = run(false);
        assert_eq!(scalar, (expected, vec![absent]));
        assert_eq!(run(true), scalar);
    }

    let mut changed = builder();
    changed
        .apply_phase(ConcreteObserverPhaseDelta {
            accounts: vec![ConcreteAccountMutation::Delete { address: first }],
            ..Default::default()
        })
        .unwrap();
    let view = changed.current_view().unwrap();
    assert_ne!(view.identity().state_root, committed.state_root);
    let (projected, _) = view.project_accounts(addresses, |_, row| row).unwrap();
    assert_eq!(projected[1], ConcreteRead::Absent);
    assert_eq!(projected[2], ConcreteRead::Tombstone);
    assert_eq!(
        projected,
        addresses.map(|address| view.account(address).unwrap())
    );
}

#[test]
fn transition_account_versions_follow_phase_order_until_seal() {
    let path = TestPath::new();
    let owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        [0x48; 32],
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let before = owner.observation().unwrap();
    let (_, marker_rlp) = marker(&before, 0x49);
    let put = |id, balance| ConcreteAccountMutation::Upsert {
        address: address(id),
        record: account(0, balance),
    };
    let run = |activation| {
        let mut builder = owner.begin_transition(1.into()).unwrap();
        let mut roots = Vec::new();
        for (i, accounts) in [
            vec![put(1, 2), put(2, 3), put(4, 6)],
            vec![
                put(1, 4),
                ConcreteAccountMutation::Delete {
                    address: address(2),
                },
            ],
            vec![put(3, 5)],
        ]
        .into_iter()
        .enumerate()
        {
            if i == activation {
                builder.enable_phase_proof_reuse();
            }
            builder
                .apply_phase(ConcreteObserverPhaseDelta {
                    accounts,
                    ..Default::default()
                })
                .unwrap();
            let view = builder.current_view().unwrap();
            roots.push(view.identity());
            if i > 0 {
                assert_eq!(
                    view.account(address(4)).unwrap(),
                    ConcreteRead::Present(account(0, 6))
                );
                assert_eq!(
                    view.account(address(1)).unwrap(),
                    ConcreteRead::Present(account(0, 4))
                );
                assert_eq!(view.account(address(2)).unwrap(), ConcreteRead::Tombstone);
            }
        }
        let sealed = builder.seal(&marker_rlp).unwrap();
        let updates = [1, 2, 3, 4, 5].map(|id| sealed.account_update(address(id)).unwrap());
        assert_eq!(updates[1], Some(ConcreteRead::Tombstone));
        assert_eq!(updates[3], Some(ConcreteRead::Present(account(0, 6))));
        assert_eq!(updates[4], None);
        (roots, updates)
    };
    let scalar = run(3);
    assert_eq!(run(0), scalar);
    assert_eq!(run(1), scalar);
    let mut failed = owner.begin_transition(1.into()).unwrap();
    failed.enable_phase_proof_reuse();
    for accounts in [vec![put(1, 6)], vec![put(1, 7), put(1, 8)]] {
        let duplicate = accounts.len() > 1;
        assert_eq!(
            failed
                .apply_phase(ConcreteObserverPhaseDelta {
                    accounts,
                    ..Default::default()
                })
                .is_err(),
            duplicate
        );
    }
    assert!(failed.current_view().is_err());
    assert!(failed.seal(&marker_rlp).is_err());
    assert_eq!(owner.observation().unwrap(), before);
}

fn view_identity(mut identity: ConcreteStateIdentity) -> ConcreteStateIdentity {
    identity.period = 1.into();
    identity
}

#[test]
fn prior_proofs_are_consumed_only_for_the_same_prepared_phase() {
    let path = TestPath::new();
    let owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        [0x35; 32],
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let first = address(1);
    let second = address(2);
    let transfer = |value| ConcreteObserverPhaseDelta {
        accounts: vec![
            ConcreteAccountMutation::Upsert {
                address: first,
                record: account(1, value),
            },
            ConcreteAccountMutation::Upsert {
                address: second,
                record: account(2, 100 - value),
            },
        ],
        ..Default::default()
    };
    let mut reference = owner.begin_transition(1.into()).unwrap();
    let mut builder = owner.begin_transition(1.into()).unwrap();
    builder.enable_phase_proof_reuse();
    builder.enable_prior_account_reuse();
    for value in [10, 20] {
        let expected = reference.apply_phase(transfer(value)).unwrap();
        let result = builder.apply_phase(transfer(value)).unwrap();
        assert_eq!(result.identity(), expected.identity());
        assert_eq!(result.changed_accounts(), expected.changed_accounts());
        let view = builder.current_view().unwrap();
        for address in [second, first] {
            assert_eq!(
                view.account(address).unwrap(),
                reference.current_view().unwrap().account(address).unwrap()
            );
        }
    }
    assert_eq!(builder.writer.verified_account_hits(), 2);

    assert_eq!(builder.writer.changed_account_hits(), 4);
    let previous = builder.current_view().unwrap().identity();
    let empty = builder
        .apply_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    assert_eq!(previous, empty.identity());
    builder.current_view().unwrap().account(first).unwrap();
    assert_eq!(builder.writer.changed_account_hits(), 4);
    builder
        .apply_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    builder.apply_phase(transfer(30)).unwrap();
    assert_eq!(builder.writer.verified_account_hits(), 2);

    let view = builder.current_view().unwrap();
    assert_eq!(
        view.account(first).unwrap(),
        ConcreteRead::Present(account(1, 30))
    );
    builder
        .writer
        .remove_prepared_account_version_for_test(first);
    assert!(builder.current_view().unwrap().account(first).is_err());
    assert_eq!(builder.writer.changed_account_hits(), 5);
    assert!(builder.apply_phase(transfer(40)).is_err());
    assert_eq!(builder.writer.verified_account_hits(), 2);
    assert!(builder.current_view().is_err());
}

#[test]
fn prior_proofs_retain_at_most_two_small_accounts() {
    let path = TestPath::new();
    let owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        [0x36; 32],
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let mut builder = owner.begin_transition(1.into()).unwrap();
    builder.enable_prior_account_reuse();
    let mut large = RlpStream::new_list(5);
    large
        .append_empty_data()
        .append(&[1u8; 256].as_slice())
        .append_empty_data()
        .append_empty_data()
        .append_empty_data();
    let large = crate::decode_physical_account(&large.out()).unwrap();
    assert!(large.physical_rlp.len() > 256);
    let delta = |records: Vec<ConcreteAccountRecord>| ConcreteObserverPhaseDelta {
        accounts: records
            .into_iter()
            .zip(1..)
            .map(|(record, index)| ConcreteAccountMutation::Upsert {
                address: address(index),
                record,
            })
            .collect(),
        ..Default::default()
    };
    builder.apply_phase(delta(vec![large.clone()])).unwrap();
    assert_eq!(
        builder.current_view().unwrap().account(address(1)).unwrap(),
        ConcreteRead::Present(large)
    );
    builder.apply_phase(delta(vec![account(1, 5); 3])).unwrap();
    assert_eq!(builder.writer.verified_account_hits(), 0);
    for index in 1..=3 {
        let row = builder
            .current_view()
            .unwrap()
            .account(address(index))
            .unwrap();
        assert_eq!(row, ConcreteRead::Present(account(1, 5)));
    }
    assert_eq!(builder.writer.changed_account_hits(), 1);
    builder.apply_phase(delta(vec![account(2, 6); 3])).unwrap();
    assert_eq!(builder.writer.verified_account_hits(), 2);
}

#[test]
fn prepared_proofs_distinguish_absence_deletion_and_database_changes() {
    let path = TestPath::new();
    let owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        [0x37; 32],
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let mut builder = owner.begin_transition(1.into()).unwrap();
    builder.enable_prior_account_reuse();
    let address = address(1);
    let change = |mutation| ConcreteObserverPhaseDelta {
        accounts: vec![mutation],
        ..Default::default()
    };
    let put = || {
        change(ConcreteAccountMutation::Upsert {
            address,
            record: account(1, 20),
        })
    };
    builder
        .apply_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    assert_eq!(
        builder.current_view().unwrap().account(address).unwrap(),
        ConcreteRead::Absent
    );
    builder.apply_phase(put()).unwrap();
    assert_eq!(builder.writer.verified_account_hits(), 1);
    builder
        .apply_phase(change(ConcreteAccountMutation::Delete { address }))
        .unwrap();
    assert_eq!(
        builder.current_view().unwrap().account(address).unwrap(),
        ConcreteRead::Tombstone
    );
    builder.apply_phase(put()).unwrap();
    assert_eq!(builder.writer.verified_account_hits(), 2);
    let expected = builder.current_view().unwrap().account(address).unwrap();
    assert_eq!(builder.writer.changed_account_hits(), 2);
    owner.writer.db.put(b"unrelated", b"write").unwrap();
    assert_eq!(
        builder.current_view().unwrap().account(address).unwrap(),
        expected
    );
    assert_eq!(builder.writer.changed_account_hits(), 2);
    builder.apply_phase(put()).unwrap();
    assert_eq!(builder.writer.verified_account_hits(), 2);
    assert_eq!(
        builder.current_view().unwrap().account(address).unwrap(),
        expected
    );
    assert_eq!(builder.writer.changed_account_hits(), 2);
}
