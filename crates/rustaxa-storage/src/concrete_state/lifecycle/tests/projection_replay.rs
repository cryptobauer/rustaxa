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

fn view_identity(mut identity: ConcreteStateIdentity) -> ConcreteStateIdentity {
    identity.period = 1.into();
    identity
}
