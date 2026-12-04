use super::*;
use crate::concrete_state::latest_views::{STATUS, VERIFIED};
use crate::concrete_state::{
    ConcreteStateReader, account_version_prefix, storage_version_prefix, versioned_key,
};

#[test]
fn finalized_latest_rows_and_rebuilt_views_include_upstream_tombstones() {
    let path = TestPath::new();
    let chain = [0x62; 32];
    let address = address(0xab);
    let slot = storage_key(8);
    let account_hash = account_version_prefix(address);
    let slot_hash = storage_version_prefix(address, slot);
    let delta = ConcreteStateMutationBatch {
        accounts: vec![ConcreteAccountMutation::Upsert {
            address,
            record: account(0, 6),
        }],
        storage: vec![ConcreteStorageMutation {
            address,
            key: slot,
            value: Some(vec![9]),
        }],
        code: Vec::new(),
    };
    let mut lifecycle =
        ConcreteStateLifecycle::create_fresh_exclusive(&path.0, chain, delta, vec![]).unwrap();
    let (marker, bytes) = marker(&lifecycle.observation().unwrap(), 4);
    lifecycle.stage_execution(&bytes).unwrap();
    let prepared = lifecycle
        .prepare(
            1.into(),
            ConcreteStateMutationBatch {
                storage: vec![ConcreteStorageMutation {
                    address,
                    key: slot,
                    value: None,
                }],
                ..Default::default()
            },
        )
        .unwrap();
    let db = &lifecycle.writer.db;
    assert_eq!(
        db.get(STATUS).unwrap().as_deref(),
        Some(b"enabled".as_slice())
    );
    assert_eq!(
        db.get_cf(&db.cf_handle("7").unwrap(), slot_hash).unwrap(),
        Some(vec![9])
    );
    let end = prepared.next_identity();
    let approval = approval(&marker, &bytes, end, &[]);
    lifecycle.commit_approved(prepared, approval).unwrap();
    let mut lifecycle = ConcreteStateLifecycle::open(&path.0, chain, end).unwrap();
    let db = &lifecycle.writer.db;
    let a = db.cf_handle("6").unwrap();
    let s = db.cf_handle("7").unwrap();
    let latest_account = db
        .get_cf(
            &db.cf_handle("3").unwrap(),
            versioned_key(account_hash, end.period),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        db.get_cf(&a, account_hash).unwrap(),
        Some(latest_account.clone())
    );
    assert_eq!(db.get_cf(&s, slot_hash).unwrap(), Some(vec![]));
    db.delete(VERIFIED).unwrap();
    db.delete_cf(&a, account_hash).unwrap();
    db.put_cf(&s, slot_hash, [8]).unwrap();
    db.put_cf(&s, [0x55; 32], [1]).unwrap();
    db.put_cf(
        &db.cf_handle("5").unwrap(),
        versioned_key(slot_hash, 2.into()),
        [0xff],
    )
    .unwrap();
    lifecycle.initialize_latest_views().unwrap();
    let db = &lifecycle.writer.db;
    let a = db.cf_handle("6").unwrap();
    let s = db.cf_handle("7").unwrap();
    assert_eq!(db.get_cf(&a, account_hash).unwrap(), Some(latest_account));
    assert_eq!(db.get_cf(&s, slot_hash).unwrap(), Some(vec![]));
    assert!(db.get_cf(&s, [0x55; 32]).unwrap().is_none());
    assert_eq!(
        db.get(STATUS).unwrap().as_deref(),
        Some(b"enabled".as_slice())
    );
    db.delete(STATUS).unwrap();
    db.delete_cf(&s, slot_hash).unwrap();
    lifecycle.initialize_latest_views().unwrap();
    let db = &lifecycle.writer.db;
    assert_eq!(
        db.get_cf(&db.cf_handle("7").unwrap(), slot_hash).unwrap(),
        Some(vec![])
    );
}

#[test]
fn disabled_upstream_database_can_commit_without_latest_columns() {
    let path = TestPath::new();
    let chain = [0x63; 32];
    let owner =
        ConcreteStateLifecycle::create_fresh_exclusive(&path.0, chain, Default::default(), vec![])
            .unwrap();
    let head = owner.observation().unwrap().committed;
    drop(owner);
    let mut db = DB::open_cf(
        &Options::default(),
        &path.0,
        REQUIRED_COLUMNS.iter().copied(),
    )
    .unwrap();
    db.put(STATUS, b"disabled").unwrap();
    db.drop_cf("6").unwrap();
    db.drop_cf("7").unwrap();
    drop(db);
    ConcreteStateLifecycle::inspect_existing(&path.0, chain).unwrap();
    drop(ConcreteStateReader::open_read_only(&path.0, head).unwrap());
    let mut owner = ConcreteStateLifecycle::open(&path.0, chain, head).unwrap();
    owner.initialize_latest_views().unwrap();
    let (marker, bytes) = marker(&owner.observation().unwrap(), 5);
    owner.stage_execution(&bytes).unwrap();
    let prepared = owner
        .prepare(
            1.into(),
            ConcreteStateMutationBatch {
                accounts: vec![ConcreteAccountMutation::Upsert {
                    address: address(9),
                    record: account(0, 8),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    let approval = approval(&marker, &bytes, prepared.next_identity(), &[]);
    let end = prepared.next_identity();
    owner.commit_approved(prepared, approval).unwrap();
    let owner = ConcreteStateLifecycle::open(&path.0, chain, end).unwrap();
    assert_eq!(
        owner.writer.db.get(STATUS).unwrap().as_deref(),
        Some(b"disabled".as_slice())
    );
    assert!(owner.writer.db.cf_handle("6").is_none());
    assert!(owner.writer.db.cf_handle("7").is_none());
}
