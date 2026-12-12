use std::path::PathBuf;
use std::sync::Arc;

use num_bigint::BigUint;
use rlp::RlpStream;
use rustaxa_types::FinalChainNonce;
use rustaxa_types::codec::rlp::concrete_lifecycle::{
    concrete_storage_slot_catalog_hash, encode_concrete_execution_marker,
};
use rustaxa_types::concrete_state::{ConcreteAccount, ConcreteAccountBalance, ConcreteStorageKey};

use super::*;
use crate::{ConcreteAccountMutation, ConcreteStorageMutation};

struct TestPath(PathBuf);

impl TestPath {
    fn new() -> Self {
        let path = crate::test_paths::new_path("concrete-lifecycle");
        Self(path)
    }
}

impl Drop for TestPath {
    fn drop(&mut self) {
        if self.0.exists() {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
}

type ColumnRows = Vec<(String, Vec<(Vec<u8>, Vec<u8>)>)>;

fn transition_test_rows(owner: &ConcreteStateLifecycle) -> ColumnRows {
    let mut columns = DB::list_cf(&rocksdb::Options::default(), owner.writer.path()).unwrap();
    columns.sort();
    columns
        .into_iter()
        .map(|name| {
            let cf = owner.writer.db.cf_handle(&name).unwrap();
            let rows = owner
                .writer
                .db
                .iterator_cf(&cf, rocksdb::IteratorMode::Start)
                .map(|row| {
                    let (key, value) = row.unwrap();
                    (key.to_vec(), value.to_vec())
                })
                .collect();
            (name, rows)
        })
        .collect()
}

fn transition_test_wal(owner: &ConcreteStateLifecycle) -> BTreeMap<std::ffi::OsString, Vec<u8>> {
    std::fs::read_dir(owner.writer.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "log"))
        .map(|path| {
            (
                path.file_name().unwrap().to_owned(),
                std::fs::read(&path).unwrap(),
            )
        })
        .collect()
}

fn transition_test_seal(
    owner: &ConcreteStateLifecycle,
    marker_rlp: &[u8],
) -> PreparedConcreteTransition {
    let mut builder = owner.begin_transition(1.into()).unwrap();
    builder
        .apply_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    builder.seal(marker_rlp).unwrap()
}

fn ordered_fixture() -> serde_json::Value {
    serde_json::from_str(include_str!("../../../tests/fixtures/ordered_overlay.json")).unwrap()
}

fn prepared_columns(prepared: &PreparedConcreteState) -> serde_json::Value {
    let mut columns = serde_json::Map::new();
    for name in ["code", "main_nodes", "accounts", "storage_nodes", "slots"] {
        columns.insert(
            name.to_owned(),
            serde_json::Value::Object(Default::default()),
        );
    }
    for (row, value) in &prepared.rows {
        let (name, key) = match row.column {
            "1" => ("code", row.key.as_slice()),
            "2" => ("main_nodes", row.key.as_slice()),
            "3" => {
                assert_eq!(row.key.len(), 40);
                assert_eq!(
                    row.key[32..],
                    prepared.next_identity().period.as_u64().to_be_bytes()
                );
                ("accounts", &row.key[..32])
            }
            "4" => ("storage_nodes", row.key.as_slice()),
            "5" => {
                assert_eq!(row.key.len(), 40);
                assert_eq!(
                    row.key[32..],
                    prepared.next_identity().period.as_u64().to_be_bytes()
                );
                ("slots", &row.key[..32])
            }
            column => panic!("unexpected prepared column {column}"),
        };
        columns[name].as_object_mut().unwrap().insert(
            hex::encode(key),
            serde_json::Value::String(hex::encode(value)),
        );
    }
    serde_json::Value::Object(columns)
}

fn marker(
    observed: &ConcreteLifecycleObservation,
    seed: u8,
) -> (FinalChainConcreteExecutionMarker, Vec<u8>) {
    let marker = FinalChainConcreteExecutionMarker {
        identity: observed.identity,
        generation: observed.generation + 1,
        plan_hash: [seed; 32],
        period: observed.committed.period.as_u64() + 1,
        prior_state: lifecycle_state(observed.committed),
        transactions_hash: [seed.wrapping_add(1); 32],
        rewards_hash: [seed.wrapping_add(2); 32],
    };
    let rlp = encode_concrete_execution_marker(&marker);
    (marker, rlp)
}

fn staged_empty_lifecycle(
    path: &TestPath,
    chain_id: [u8; 32],
    marker_seed: u8,
) -> ConcreteStateLifecycle {
    let mut lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        chain_id,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let observed = lifecycle.observation().unwrap();
    let (_, marker_rlp) = marker(&observed, marker_seed);
    lifecycle.stage_execution(&marker_rlp).unwrap();
    lifecycle
}

fn approval(
    marker: &FinalChainConcreteExecutionMarker,
    marker_rlp: &[u8],
    committed: ConcreteStateIdentity,
    catalog: &[ConcreteStorageSlot],
) -> ConcreteCommitApproval {
    let catalog_rlp = encode_concrete_storage_catalog(catalog.iter().copied());
    let catalog_hash = concrete_storage_slot_catalog_hash(catalog.iter().copied());
    let projection_hash = concrete_state_bytes_digest(b"ordered observer projection");
    let provenance = FinalChainConcreteStateProvenance {
        identity: marker.identity,
        generation: marker.generation,
        plan_hash: marker.plan_hash,
        committed_state: lifecycle_state(committed),
        transactions_hash: marker.transactions_hash,
        rewards_hash: marker.rewards_hash,
        projection_hash,
        catalog_hash,
    };
    ConcreteCommitApproval {
        marker_rlp: marker_rlp.to_vec(),
        provenance_rlp: encode_concrete_state_provenance(&provenance),
        catalog_rlp,
        projection_hash,
        catalog_hash,
    }
}

fn address(last: u8) -> [u8; 20] {
    let mut address = [0; 20];
    address[19] = last;
    address
}

fn storage_key(last: u8) -> rustaxa_types::concrete_state::ConcreteStorageKey {
    let mut key = [0; 32];
    key[31] = last;
    rustaxa_types::concrete_state::ConcreteStorageKey(key)
}

fn hex_hash(value: &str) -> [u8; 32] {
    hex::decode(value).unwrap().try_into().unwrap()
}

fn account(nonce: u64, balance: u64) -> ConcreteAccountRecord {
    let mut stream = RlpStream::new_list(5);
    stream.append(&nonce);
    stream.append(&balance);
    stream.append_empty_data();
    stream.append_empty_data();
    stream.append(&0_u64);
    ConcreteAccountRecord {
        account: ConcreteAccount {
            nonce: FinalChainNonce::from_u64(nonce),
            balance: ConcreteAccountBalance::new(BigUint::from(balance)),
            storage_root: None,
            code_hash: None,
            code_size: 0,
        },
        physical_rlp: stream.out().to_vec(),
    }
}

fn mutate_default(path: &Path, key: &[u8], value: Option<&[u8]>) {
    let mut options = Options::default();
    options.create_if_missing(false);
    options.create_missing_column_families(false);
    let columns = DB::list_cf(&options, path).unwrap();
    let descriptors = columns
        .iter()
        .map(|name| ColumnFamilyDescriptor::new(name, Options::default()));
    let db = DB::open_cf_descriptors(&options, path, descriptors).unwrap();
    match value {
        Some(value) => db.put(key, value).unwrap(),
        None => db.delete(key).unwrap(),
    }
}

mod handoff;

mod detached;

mod borrowed_probe;

mod initialization;
mod latest_views;
mod reanchor;

mod atomic_commit;

mod observer;

mod receipts;

mod retained_accounts;

mod retained_storage;

mod application;

#[cfg(feature = "production_integration_test")]
mod publication_recovery;

mod projection_replay;

#[test]
fn borrowed_observation_shares_the_catalog_and_preserves_the_owned_snapshot() {
    let path = TestPath::new();
    let mut lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        [4; 32],
        Default::default(),
        vec![ConcreteStorageSlot {
            address: [3; 20],
            key: [5; 32],
        }],
    )
    .unwrap();
    let snapshot = lifecycle.observation().unwrap();
    let view = lifecycle.borrow_observation().unwrap();
    assert!(std::ptr::eq(
        view.catalog_rlp.0,
        lifecycle.catalog_rlp.as_slice()
    ));
    assert!(std::ptr::eq(
        view.provenance_rlp,
        lifecycle.provenance_rlp.as_slice()
    ));
    assert_eq!(view.catalog_rlp.0, snapshot.catalog_rlp);
    assert_eq!(view.provenance_rlp, snapshot.provenance_rlp);
    assert_eq!(view.committed, snapshot.committed);
    assert!(view.pending_marker_rlp.is_empty());
    lifecycle.pending_rlp.push(1);
    assert_eq!(
        lifecycle.borrow_observation().unwrap().pending_marker_rlp,
        &[1]
    );
    assert!(snapshot.pending_marker_rlp.is_empty());
}

#[test]
fn catalog_equality_checks_length_and_contents() {
    let bytes = [1, 2, 3];
    let copy = bytes.to_vec();
    let catalog = CatalogBytes(&bytes);
    assert!(catalog == CatalogBytes(&copy));
    assert!(catalog != CatalogBytes(&bytes[..2]));
    assert!(catalog != CatalogBytes(&[1, 2, 4]));
}
