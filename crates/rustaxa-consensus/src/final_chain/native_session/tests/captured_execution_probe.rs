use super::*;
use crate::final_chain::native_predecessor::{
    NativePredecessorCapture, NativePredecessorLimits, NativePredecessorUnavailable,
    PreparedNativePredecessor,
};
use rocksdb::{ColumnFamilyDescriptor, DB, IteratorMode, Options};
use rustaxa_storage::{
    Column, ConcreteAccountMutation, ConcreteCheckpointReaders, ConcreteCommitApproval,
    ConcreteStateLifecycle, ConcreteStateMutationBatch, ConcreteStorageMutation,
};
use rustaxa_types::StoredFinalChainBlockHeader;
use rustaxa_types::codec::rlp::concrete_lifecycle::{
    concrete_storage_slot_catalog_hash, encode_concrete_execution_marker,
    encode_concrete_state_provenance,
};
use rustaxa_types::codec::rlp::final_chain::{StoredBlockHeaderRlp, StoredBlockHeaderRlpOwned};
use rustaxa_types::concrete_lifecycle::{
    ConcreteStorageSlot, FinalChainConcreteExecutionMarker, FinalChainConcreteState,
    FinalChainConcreteStateProvenance,
};
use rustaxa_types::concrete_state::{
    ConcreteAccount, ConcreteAccountBalance, ConcreteAccountRecord, ConcreteStateIdentity,
};
use rustaxa_types::evm_correction::CorrectionStage;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

const EPOCH: u64 = 91;
const REQUEST: [u8; 32] = [0x39; 32];

struct Fixture {
    chain: Option<FinalChain>,
    reader: Option<Arc<ConcreteCheckpointReaders>>,
    concrete: Option<ConcreteStateLifecycle>,
    app: Option<Arc<Storage>>,
    config: Config,
    concrete_path: PathBuf,
    chain_id: [u8; 32],
    delayed: ConcreteStateIdentity,
    native_snapshot: DposSnapshot,
}

impl Fixture {
    fn raw(&self) -> RawState {
        RawState::from_snapshot(&self.native_snapshot, BTreeMap::new())
    }

    fn chain(&self) -> &FinalChain {
        self.chain.as_ref().unwrap()
    }

    fn reader(&self) -> Arc<ConcreteCheckpointReaders> {
        Arc::clone(self.reader.as_ref().unwrap())
    }

    fn capture(&self) -> PreparedNativePredecessor<'_> {
        match self
            .chain()
            .capture_native_predecessor(
                self.chain()
                    .last_block_number_typed()
                    .unwrap()
                    .checked_next()
                    .unwrap(),
                NativePredecessorLimits {
                    max_retained_source_bytes: 1024 * 1024,
                },
            )
            .unwrap()
        {
            NativePredecessorCapture::Ready(value) => value,
            NativePredecessorCapture::Unavailable(reason) => {
                panic!("capture unavailable: {reason:?}")
            }
        }
    }

    fn probe(&self) -> FinalChainNativeExecutionProbe<'_> {
        self.capture()
            .into_execution_probe(REQUEST, EPOCH, 1, self.reader())
            .unwrap()
    }

    fn request(&self, sequence: u64) -> FinalChainNativeRequest {
        simulation_request(
            self.chain()
                .last_block_number_typed()
                .unwrap()
                .checked_next()
                .unwrap(),
            sequence,
            address_word_input(DPOS_GET_VALIDATOR_ELIGIBLE_VOTES_SELECTOR, VALIDATOR),
            DPOS_DEFAULT_METHOD_GAS,
        )
    }

    fn malformed(&self, gas: u64) -> FinalChainNativeRequest {
        let mut input = rlp::RlpStream::new_list(3);
        input
            .append(&vec![1; 32])
            .append(&vec![0xf8])
            .append(&vec![0; 65]);
        let vote = input.out().to_vec();
        let mut request = self.request(0);
        request.contract = SLASHING_CONTRACT_ADDRESS;
        request.state_address = SLASHING_CONTRACT_ADDRESS;
        request.input = crate::slashing::commit_double_voting_proof_call_data(&vote, &vote);
        request.supplied_gas = gas.into();
        request
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.reader.take();
        self.chain.take();
        self.concrete.take();
        self.app.take();
    }
}

fn request(
    sequence: u64,
    caller: [u8; 20],
    commission: u16,
    supplied_gas: u64,
) -> FinalChainNativeRequest {
    let mut request = super::request(sequence, caller, commission, supplied_gas);
    request.depth = 0;
    request
}

fn marker(owner: &ConcreteStateLifecycle) -> FinalChainConcreteExecutionMarker {
    let observed = owner.observation().unwrap();
    FinalChainConcreteExecutionMarker {
        identity: observed.identity,
        generation: observed.generation + 1,
        plan_hash: [0x61; 32],
        period: observed.committed.period.as_u64() + 1,
        prior_state: FinalChainConcreteState {
            period: observed.committed.period.as_u64(),
            root: observed.committed.state_root,
        },
        transactions_hash: [0x62; 32],
        rewards_hash: [0x63; 32],
    }
}

fn commit_empty(
    mut owner: ConcreteStateLifecycle,
    path: &Path,
    chain_id: [u8; 32],
) -> ConcreteStateLifecycle {
    let marker = marker(&owner);
    let encoded = encode_concrete_execution_marker(&marker);
    owner.stage_execution(&encoded).unwrap();
    let prepared = owner
        .prepare(marker.period.into(), ConcreteStateMutationBatch::default())
        .unwrap();
    let observed = owner.observation().unwrap();
    let catalog = observed.catalog_rlp;
    let catalog_hash = concrete_storage_slot_catalog_hash(
        rustaxa_types::codec::rlp::concrete_lifecycle::decode_concrete_storage_catalog(&catalog)
            .unwrap()
            .into_iter(),
    );
    let projection_hash = [0x64; 32];
    let provenance = FinalChainConcreteStateProvenance {
        identity: marker.identity,
        generation: marker.generation,
        plan_hash: marker.plan_hash,
        committed_state: FinalChainConcreteState {
            period: marker.period,
            root: marker.prior_state.root,
        },
        transactions_hash: marker.transactions_hash,
        rewards_hash: marker.rewards_hash,
        projection_hash,
        catalog_hash,
    };
    let committed = owner
        .commit_approved(
            prepared,
            ConcreteCommitApproval {
                marker_rlp: encoded,
                provenance_rlp: encode_concrete_state_provenance(&provenance),
                catalog_rlp: catalog,
                projection_hash,
                catalog_hash,
            },
        )
        .unwrap();
    ConcreteStateLifecycle::open(path, chain_id, committed.committed).unwrap()
}

mod fixture;
use fixture::{with_fixture, with_fixture_config};

fn native_key(period: u64) -> Vec<u8> {
    [b"rustaxa:dpos_snapshot:".as_slice(), &period.to_le_bytes()].concat()
}

fn stored_header(chain: &FinalChain, period: u64) -> StoredFinalChainBlockHeader {
    let raw = chain
        .storage
        .final_chain()
        .block_header_raw(period)
        .unwrap()
        .unwrap();
    StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&raw)).unwrap()
}

fn put(app: &Storage, column: Column, key: Vec<u8>, value: Vec<u8>) {
    let mut batch = app.create_write_batch();
    app.batch_put_raw(&mut batch, column, &key, &value).unwrap();
    app.commit_write_batch_with_sync(batch, false).unwrap();
}

fn run(
    probe: &mut FinalChainNativeExecutionProbe<'_>,
    request: &FinalChainNativeRequest,
    raw: &RawState,
) -> FinalChainNativeInvocationResult {
    let quote = probe.prepare(request, raw).unwrap();
    probe.invoke(request, quote, raw).unwrap()
}

type LogicalRows = Vec<(String, Vec<(Vec<u8>, Vec<u8>)>)>;

fn contents(path: &Path) -> LogicalRows {
    let options = Options::default();
    let mut names = DB::list_cf(&options, path).unwrap();
    names.sort();
    let descriptors = names.iter().map(|name| match Column::from_name(name) {
        Ok(column) => column.descriptor(&options),
        Err(_) => ColumnFamilyDescriptor::new(name, options.clone()),
    });
    let db = DB::open_cf_descriptors_read_only(&options, path, descriptors, false).unwrap();
    let snapshot = db.snapshot();
    let mut bytes = 0;
    names
        .into_iter()
        .map(|name| {
            let handle = db.cf_handle(&name).unwrap();
            let rows = snapshot
                .iterator_cf(&handle, IteratorMode::Start)
                .map(|row| {
                    let (key, value) = row.unwrap();
                    bytes += key.len() + value.len();
                    assert!(bytes <= 16 * 1024 * 1024);
                    (key.to_vec(), value.to_vec())
                })
                .collect();
            (name, rows)
        })
        .collect()
}

fn advance_fixture(fixture: &mut Fixture) {
    fixture.reader.take();
    let chain = fixture.chain.as_ref().unwrap();
    let parent = chain.last_block_number_typed().unwrap();
    let period = parent.checked_next().unwrap();
    let mut state = chain.dpos_snapshot_at_finalized_block(parent).unwrap();
    let concrete = commit_empty(
        fixture.concrete.take().unwrap(),
        &fixture.concrete_path,
        fixture.chain_id,
    );
    let current = concrete.prior_reader().identity();
    let mut header = stored_header(chain, parent.as_u64());
    header.state_root = H256(current.state_root);
    chain
        .advance_reward_reference_graph_block(&mut state, period)
        .unwrap();
    let app = fixture.app.as_ref().unwrap();
    put(
        app,
        Column::FinalChainBlkByNumber,
        period.as_u64().to_le_bytes().to_vec(),
        StoredBlockHeaderRlpOwned::from(&header).into_vec(),
    );
    put(
        app,
        Column::FinalChainMeta,
        native_key(period.as_u64()),
        encode_dpos_snapshot_rlp(&state).unwrap(),
    );
    put(
        app,
        Column::FinalChainMeta,
        FinalChain::DB_META_LAST_NUMBER.to_le_bytes().to_vec(),
        period.as_u64().to_le_bytes().to_vec(),
    );
    *chain.reward_scheduler_runtime.lock().unwrap() =
        reward_scheduler::FinalChainRewardSchedulerRuntime::new(period);
    chain
        .authorize_reward_scheduler_joint_startup(EPOCH, period)
        .unwrap();
    chain.complete_reward_scheduler_recovery(EPOCH).unwrap();
    fixture.native_snapshot = state.clone();
    chain.dpos_snapshots.lock().unwrap().insert(period, state);
    fixture.delayed = ConcreteStateIdentity {
        period: period.saturating_sub_distance(chain.dpos_delegation_delay),
        state_root: current.state_root,
    };
    fixture.reader = Some(Arc::new(
        concrete.open_retained_checkpoint(fixture.delayed).unwrap(),
    ));
    fixture.concrete = Some(concrete);
}

fn legacy_five(raw: &[u8]) -> Vec<u8> {
    let source = rlp::Rlp::new(raw);
    let mut output = rlp::RlpStream::new_list(5);
    for index in [0, 1, 2, 4, 5] {
        output.append_raw(source.at(index).unwrap().as_raw(), 1);
    }
    output.out().to_vec()
}

struct InvariantRead;

impl FinalChainNativeStateRead for InvariantRead {
    fn account(
        &self,
        _: [u8; 20],
    ) -> std::result::Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        Err(FinalChainNativeStateReadError::Invariant(
            "MalformedNestedSlashingProof is only a test message".into(),
        ))
    }

    fn raw_storage(
        &self,
        _: [u8; 20],
        _: &ConcreteStorageKey,
    ) -> std::result::Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        Err(FinalChainNativeStateReadError::Invariant(
            "MalformedNestedSlashingProof is only a test message".into(),
        ))
    }
}

struct ChangedRead<'a> {
    owner: &'a FinalChain,
    raw: RawState,
    armed: Cell<bool>,
    fail: bool,
}

impl FinalChainNativeStateRead for ChangedRead<'_> {
    fn account(
        &self,
        address: [u8; 20],
    ) -> std::result::Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        self.raw.account(address)
    }

    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> std::result::Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        if self.armed.replace(false) {
            let mut header = stored_header(self.owner, 1);
            header.state_root = H256::repeat_byte(0xed);
            put(
                &self.owner.storage,
                Column::FinalChainBlkByNumber,
                1_u64.to_le_bytes().to_vec(),
                StoredBlockHeaderRlpOwned::from(&header).into_vec(),
            );
            if self.fail {
                return Err(FinalChainNativeStateReadError::Invariant(
                    "test invocation read failed".into(),
                ));
            }
        }
        self.raw.raw_storage(address, key)
    }
}

fn sst_files(path: &Path) -> Vec<(String, u64, std::time::SystemTime)> {
    let mut files = std::fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().extension().is_some_and(|value| value == "sst"))
        .map(|entry| {
            let meta = entry.metadata().unwrap();
            (
                entry.file_name().into_string().unwrap(),
                meta.len(),
                meta.modified().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    files.sort();
    files
}

mod checkpoint;
mod effects;
mod historical;
mod pending;
mod slashing;

#[test]
fn imported_accounts_use_the_requested_header_without_account_checkpoints() {
    with_fixture(1, 2, None, |fixture| {
        let source = fixture.concrete.as_ref().unwrap().reader_source();
        let chain = fixture
            .chain
            .take()
            .unwrap()
            .with_imported_state(source)
            .unwrap();
        chain.account_snapshots.lock().unwrap().clear();

        let current = chain.account(DPOS_CONTRACT_ADDRESS).unwrap().unwrap();
        assert!(!current.balance.is_zero());
        assert_eq!(
            chain
                .account_at_block(1.into(), DPOS_CONTRACT_ADDRESS)
                .unwrap(),
            Some(current)
        );
        assert_eq!(chain.account([0x5d; 20]).unwrap(), None);

        let mut header = stored_header(&chain, 1);
        header.state_root = H256([0xd1; 32]);
        put(
            &chain.storage,
            Column::FinalChainBlkByNumber,
            1_u64.to_le_bytes().to_vec(),
            StoredBlockHeaderRlpOwned::from(&header).into_vec(),
        );
        assert!(
            chain
                .account_at_block(1.into(), DPOS_CONTRACT_ADDRESS)
                .is_err()
        );
    });
}
