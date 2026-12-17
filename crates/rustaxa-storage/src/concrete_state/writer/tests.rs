#[cfg(target_os = "linux")]
mod benchmark;

use std::path::PathBuf;

use num_bigint::BigUint;
use rustaxa_types::FinalChainNonce;
use rustaxa_types::concrete_state::{
    ConcreteAccount, ConcreteAccountBalance, ConcreteRead, ConcreteStateRead,
};

use super::*;
use crate::ConcreteStateReader;

struct TestDb {
    path: PathBuf,
}

impl TestDb {
    fn new() -> Self {
        let path = crate::test_paths::new_path("concrete-writer");
        let mut options = Options::default();
        options.create_if_missing(true);
        options.create_missing_column_families(true);
        let descriptors = REQUIRED_COLUMNS
            .iter()
            .map(|name| ColumnFamilyDescriptor::new(*name, Options::default()));
        let db = DB::open_cf_descriptors(&options, &path, descriptors).unwrap();
        let genesis = ConcreteStateIdentity {
            period: FinalChainBlockNumber::GENESIS,
            state_root: empty_trie_root(),
        };
        db.put(DESCRIPTOR_KEY, encode_descriptor(genesis)).unwrap();
        drop(db);
        Self { path }
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.path).unwrap();
    }
}

fn account(
    nonce: u64,
    balance: u64,
    storage_root: Option<[u8; 32]>,
    code_hash: Option<[u8; 32]>,
    code_size: u64,
) -> ConcreteAccountRecord {
    let mut stream = RlpStream::new_list(5);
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
    ConcreteAccountRecord {
        account: ConcreteAccount {
            nonce: FinalChainNonce::from_u64(nonce),
            balance: ConcreteAccountBalance::new(BigUint::from(balance)),
            storage_root,
            code_hash,
            code_size,
        },
        physical_rlp: stream.out().to_vec(),
    }
}

fn seed_two_periods(
    database: &TestDb,
    address: [u8; 20],
) -> (
    ConcreteStateIdentity,
    ConcreteStateIdentity,
    ConcreteAccountRecord,
) {
    let genesis = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: empty_trie_root(),
    };
    let writer = ConcreteStateWriter::open(&database.path, genesis).unwrap();
    let prepared = writer
        .prepare(
            FinalChainBlockNumber::new(1),
            ConcreteStateMutationBatch {
                accounts: vec![ConcreteAccountMutation::Upsert {
                    address,
                    record: account(0, 100, None, None, 0),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    writer.persist_contents(&prepared).unwrap();
    writer
        .publish_descriptor_for_reopen_test(&prepared)
        .unwrap();
    let first = prepared.next_identity();
    drop(writer);

    let second_account = account(1, 90, None, None, 0);
    let writer = ConcreteStateWriter::open(&database.path, first).unwrap();
    let prepared = writer
        .prepare(
            FinalChainBlockNumber::new(2),
            ConcreteStateMutationBatch {
                accounts: vec![ConcreteAccountMutation::Upsert {
                    address,
                    record: second_account.clone(),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    writer.persist_contents(&prepared).unwrap();
    writer
        .publish_descriptor_for_reopen_test(&prepared)
        .unwrap();
    let second = prepared.next_identity();
    drop(writer);
    (first, second, second_account)
}

fn assert_hex_row(writer: &ConcreteStateWriter, column: &str, key: &str, value: &str) {
    assert_eq!(
        writer.get(column, &hex::decode(key).unwrap()).unwrap(),
        Some(hex::decode(value).unwrap())
    );
}

fn assert_version_value(
    writer: &ConcreteStateWriter,
    column: &str,
    prefix: [u8; 32],
    period: FinalChainBlockNumber,
    value: &str,
) {
    assert_eq!(
        writer.get(column, &versioned_key(prefix, period)).unwrap(),
        Some(hex::decode(value).unwrap())
    );
}

fn genesis_with_period(period: u64) -> ConcreteStateIdentity {
    ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(period),
        state_root: empty_trie_root(),
    }
}

fn decode_hash(hexadecimal: &str) -> [u8; 32] {
    hex::decode(hexadecimal).unwrap().try_into().unwrap()
}

mod reference_rows;

mod preparation;

mod historical;

mod probe;

mod probe_isolation;

#[test]
fn account_proofs_require_the_same_writer_even_at_the_same_root() {
    let address = [7; 20];
    let source = TestDb::new();
    let foreign = TestDb::new();
    let (_, identity, record) = seed_two_periods(&source, address);
    let (_, foreign_identity, _) = seed_two_periods(&foreign, address);
    assert_eq!(identity, foreign_identity);

    let source = ConcreteStateWriter::open(&source.path, identity).unwrap();
    let foreign = ConcreteStateWriter::open(&foreign.path, identity).unwrap();
    let mut proofs = PriorAccountProofs::default();
    assert_eq!(
        source.prior_account_with_proofs(address, &mut proofs),
        Ok(ConcreteRead::Present(record))
    );

    let nodes = foreign.db.cf_handle("2").unwrap();
    foreign.db.delete_cf(&nodes, identity.state_root).unwrap();
    assert_eq!(
        foreign.prior_account_with_proofs(address, &mut proofs),
        Err(ConcreteReadError::HistoryUnavailable(identity))
    );
}

#[test]
fn prior_account_cursor_preserves_version_selection_and_errors() {
    let address = [7; 20];
    let tombstone = [8; 20];
    let absent = [9; 20];
    let database = TestDb::new();
    let (first, second, latest) = seed_two_periods(&database, address);
    {
        let writer = ConcreteStateWriter::open(&database.path, second).unwrap();
        let versions = writer.db.cf_handle("3").unwrap();
        writer
            .db
            .put_cf(
                &versions,
                versioned_key(account_version_prefix(tombstone), first.period),
                [],
            )
            .unwrap();
        let mut proofs = PriorAccountProofs::default();
        assert_eq!(
            writer.prior_account_with_proofs(address, &mut proofs),
            Ok(ConcreteRead::Present(latest))
        );
    }
    {
        let writer =
            ConcreteStateWriter::open_historical_read_only(&database.path, second, first).unwrap();
        let mut proofs = PriorAccountProofs::default();
        for (address, result) in [
            (
                address,
                ConcreteRead::Present(account(0, 100, None, None, 0)),
            ),
            (tombstone, ConcreteRead::Tombstone),
            (absent, ConcreteRead::Absent),
        ] {
            assert_eq!(writer.account(address), Ok(result.clone()));
            assert_eq!(
                writer.prior_account_with_proofs(address, &mut proofs),
                Ok(result)
            );
        }
    }

    let writer = ConcreteStateWriter::open(&database.path, second).unwrap();
    let versions = writer.db.cf_handle("3").unwrap();
    let mut proofs = PriorAccountProofs::default();
    writer
        .db
        .put_cf(
            &versions,
            versioned_key(account_version_prefix(absent), second.period),
            account(0, 100, None, None, 0).physical_rlp,
        )
        .unwrap();
    let conflict = Err(corrupt(
        "prior account non-membership conflicts with a live physical version",
    ));
    assert_eq!(
        writer.prior_account_with_proofs(absent, &mut proofs),
        conflict
    );

    for period in [first.period, second.period] {
        writer
            .db
            .delete_cf(
                &versions,
                versioned_key(account_version_prefix(address), period),
            )
            .unwrap();
    }
    assert_eq!(
        writer.prior_account_with_proofs(address, &mut proofs),
        Err(ConcreteReadError::HistoryUnavailable(second))
    );
}

#[test]
fn changed_account_proofs_apply_to_the_new_root_only() {
    use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;

    let database = TestDb::new();
    let genesis = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: empty_trie_root(),
    };
    let writer = ConcreteStateWriter::open(&database.path, genesis).unwrap();
    let mut transition = writer.begin_isolated_transition().unwrap();
    transition.enable_phase_proof_reuse();
    let addresses = (1..=255).map(|i| [i; 20]);
    let delta = ConcreteObserverPhaseDelta {
        accounts: addresses
            .map(|address| ConcreteAccountMutation::Upsert {
                address,
                record: account(1, 100, None, None, 0),
            })
            .collect(),
        ..Default::default()
    };
    transition.apply_phase(&writer, delta).unwrap();
    let address = [1; 20];
    let hits = transition.phase_branch_hits();
    assert!(hits > 0);
    assert_eq!(
        transition
            .current_view(&writer, false)
            .unwrap()
            .account(address)
            .unwrap(),
        ConcreteRead::Present(account(1, 100, None, None, 0))
    );
    assert!(transition.phase_branch_hits() > hits);

    let updated = account(2, 99, None, None, 0);
    let identity = transition
        .apply_phase(
            &writer,
            ConcreteObserverPhaseDelta {
                accounts: vec![ConcreteAccountMutation::Upsert {
                    address,
                    record: updated.clone(),
                }],
                ..Default::default()
            },
        )
        .unwrap()
        .next_identity();
    assert_eq!(transition.phase_branch_hits(), 0);
    assert_eq!(
        transition
            .current_view(&writer, false)
            .unwrap()
            .account(address)
            .unwrap(),
        ConcreteRead::Present(updated)
    );
    assert!(transition.phase_branch_hits() > 0);
    transition.remove_prepared_account_version_for_test(address);
    assert_eq!(
        transition
            .current_view(&writer, false)
            .unwrap()
            .account(address),
        Err(ConcreteReadError::HistoryUnavailable(identity))
    );
}

#[test]
fn version_probe_preserves_tombstones_and_compares_the_full_key() {
    let rows = VersionProbe::default();
    let prefix = [1; 32];
    let mut other = prefix;
    other[31] = 2;
    rows.remember(prefix, &[]);
    assert_eq!(rows.get(&prefix), Some(vec![]));
    assert_eq!(rows.get(&other), None);
    rows.remember(other, &[5; 65]);
    assert_eq!(rows.get(&other), None);
    rows.remember(other, &[4; 64]);
    assert_eq!(rows.get(&other), Some(vec![4; 64]));
    assert_eq!(rows.get(&prefix), Some(vec![]));
    for tail in 3..=17 {
        let mut key = prefix;
        key[31] = tail;
        assert_eq!(rows.get(&key), None);
        rows.remember(key, &[tail]);
        assert_eq!(rows.get(&key), Some(vec![tail]));
    }
    assert_eq!(rows.get(&prefix), None);
    assert_eq!(rows.get(&other), Some(vec![4; 64]));
}

#[test]
fn new_account_proof_takes_priority_over_a_durable_version() {
    let database = TestDb::new();
    let address = [7; 20];
    let (_, second, original) = seed_two_periods(&database, address);
    let writer = ConcreteStateWriter::open(&database.path, second).unwrap();
    let next = account(2, 80, None, None, 0);
    let prepared = writer
        .prepare(
            3.into(),
            ConcreteStateMutationBatch {
                accounts: vec![ConcreteAccountMutation::Upsert {
                    address,
                    record: next.clone(),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        writer.prepared_account(&prepared, address),
        Ok(ConcreteRead::Present(next))
    );
    assert_eq!(
        writer.verified_account(None, address),
        Ok(ConcreteRead::Present(original))
    );
}

#[test]
fn borrowed_keys_distinguish_columns_periods_and_empty_rows() {
    let prefix = [9; 32];
    let first = versioned_key(prefix, 1.into());
    let second = versioned_key(prefix, 2.into());
    let mut rows = BTreeMap::new();
    for column in ["1", "2", "4"] {
        merge_prepared_row(
            None,
            &mut rows,
            column,
            prefix.to_vec(),
            column.as_bytes().to_vec(),
        )
        .unwrap();
    }
    for column in ["3", "5"] {
        merge_prepared_row(
            None,
            &mut rows,
            column,
            first.to_vec(),
            column.as_bytes().to_vec(),
        )
        .unwrap();
        merge_prepared_row(None, &mut rows, column, second.to_vec(), Vec::new()).unwrap();
    }
    let get = |column, bytes: &[u8]| {
        rows.get(&LookupKey {
            column,
            key: bytes.into(),
        })
        .cloned()
    };
    for column in ["1", "2", "4"] {
        assert_eq!(get(column, &prefix), Some(column.as_bytes().to_vec()));
        assert_eq!(get(column, &first), None);
    }
    for column in ["3", "5"] {
        assert_eq!(get(column, &first), Some(column.as_bytes().to_vec()));
        assert_eq!(get(column, &second), Some(vec![]));
        assert_eq!(get(column, &prefix), None);
    }
    assert_eq!(rows.len(), 7);
}

#[test]
fn large_preparations_keep_distinct_sets_and_bound_eviction() {
    let small = VersionProbe::for_accounts(16);
    let large = VersionProbe::for_accounts(usize::MAX);
    for row in 0..16 {
        for set in 0..16 {
            let mut key = [0; 32];
            key[0] = row;
            key[1] = set;
            small.remember(key, &[row, set]);
            large.remember(key, &[row, set]);
        }
    }
    let mut displaced = [0; 32];
    displaced[1] = 1;
    assert_eq!(small.get(&displaced), None);
    assert_eq!(large.get(&displaced), Some(vec![0, 1]));
    assert_eq!(large.get(&[0; 32]), Some(vec![0, 0]));
    let mut key = [0; 32];
    key[31] = 1;
    large.remember(key, &[]);
    assert_eq!(large.get(&[0; 32]), None);
    assert_eq!(large.get(&key), Some(vec![]));
}

#[test]
fn isolated_view_checks_the_live_source_before_and_after_a_phase() {
    let database = TestDb::new();
    let genesis = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: empty_trie_root(),
    };
    let writer = ConcreteStateWriter::open(&database.path, genesis).unwrap();
    let mut transition = writer.begin_isolated_transition().unwrap();
    assert!(transition.current_view(&writer, false).is_ok());
    writer.db.delete(DESCRIPTOR_KEY).unwrap();
    assert!(transition.current_view(&writer, false).is_err());
    assert!(transition.apply_phase(&writer, Default::default()).is_err());
    writer
        .db
        .put(DESCRIPTOR_KEY, encode_descriptor(genesis))
        .unwrap();
    let other = TestDb::new();
    let foreign = ConcreteStateWriter::open(&other.path, genesis).unwrap();
    assert!(
        transition
            .apply_phase(&foreign, Default::default())
            .is_err()
    );
    assert!(transition.current_view(&writer, false).is_ok());
    transition.apply_phase(&writer, Default::default()).unwrap();
    assert!(transition.current_view(&writer, false).is_ok());
    let changed = ConcreteStateIdentity {
        state_root: [0x44; 32],
        ..genesis
    };
    writer
        .db
        .put(DESCRIPTOR_KEY, encode_descriptor(changed))
        .unwrap();
    assert!(transition.current_view(&writer, false).is_err());
    assert!(transition.apply_phase(&writer, Default::default()).is_err());
    writer.db.put(DESCRIPTOR_KEY, [0xff]).unwrap();
    assert!(transition.current_view(&writer, false).is_err());
    assert!(transition.apply_phase(&writer, Default::default()).is_err());
    writer
        .db
        .put(DESCRIPTOR_KEY, encode_descriptor(genesis))
        .unwrap();
    writer.invalidate_preparations().unwrap();
    assert!(transition.current_view(&writer, false).is_err());
    assert!(transition.apply_phase(&writer, Default::default()).is_err());
}

#[test]
fn next_phase_checks_descriptor_and_sequence_before_consuming_base() {
    let database = TestDb::new();
    let genesis = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: empty_trie_root(),
    };
    let writer = ConcreteStateWriter::open(&database.path, genesis).unwrap();
    let next = genesis.period.checked_next().unwrap();
    let mut base = writer
        .prepare_observer_phase(next, None, Default::default())
        .unwrap();
    let sequence = writer.sequence.get();
    let changed = ConcreteStateIdentity {
        state_root: [0x44; 32],
        ..genesis
    };
    writer
        .db
        .put(DESCRIPTOR_KEY, encode_descriptor(changed))
        .unwrap();
    assert!(
        writer
            .prepare_observer_phase(next, Some(&mut base), Default::default())
            .is_err()
    );
    assert_eq!(sequence, writer.sequence.get());
    writer
        .db
        .put(DESCRIPTOR_KEY, encode_descriptor(genesis))
        .unwrap();
    let mut base = writer
        .prepare_observer_phase(next, Some(&mut base), Default::default())
        .unwrap();
    writer.invalidate_preparations().unwrap();
    let sequence = writer.sequence.get();
    assert!(
        writer
            .prepare_observer_phase(next, Some(&mut base), Default::default())
            .is_err()
    );
    assert_eq!(sequence, writer.sequence.get());
}

#[test]
fn proof_borrows_only_the_current_phase_value() {
    let database = TestDb::new();
    let identity = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: empty_trie_root(),
    };
    let writer = ConcreteStateWriter::open(&database.path, identity).unwrap();
    let prefix = [3; 32];
    let key = LookupKey {
        column: "3",
        key: versioned_key(prefix, identity.period).to_vec().into(),
    };
    for value in [vec![3, 2, 1], Vec::new()] {
        let rows = BTreeMap::from([(key.clone(), value.clone())]);
        let store = PreparedTrieStore {
            writer: &writer,
            durable_accounts: None,
            prepared: None,
            phase_rows: Some(&rows),
            identity,
            node_column: "2",
            value_column: "3",
            address: None,
        };
        let version = versioned_key(prefix, identity.period);
        let bytes = store.proof_value("3", &version).unwrap().unwrap();
        assert!(matches!(bytes, std::borrow::Cow::Borrowed(_)));
        assert_eq!(bytes.as_ref(), value);
        assert!(store.proof_value("5", &version).is_err());
        assert!(
            store
                .proof_value(
                    "3",
                    &versioned_key(prefix, identity.period.checked_next().unwrap())
                )
                .is_err()
        );
    }
}
