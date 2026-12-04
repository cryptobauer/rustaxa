use super::*;

#[test]
fn upstream_advance_requires_both_primary_heads_and_preserves_pairing() {
    let path = TestPath::new();
    let chain = [0xd1; 32];
    let owner =
        ConcreteStateLifecycle::create_fresh_exclusive(&path.0, chain, Default::default(), vec![])
            .unwrap();
    let old = owner.observation().unwrap();
    let addr = [0xa3; 20];
    let delta = ConcreteStateMutationBatch {
        accounts: vec![ConcreteAccountMutation::Upsert {
            address: addr,
            record: account(2, 31),
        }],
        ..Default::default()
    };
    let next = owner.writer.prepare(1.into(), delta).unwrap();
    let head = next.next_identity();
    let mut upstream = WriteBatch::default();
    owner
        .writer
        .append_prepared_contents(&next, &mut upstream, false)
        .unwrap();
    upstream.put(DESCRIPTOR_KEY, encode_descriptor(head));
    write_sync(&owner.writer.db, upstream).unwrap();
    drop(owner);

    assert!(
        matches!(ConcreteStateLifecycle::inspect_startup(&path.0, chain),
        Ok(ConcreteStoreState::Reanchor { committed, previous: Some(prior) })
        if committed == head && prior == old.committed)
    );
    for (current, prior, pairing) in [
        (old.committed, Some(old.committed), None),
        (head, None, None),
        (head, Some(head), None),
        (head, Some(old.committed), Some([2; 32])),
    ] {
        assert!(
            ConcreteStateLifecycle::reanchor_taraxa(&path.0, chain, current, prior, pairing)
                .is_err()
        );
    }
    let owner =
        ConcreteStateLifecycle::reanchor_taraxa(&path.0, chain, head, Some(old.committed), None)
            .unwrap();
    let repaired = owner.observation().unwrap();
    assert_eq!(repaired.identity, old.identity);
    assert_eq!(repaired.imported_anchor, Some(head));
    assert_eq!(
        owner.prior_reader().account(addr).unwrap(),
        ConcreteRead::Present(account(2, 31))
    );
    drop(owner);
    assert_eq!(
        ConcreteStateLifecycle::inspect_existing(&path.0, chain).unwrap(),
        repaired
    );
}

#[test]
fn clean_genesis_can_restore_any_subset_of_its_import_sidecars() {
    let chain = [0xd2; 32];
    for missing in 0u8..8 {
        let path = TestPath::new();
        let owner = ConcreteStateLifecycle::create_fresh_exclusive(
            &path.0,
            chain,
            Default::default(),
            vec![],
        )
        .unwrap();
        let old = owner.observation().unwrap();
        let head = old.committed;
        drop(owner);
        let owner = ConcreteStateLifecycle::reanchor_taraxa(&path.0, chain, head, Some(head), None)
            .unwrap();
        drop(owner);
        for (index, key) in [PROVENANCE_KEY, IMPORT_ANCHOR_KEY, IMPORT_CATALOG_KEY]
            .into_iter()
            .enumerate()
        {
            if missing & (1 << index) != 0 {
                mutate_default(&path.0, key, None);
            }
        }
        let prior = if missing & 3 == 3 { None } else { Some(head) };
        match ConcreteStateLifecycle::inspect_startup(&path.0, chain).unwrap() {
            ConcreteStoreState::Rustaxa(_) => assert_eq!(missing, 0),
            ConcreteStoreState::Taraxa(current) => {
                assert_eq!(missing, 7);
                assert_eq!(current, head);
            }
            ConcreteStoreState::Reanchor {
                committed,
                previous,
            } => {
                assert_eq!(committed, head);
                assert_eq!(previous, prior);
            }
        }
        let owner = ConcreteStateLifecycle::reanchor_taraxa(
            &path.0,
            chain,
            head,
            prior,
            Some(old.identity.database_id),
        )
        .unwrap();
        assert_eq!(owner.observation().unwrap().identity, old.identity);
        let (marker, bytes) = marker(&owner.observation().unwrap(), 5);
        let mut owner = owner;
        owner.stage_execution(&bytes).unwrap();
        assert_eq!(marker.period, 1);
        drop(owner);
        assert!(
            ConcreteStateLifecycle::reanchor_taraxa(&path.0, chain, head, Some(head), None)
                .is_err()
        );
        assert_eq!(
            ConcreteStateLifecycle::inspect_existing(&path.0, chain)
                .unwrap()
                .pending_marker_rlp,
            bytes
        );
        mutate_default(&path.0, IMPORT_CATALOG_KEY, None);
        assert!(ConcreteStateLifecycle::inspect_startup(&path.0, chain).is_err());
    }
}
