use std::path::{Path, PathBuf};

use rocksdb::{ColumnFamilyDescriptor, Options};
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStateRead};

use super::super::codec::empty_trie_root;
use super::*;
use crate::concrete_state::codec::account_commitment_rlp;
use crate::decode_physical_account;

struct TestDb {
    path: PathBuf,
    db: Option<DB>,
}

impl TestDb {
    fn new() -> Self {
        let path = crate::test_paths::new_path("concrete-reader");
        let mut options = Options::default();
        options.create_if_missing(true);
        options.create_missing_column_families(true);
        let descriptors = REQUIRED_COLUMNS
            .iter()
            .map(|name| ColumnFamilyDescriptor::new(*name, Options::default()));
        let db = DB::open_cf_descriptors(&options, &path, descriptors).unwrap();
        Self { path, db: Some(db) }
    }

    fn put(&self, column: &str, key: &[u8], value: &[u8]) {
        let db = self.db.as_ref().unwrap();
        let handle = db.cf_handle(column).unwrap();
        db.put_cf(&handle, key, value).unwrap();
    }

    fn put_descriptor(&self, identity: ConcreteStateIdentity) {
        let mut stream = rlp::RlpStream::new_list(2);
        stream.append(&identity.period.as_u64());
        stream.append(&identity.state_root.as_slice());
        self.db
            .as_ref()
            .unwrap()
            .put(DESCRIPTOR_KEY, stream.out())
            .unwrap();
    }

    fn close(&mut self) {
        self.db.take();
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        self.db.take();
        std::fs::remove_dir_all(&self.path).unwrap();
    }
}

#[test]
fn dpos_configuration_selects_the_numeric_update_at_or_before_the_query() {
    let mut db = TestDb::new();
    let committed = ConcreteStateIdentity {
        period: 300.into(),
        state_root: empty_trie_root(),
    };
    db.put_descriptor(committed);
    db.put("8", &[], b"genesis");
    db.put("8", &[255], b"first");
    db.put("8", &[1, 0], b"second");
    db.close();
    let reader = ConcreteStateReader::open_read_only(&db.path, committed).unwrap();
    for (height, expected) in [
        (254, &b"genesis"[..]),
        (255, b"first"),
        (256, b"second"),
        (300, b"second"),
        (301, b"second"),
    ] {
        assert_eq!(
            reader.dpos_config_rlp_at(height.into()).unwrap().as_deref(),
            Some(expected)
        );
    }
}

#[test]
fn owned_snapshot_pins_reads_and_releases_before_the_database() {
    use rocksdb::{WriteBatch, properties::NUM_SNAPSHOTS};

    let mut test_db = TestDb::new();
    let db = Arc::new(test_db.db.take().unwrap());
    let snapshot = {
        let cf = db.cf_handle("1").unwrap();
        db.put(b"key", b"old").unwrap();
        db.put_cf(&cf, b"key", b"old").unwrap();
        let snapshot = ReadOwner::snapshot(db.clone()).unwrap();

        let mut batch = WriteBatch::default();
        batch.put(b"key", b"new");
        batch.put_cf(&cf, b"key", b"new");
        batch.put_cf(&cf, b"future", b"value");
        db.write(batch).unwrap();
        db.flush_cf(&cf).unwrap();
        db.compact_range_cf::<&[u8], &[u8]>(&cf, None, None);
        snapshot
    };

    let fresh = ReadOwner::snapshot(db.clone()).unwrap();
    assert_eq!(fresh.get(b"key").unwrap().unwrap(), b"new");
    assert_eq!(db.property_int_value(NUM_SNAPSHOTS).unwrap(), Some(2));
    drop(fresh);
    assert_eq!(db.property_int_value(NUM_SNAPSHOTS).unwrap(), Some(1));

    let weak_db = Arc::downgrade(&db);
    drop(db);
    std::thread::scope(|scope| {
        scope.spawn(|| assert_eq!(snapshot.get(b"key").unwrap().unwrap(), b"old"));
        assert_eq!(
            snapshot.get_cf("1", b"key", "get", "key").unwrap().unwrap(),
            b"old"
        );
        let mut iterator = snapshot.iterator_cf("1", IteratorMode::Start).unwrap();
        let (key, value) = iterator.next().unwrap().unwrap();
        assert_eq!(&*key, b"key");
        assert_eq!(&*value, b"old");
        assert!(iterator.next().is_none());
    });
    drop(snapshot);
    assert!(weak_db.upgrade().is_none());
}

#[test]
fn snapshot_survives_release_of_other_version_in_both_orders() {
    use rocksdb::properties::NUM_SNAPSHOTS;

    for release_old_first in [true, false] {
        let mut fixture = TestDb::new();
        let db = Arc::new(fixture.db.take().unwrap());
        let column = db.cf_handle("1").unwrap();
        db.put_cf(&column, b"key", b"old").unwrap();
        let old = ReadOwner::snapshot(db.clone()).unwrap();
        db.put_cf(&column, b"key", b"new").unwrap();
        let new = ReadOwner::snapshot(db.clone()).unwrap();

        db.put_cf(&column, b"key", b"latest").unwrap();
        db.flush_cf(&column).unwrap();
        db.compact_range_cf::<&[u8], &[u8]>(&column, None, None);
        assert_eq!(db.property_int_value(NUM_SNAPSHOTS).unwrap(), Some(2));
        assert_eq!(
            old.get_cf("1", b"key", "get", "key").unwrap().as_deref(),
            Some(b"old".as_slice())
        );
        assert_eq!(
            new.get_cf("1", b"key", "get", "key").unwrap().as_deref(),
            Some(b"new".as_slice())
        );

        let (released, survivor, expected) = if release_old_first {
            (old, new, b"new")
        } else {
            (new, old, b"old")
        };
        drop(released);
        assert_eq!(db.property_int_value(NUM_SNAPSHOTS).unwrap(), Some(1));
        db.compact_range_cf::<&[u8], &[u8]>(&column, None, None);
        assert_eq!(
            survivor
                .get_cf("1", b"key", "get", "key")
                .unwrap()
                .as_deref(),
            Some(expected.as_slice())
        );
        drop(survivor);
        assert_eq!(db.property_int_value(NUM_SNAPSHOTS).unwrap(), Some(0));
        drop(db);

        let reopened = DB::open_cf(
            &Options::default(),
            &fixture.path,
            REQUIRED_COLUMNS.iter().copied(),
        )
        .unwrap();
        let column = reopened.cf_handle("1").unwrap();
        assert_eq!(
            reopened.get_cf(&column, b"key").unwrap().as_deref(),
            Some(b"latest".as_slice())
        );
    }
}

#[test]
fn early_reverse_iterator_drop_keeps_snapshot_live_until_reopen() {
    let mut fixture = TestDb::new();
    let db = Arc::new(fixture.db.take().unwrap());
    let column = db.cf_handle("1").unwrap();
    for (key, value) in [(b"a", b"old-a"), (b"b", b"old-b"), (b"c", b"old-c")] {
        db.put_cf(&column, key, value).unwrap();
    }

    let snapshot = ReadOwner::snapshot(db.clone()).unwrap();
    let mut iterator = snapshot
        .iterator_cf("1", IteratorMode::From(b"c", Direction::Reverse))
        .unwrap();
    let (key, value) = iterator.next().unwrap().unwrap();
    assert_eq!((&*key, &*value), (b"c".as_slice(), b"old-c".as_slice()));

    db.delete_cf(&column, b"b").unwrap();
    db.put_cf(&column, b"a", b"new-a").unwrap();
    db.flush_cf(&column).unwrap();
    db.compact_range_cf::<&[u8], &[u8]>(&column, None, None);
    let weak_db = Arc::downgrade(&db);
    drop(db);

    let (key, value) = iterator.next().unwrap().unwrap();
    assert_eq!((&*key, &*value), (b"b".as_slice(), b"old-b".as_slice()));
    // The reverse iterator still has a pending row for a.
    drop(iterator);
    assert_eq!(
        snapshot.get_cf("1", b"a", "get", "a").unwrap().as_deref(),
        Some(b"old-a".as_slice())
    );
    drop(snapshot);
    assert!(weak_db.upgrade().is_none());

    let reopened = DB::open_cf(
        &Options::default(),
        &fixture.path,
        REQUIRED_COLUMNS.iter().copied(),
    )
    .unwrap();
    let column = reopened.cf_handle("1").unwrap();
    assert_eq!(
        reopened.get_cf(&column, b"a").unwrap().as_deref(),
        Some(b"new-a".as_slice())
    );
    assert!(reopened.get_cf(&column, b"b").unwrap().is_none());
}

#[test]
fn reads_verified_account_storage_and_code_without_narrowing() {
    let period = FinalChainBlockNumber::new(17);
    let address = [0x42; 20];
    let slot = ConcreteStorageKey([0x24; 32]);
    let storage_value = vec![0, 4, 9, 16, 25, 36, 49, 64, 81];
    let storage_path = storage_trie_path(slot);
    let (storage_root, storage_node) = physical_leaf(storage_path, &storage_value, false);
    let code = vec![0x60, 0, 0x60, 1, 1];
    let code_hash = keccak256(&code);
    let physical_account_bytes = physical_account(
        &[1; 40],
        &[2; 48],
        Some(storage_root),
        Some(code_hash),
        code.len() as u64,
    );
    let account = decode_physical_account(&physical_account_bytes).unwrap();
    let account_path = account_version_prefix(address);
    let (state_root, account_node) = physical_leaf(
        account_path,
        &account_commitment_rlp(&account).unwrap(),
        true,
    );
    let identity = ConcreteStateIdentity { period, state_root };
    let prior_period = FinalChainBlockNumber::new(16);
    let prior_physical_account = physical_account(
        &[1; 40],
        &[3; 48],
        Some(storage_root),
        Some(code_hash),
        code.len() as u64,
    );
    let prior_account = decode_physical_account(&prior_physical_account).unwrap();
    let (prior_root, prior_account_node) = physical_leaf(
        account_path,
        &account_commitment_rlp(&prior_account).unwrap(),
        true,
    );
    let prior_identity = ConcreteStateIdentity {
        period: prior_period,
        state_root: prior_root,
    };

    let mut database = TestDb::new();
    database.put_descriptor(identity);
    database.put("2", &state_root, &account_node);
    database.put("2", &prior_root, &prior_account_node);
    database.put(
        "3",
        &versioned_key(account_path, prior_period),
        &prior_physical_account,
    );
    database.put(
        "3",
        &versioned_key(account_path, period),
        &physical_account_bytes,
    );
    database.put("4", &storage_root, &storage_node);
    database.put(
        "5",
        &versioned_key(storage_version_prefix(address, slot), prior_period),
        &storage_value,
    );
    database.put(
        "5",
        &versioned_key(storage_version_prefix(address, slot), period),
        &storage_value,
    );
    let orphan_slot = ConcreteStorageKey([0x99; 32]);
    database.put(
        "5",
        &versioned_key(storage_version_prefix(address, orphan_slot), period),
        &[0xde, 0xad],
    );
    database.put("1", &code_hash, &code);
    database.close();

    let reader = ConcreteStateReader::open_read_only(&database.path, identity).unwrap();
    let ConcreteRead::Present(read_account) = reader.account(address).unwrap() else {
        panic!("account was not present")
    };
    assert_eq!(read_account.physical_rlp, physical_account_bytes);
    assert_eq!(read_account.account.nonce.to_bytes(), vec![1; 40]);
    assert_eq!(
        read_account.account.balance.value().to_bytes_be(),
        vec![2; 48]
    );
    assert_eq!(
        reader.storage(address, slot).unwrap(),
        ConcreteRead::Present(storage_value.clone())
    );
    assert_eq!(
        reader.verify_storage_path(address, slot).unwrap(),
        ConcreteStoragePath::Member(vec![0, 4, 9, 16, 25, 36, 49, 64, 81])
    );
    assert_eq!(
        reader.storage(address, orphan_slot).unwrap(),
        ConcreteRead::Present(vec![0xde, 0xad])
    );
    assert_eq!(
        reader.verify_storage_path(address, orphan_slot).unwrap(),
        ConcreteStoragePath::NonMember
    );
    assert_eq!(reader.code(code_hash).unwrap(), ConcreteRead::Present(code));

    let historical =
        ConcreteStateReader::open_historical_read_only(&database.path, identity, prior_identity)
            .unwrap();
    let ConcreteRead::Present(prior) = historical.account(address).unwrap() else {
        panic!("prior account was not present")
    };
    assert_eq!(prior.physical_rlp, prior_physical_account);
    assert_eq!(prior.account.balance.value().to_bytes_be(), vec![3; 48]);
    assert_eq!(
        historical.verify_storage_path(address, slot).unwrap(),
        ConcreteStoragePath::Member(storage_value)
    );
}

mod checkpoints;
mod qualified;

#[test]
fn proves_absence_preserves_tombstones_and_rejects_unavailable_code() {
    let identity = ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(9),
        state_root: empty_trie_root(),
    };
    let tombstoned = [0x33; 20];
    let missing = [0x55; 20];
    let mut database = TestDb::new();
    database.put_descriptor(identity);
    database.put(
        "3",
        &versioned_key(account_version_prefix(tombstoned), identity.period),
        &[],
    );
    let orphan_slot = ConcreteStorageKey([9; 32]);
    database.put(
        "5",
        &versioned_key(
            storage_version_prefix(tombstoned, orphan_slot),
            identity.period,
        ),
        &[1, 3, 3, 7],
    );
    database.close();

    let reader = ConcreteStateReader::open_read_only(&database.path, identity).unwrap();
    assert_eq!(reader.account(tombstoned).unwrap(), ConcreteRead::Tombstone);
    assert_eq!(reader.account(missing).unwrap(), ConcreteRead::Absent);
    assert_eq!(
        reader.storage(tombstoned, orphan_slot).unwrap(),
        ConcreteRead::Present(vec![1, 3, 3, 7])
    );
    assert_eq!(
        reader.storage(missing, orphan_slot),
        Err(ConcreteReadError::HistoryUnavailable(identity))
    );
    assert_eq!(
        reader.code([7; 32]),
        Err(ConcreteReadError::HistoryUnavailable(identity))
    );
}

#[test]
fn rejects_identity_node_and_code_corruption() {
    let period = FinalChainBlockNumber::new(4);
    let address = [0x77; 20];
    let physical_account = physical_account(&[1], &[2], None, None, 0);
    let account = decode_physical_account(&physical_account).unwrap();
    let path = account_version_prefix(address);
    let (root, mut node) = physical_leaf(path, &account_commitment_rlp(&account).unwrap(), true);
    *node.last_mut().unwrap() ^= 1;
    let identity = ConcreteStateIdentity {
        period,
        state_root: root,
    };
    let bad_code_hash = [0x88; 32];
    let mut database = TestDb::new();
    database.put_descriptor(identity);
    database.put("2", &root, &node);
    database.put("3", &versioned_key(path, period), &physical_account);
    database.put("1", &bad_code_hash, &[1, 2, 3]);
    let available_orphan = ConcreteStorageKey([0xaa; 32]);
    database.put(
        "5",
        &versioned_key(storage_version_prefix(address, available_orphan), period),
        &[4, 2],
    );
    database.close();

    let reader = ConcreteStateReader::open_read_only(&database.path, identity).unwrap();
    assert!(matches!(
        reader.account(address),
        Err(ConcreteReadError::Corrupt(_))
    ));
    assert_eq!(
        reader.storage(address, available_orphan).unwrap(),
        ConcreteRead::Present(vec![4, 2])
    );
    assert!(matches!(
        reader.code(bad_code_hash),
        Err(ConcreteReadError::Corrupt(_))
    ));
    assert!(matches!(
        reader.verify_storage_path(address, available_orphan),
        Err(ConcreteReadError::Corrupt(_))
    ));
    assert!(matches!(
        ConcreteCheckpointReaders::open_read_only(&database.path, identity, [identity]),
        Err(ConcreteReadError::Corrupt(_))
    ));
    let expected_future = ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(5),
        state_root: root,
    };
    assert!(matches!(
        ConcreteStateReader::open_read_only(&database.path, expected_future),
        Err(ConcreteReadError::FuturePeriod { .. })
    ));
}

#[test]
fn rejects_malformed_version_keys_for_the_requested_prefix() {
    let identity = ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(9),
        state_root: empty_trie_root(),
    };
    let address = [0x12; 20];
    let mut malformed = account_version_prefix(address).to_vec();
    malformed.extend_from_slice(&[0; 7]);
    let mut database = TestDb::new();
    database.put_descriptor(identity);
    database.put("3", &malformed, &[1]);
    database.close();
    let reader = ConcreteStateReader::open_read_only(&database.path, identity).unwrap();
    assert!(matches!(
        reader.account(address),
        Err(ConcreteReadError::Corrupt(_))
    ));
}

fn physical_account(
    nonce: &[u8],
    balance: &[u8],
    storage_root: Option<[u8; 32]>,
    code_hash: Option<[u8; 32]>,
    code_size: u64,
) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(5);
    stream.append(&nonce);
    stream.append(&balance);
    match storage_root {
        Some(root) => stream.append(&root.as_slice()),
        None => stream.append_empty_data(),
    };
    match code_hash {
        Some(hash) => stream.append(&hash.as_slice()),
        None => stream.append_empty_data(),
    };
    stream.append(&code_size);
    stream.out().to_vec()
}

fn physical_leaf(path: [u8; 32], value_hash_encoding: &[u8], account: bool) -> ([u8; 32], Vec<u8>) {
    let mut compact = Vec::with_capacity(33);
    compact.push(0x20);
    compact.extend_from_slice(&path);
    let commitment = if account {
        value_hash_encoding.to_vec()
    } else {
        rlp::encode(&value_hash_encoding).to_vec()
    };
    let mut canonical = rlp::RlpStream::new_list(2);
    canonical.append(&compact);
    canonical.append(&commitment);
    let root = keccak256(&canonical.out());
    let mut physical = rlp::RlpStream::new_list(2);
    physical.append(&compact);
    physical.append(&root.as_slice());
    (root, physical.out().to_vec())
}

fn decode_hex(input: &str) -> Vec<u8> {
    assert_eq!(input.len() % 2, 0);
    (0..input.len())
        .step_by(2)
        .map(|index| {
            let digit = |value: u8| match value {
                b'0'..=b'9' => value - b'0',
                b'a'..=b'f' => value - b'a' + 10,
                _ => panic!("invalid fixture hex"),
            };
            digit(input.as_bytes()[index]) << 4 | digit(input.as_bytes()[index + 1])
        })
        .collect()
}

fn decode_hex_32(input: &str) -> [u8; 32] {
    decode_hex(input).try_into().unwrap()
}
