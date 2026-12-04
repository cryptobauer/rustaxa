use super::super::{StoredUndelegationCounter, encode_dpos_snapshot_rlp};
use super::*;
use ethereum_types::{H256, U256};
use rustaxa_storage::{Config, Storage};
use rustaxa_types::codec::rlp::final_chain::StoredBlockHeaderRlpOwned;
use rustaxa_types::{
    DposTokenAmount, FinalChainGas, FinalChainLogBloom, FinalChainRewardsConfig, GenesisDposConfig,
    GenesisValidator, GenesisValidatorMetadata,
};
use std::path::PathBuf;

const VALIDATOR: [u8; 20] = [0x11; 20];
const MAX_SOURCE: usize = 1024 * 1024;

struct Fixture {
    owner: Option<FinalChain>,
    storage: Option<Arc<Storage>>,
    config: Config,
    root: PathBuf,
}

impl Fixture {
    fn new(delay: u64, require_complete: bool) -> Self {
        let path = crate::test_paths::new_path("native_predecessor");
        let mut config = Config::new(path.clone());
        config.db_write_buffer_size = 2 * 1024 * 1024;
        config.max_total_wal_size = 32 * 1024 * 1024;
        config.max_open_files = 32;
        let storage = Arc::new(Storage::new(config.clone()).unwrap());
        let amount = |value| DposTokenAmount::from(U256::from(value));
        let dpos = GenesisDposConfig {
            eligibility_balance_threshold: amount(1_u64),
            vote_eligibility_balance_step: amount(1_u64),
            validator_maximum_stake: amount(1000_u64),
            minimum_deposit: amount(1_u64),
            delegation_delay: delay,
            ..Default::default()
        };
        let rewards = if require_complete {
            FinalChainRewardsConfig {
                magnolia_period: FinalChainBlockNumber::MAX,
                cornus_period: FinalChainBlockNumber::MAX,
                ..Default::default()
            }
        } else {
            FinalChainRewardsConfig::default()
        };
        let validator = GenesisValidator {
            address: VALIDATOR,
            vrf_key: [0x22; 32],
            total_stake: vec![10],
            delegations: vec![(VALIDATOR, vec![10])],
            metadata: GenesisValidatorMetadata {
                owner: VALIDATOR,
                ..Default::default()
            },
        };
        let owner = FinalChain::new_with_rewards_config(
            Arc::clone(&storage),
            FinalChainGas::new(1_000_000),
            0,
            vec![],
            vec![validator],
            dpos,
            rewards,
        )
        .unwrap();
        Self {
            owner: Some(owner),
            storage: Some(storage),
            config,
            root: path,
        }
    }

    fn owner(&self) -> &FinalChain {
        self.owner.as_ref().unwrap()
    }

    fn storage(&self) -> &Storage {
        self.storage.as_ref().unwrap()
    }

    fn snapshot(&self, tag: u8) -> DposSnapshot {
        let mut state = self
            .owner()
            .dpos_snapshots
            .lock()
            .unwrap()
            .get(&FinalChainBlockNumber::GENESIS)
            .unwrap()
            .clone();
        state.slashing_jail_blocks.insert(VALIDATOR, u64::from(tag));
        state.slashing_jailed_validators = vec![VALIDATOR];
        state.slashing_double_voting_proofs.insert([tag; 32]);
        state
    }

    fn records(&self, pending: u64, current_tag: u8, delayed_tag: u8) -> Seed {
        let parent = pending.checked_sub(1).unwrap();
        let delayed = parent.saturating_sub(self.owner().dpos_delegation_delay);
        let current_native = encode_dpos_snapshot_rlp(&self.snapshot(current_tag)).unwrap();
        let current_header = header(current_tag);
        let (delayed_header, delayed_native) = if delayed == parent {
            (current_header.clone(), current_native.clone())
        } else {
            (
                header(delayed_tag),
                encode_dpos_snapshot_rlp(&self.snapshot(delayed_tag)).unwrap(),
            )
        };
        Seed {
            parent,
            delayed,
            current_header,
            current_native,
            delayed_header,
            delayed_native,
            pairing: pairing(current_tag),
        }
    }

    fn capture(&self, pending: u64, bytes: usize) -> Result<NativePredecessorCapture<'_>> {
        self.owner().capture_native_predecessor(
            FinalChainBlockNumber::new(pending),
            NativePredecessorLimits {
                max_retained_source_bytes: bytes,
            },
        )
    }
}

#[derive(Clone)]
struct Seed {
    parent: u64,
    delayed: u64,
    current_header: Vec<u8>,
    current_native: Vec<u8>,
    delayed_header: Vec<u8>,
    delayed_native: Vec<u8>,
    pairing: Vec<u8>,
}

impl Seed {
    fn bytes(&self) -> usize {
        8 + self.pairing.len()
            + self.current_header.len()
            + self.current_native.len()
            + if self.delayed == self.parent {
                0
            } else {
                self.delayed_header.len() + self.delayed_native.len()
            }
    }
}

fn dpos_key(period: u64) -> Vec<u8> {
    [b"rustaxa:dpos_snapshot:".as_slice(), &period.to_le_bytes()].concat()
}

fn write(store: &Storage, entries: Vec<(Column, Vec<u8>, Option<Vec<u8>>)>) {
    let mut batch = store.create_write_batch();
    for (column, key, value) in entries {
        match value {
            Some(value) => store
                .batch_put_raw(&mut batch, column, &key, &value)
                .unwrap(),
            None => store.batch_delete_raw(&mut batch, column, &key).unwrap(),
        }
    }
    store.commit_write_batch_with_sync(batch, false).unwrap();
}

fn install(store: &Storage, seed: &Seed) {
    let mut entries = vec![
        (
            Column::FinalChainMeta,
            FinalChain::DB_META_LAST_NUMBER.to_le_bytes().to_vec(),
            Some(seed.parent.to_le_bytes().to_vec()),
        ),
        (
            Column::FinalChainMeta,
            b"rustaxa:concrete_state_pairing:v1".to_vec(),
            Some(seed.pairing.clone()),
        ),
        (
            Column::FinalChainBlkByNumber,
            seed.parent.to_le_bytes().to_vec(),
            Some(seed.current_header.clone()),
        ),
        (
            Column::FinalChainMeta,
            dpos_key(seed.parent),
            Some(seed.current_native.clone()),
        ),
    ];
    if seed.delayed != seed.parent {
        entries.push((
            Column::FinalChainBlkByNumber,
            seed.delayed.to_le_bytes().to_vec(),
            Some(seed.delayed_header.clone()),
        ));
        entries.push((
            Column::FinalChainMeta,
            dpos_key(seed.delayed),
            Some(seed.delayed_native.clone()),
        ));
    }
    write(store, entries);
}

fn header(tag: u8) -> Vec<u8> {
    StoredBlockHeaderRlpOwned::from(&StoredFinalChainBlockHeader {
        parent_hash: H256::repeat_byte(tag),
        state_root: H256::repeat_byte(tag.wrapping_add(1)),
        transactions_root: H256::repeat_byte(tag.wrapping_add(2)),
        receipts_root: H256::repeat_byte(tag.wrapping_add(3)),
        log_bloom: FinalChainLogBloom::ZERO,
        gas_used: FinalChainGas::ZERO,
        total_reward: DposTokenAmount::zero(),
    })
    .into_vec()
}

fn pairing(tag: u8) -> Vec<u8> {
    let mut out = RlpStream::new_list(4);
    out.append(&1_u32)
        .append(&[tag; 32].as_slice())
        .append(&[0x33; 32].as_slice())
        .append(&[0x44; 32].as_slice());
    out.out().to_vec()
}

fn ready(result: Result<NativePredecessorCapture<'_>>) -> PreparedNativePredecessor<'_> {
    match result {
        Ok(NativePredecessorCapture::Ready(value)) => value,
        Ok(NativePredecessorCapture::Unavailable(reason)) => {
            panic!("capture unavailable: {reason:?}")
        }
        Err(error) => panic!("capture error: {error:#}"),
    }
}

fn unavailable(result: Result<NativePredecessorCapture<'_>>) -> NativePredecessorUnavailable {
    match result {
        Ok(NativePredecessorCapture::Unavailable(reason)) => reason,
        Ok(NativePredecessorCapture::Ready(_)) => panic!("unexpected ready capture"),
        Err(error) => panic!("unexpected local error: {error:#}"),
    }
}

type ColumnRows = (String, Vec<(Vec<u8>, Vec<u8>)>);

fn rows(store: &Storage) -> Vec<ColumnRows> {
    Column::all()
        .iter()
        .map(|column| {
            (
                column.name().to_owned(),
                store
                    .iter(*column)
                    .map(|entry| {
                        let (key, value) = entry.unwrap();
                        (key.to_vec(), value.to_vec())
                    })
                    .collect(),
            )
        })
        .collect()
}

fn replace_fields(raw: &[u8], count: usize, replacements: &[(usize, Vec<u8>)]) -> Vec<u8> {
    let list = Rlp::new(raw);
    let mut out = RlpStream::new_list(count);
    for index in 0..count {
        if let Some((_, bytes)) = replacements.iter().find(|(field, _)| *field == index) {
            out.append_raw(bytes, 1);
        } else {
            out.append_raw(list.at(index).unwrap().as_raw(), 1);
        }
    }
    out.out().to_vec()
}

fn legacy_five(raw: &[u8]) -> Vec<u8> {
    let list = Rlp::new(raw);
    let mut out = RlpStream::new_list(5);
    for index in [0, 1, 2, 4, 5] {
        out.append_raw(list.at(index).unwrap().as_raw(), 1);
    }
    out.out().to_vec()
}

fn assert_seed(value: &PreparedNativePredecessor<'_>, seed: &Seed) {
    assert_eq!(value.head_raw, seed.parent.to_le_bytes());
    assert_eq!(value.current.period.as_u64(), seed.parent);
    assert_eq!(value.delayed.period.as_u64(), seed.delayed);
    assert_eq!(value.current.header_raw, seed.current_header);
    assert_eq!(value.delayed.header_raw, seed.delayed_header);
    assert_eq!(value.current.native_raw, seed.current_native);
    assert_eq!(value.delayed.native_raw, seed.delayed_native);
    assert_eq!(
        *value.current.checkpoint().unwrap(),
        decode_dpos_snapshot_rlp(&seed.current_native).unwrap()
    );
    assert_eq!(
        *value.delayed.checkpoint().unwrap(),
        decode_dpos_snapshot_rlp(&seed.delayed_native).unwrap()
    );
    assert_eq!(value.pairing_raw, seed.pairing);
    assert_eq!(value.retained_source_bytes, seed.bytes());
}

mod capture;
mod faults;
mod transition;
