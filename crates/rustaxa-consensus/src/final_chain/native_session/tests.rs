use super::*;
use k256::ecdsa::signature::hazmat::PrehashSigner;
mod captured_execution_probe;
mod commission_lifecycle;
mod owned_delayed_real_fixture;
mod validator_info_reference_tests;

mod escrow_transfer_reference_tests;
use ethereum_types::{H160, H256};
use rustaxa_storage::Config;
use rustaxa_types::GenesisValidatorMetadata;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;

pub(super) fn hex_decode(value: &str) -> Vec<u8> {
    let (pairs, remainder) = value.as_bytes().as_chunks::<2>();
    assert!(remainder.is_empty(), "fixture hex has an odd length");
    pairs
        .iter()
        .map(|pair| {
            u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16)
                .expect("fixture contains hexadecimal bytes")
        })
        .collect()
}

const OWNER: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xbb,
];
const WRONG_OWNER: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xaa,
];
const VALIDATOR: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x31,
];
const VALIDATOR_KEY: [u8; 32] = [
    0x4e, 0xc8, 0xe9, 0x87, 0xae, 0x8c, 0x32, 0xd5, 0xe6, 0xa9, 0x3d, 0x7f, 0x1a, 0x07, 0xe4, 0x06,
    0x8c, 0xaa, 0x26, 0x97, 0xc4, 0xe2, 0x6d, 0x84, 0x44, 0xfd, 0x89, 0x96, 0x5b, 0xf0, 0x66, 0x0a,
];
const LEGACY_VALIDATOR_100: [u8; 7] = [0xc6, 0x82, 0x27, 0x10, 0x64, 0x80, 0x80];
const EXTENDED_VALIDATOR_200: [u8; 10] =
    [0xc9, 0xc7, 0x82, 0x27, 0x10, 0x81, 0xc8, 0x01, 0x80, 0x80];
const LEGACY_VALIDATOR_200: [u8; 8] = [0xc7, 0x82, 0x27, 0x10, 0x81, 0xc8, 0x01, 0x80];

type RawRows = BTreeMap<([u8; 20], [u8; 32]), ConcreteRead<Vec<u8>>>;

#[derive(Default)]
struct RawState {
    rows: RefCell<RawRows>,
    accounts: BTreeMap<[u8; 20], FinalChainNativeAccount>,
    reads: Cell<usize>,
    read_keys: RefCell<Vec<ConcreteStorageKey>>,
    account_reads: Cell<usize>,
    fail_reads: bool,
}

impl RawState {
    fn fixture() -> Self {
        let state = Self::default();
        state.set(
            DPOS_CONTRACT_ADDRESS,
            VALIDATOR_KEY,
            ConcreteRead::Present(LEGACY_VALIDATOR_100.to_vec()),
        );
        state.set(
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[0, 3], &VALIDATOR]),
            ConcreteRead::Present(OWNER.to_vec()),
        );
        state
    }

    fn erroring() -> Self {
        Self {
            fail_reads: true,
            ..Self::default()
        }
    }

    fn reward_fixture(total_vote_count: u64, amount_delegated: U256) -> Self {
        let state = Self {
            accounts: BTreeMap::from([(
                DPOS_CONTRACT_ADDRESS,
                FinalChainNativeAccount {
                    exists: true,
                    nonce: FinalChainNonce::zero(),
                    balance: (BigInt::from(1_u8) << 300_usize) + BigInt::from(10_000_u64),
                },
            )]),
            ..Self::default()
        };
        state.set(
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[0, 2], &VALIDATOR]),
            ConcreteRead::Present(vec![0xc2, 0x80, 0x80]),
        );
        state.set(
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[4]]),
            ConcreteRead::Present(concrete_compact_u64(total_vote_count)),
        );
        state.set(
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[5]]),
            ConcreteRead::Present(concrete_u256_bytes(amount_delegated)),
        );
        state
    }

    fn from_snapshot(
        snapshot: &DposSnapshot,
        accounts: BTreeMap<[u8; 20], FinalChainNativeAccount>,
    ) -> Self {
        let rows = canonical_concrete_precompile_storage(snapshot, true)
            .unwrap()
            .into_iter()
            .map(|(identity, candidates)| {
                let value = candidates
                    .into_iter()
                    .next()
                    .expect("canonical storage has at least one candidate");
                (identity, ConcreteRead::Present(value))
            })
            .collect();
        Self {
            rows: RefCell::new(rows),
            accounts,
            ..Self::default()
        }
    }

    fn set(&self, address: [u8; 20], key: [u8; 32], value: ConcreteRead<Vec<u8>>) {
        self.rows.borrow_mut().insert((address, key), value);
    }

    fn apply(&self, mutation: &FinalChainNativeRawMutation) {
        let value = match &mutation.operation {
            FinalChainNativeRawOperation::Put(value) => {
                ConcreteRead::Present(value.as_bytes().to_vec())
            }
            FinalChainNativeRawOperation::Delete => ConcreteRead::Present(Vec::new()),
        };
        self.set(mutation.address, mutation.key.0, value);
    }
}

impl FinalChainNativeStateRead for RawState {
    fn account(
        &self,
        address: [u8; 20],
    ) -> std::result::Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        self.account_reads.set(self.account_reads.get() + 1);
        self.accounts.get(&address).cloned().ok_or_else(|| {
            FinalChainNativeStateReadError::Invariant(format!(
                "fixture account is unavailable: {address:?}"
            ))
        })
    }

    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> std::result::Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        self.reads.set(self.reads.get() + 1);
        self.read_keys.borrow_mut().push(*key);
        if self.fail_reads {
            return Err(FinalChainNativeStateReadError::Invariant(
                "reader must not run on this path".to_owned(),
            ));
        }
        Ok(self
            .rows
            .borrow()
            .get(&(address, key.0))
            .cloned()
            .unwrap_or(ConcreteRead::Absent))
    }
}

fn temp_db_path(test_name: &str) -> PathBuf {
    crate::test_paths::new_path(&format!("rustaxa-consensus-native-session-{test_name}"))
}

fn with_chain(
    test_name: &str,
    fix_redelegate_block_num: FinalChainBlockNumber,
    test: impl FnOnce(&FinalChain),
) {
    with_chain_config(
        test_name,
        FinalChainRewardsConfig {
            // The oracle base row was created before Magnolia; writes at1 upgrade it.
            magnolia_period: 1.into(),
            cornus_period: FinalChainBlockNumber::GENESIS,
            fix_redelegate_block_num,
            aspen_part_two_period: FinalChainBlockNumber::MAX,
            cacti_period: FinalChainBlockNumber::MAX,
            ..Default::default()
        },
        test,
    );
}

fn with_chain_ficus(
    test_name: &str,
    fix_redelegate_block_num: FinalChainBlockNumber,
    test: impl FnOnce(&FinalChain),
) {
    with_chain_config_and_ficus(
        test_name,
        FinalChainRewardsConfig {
            // The oracle base row was created before Magnolia; writes at1 upgrade it.
            magnolia_period: 1.into(),
            cornus_period: FinalChainBlockNumber::GENESIS,
            fix_redelegate_block_num,
            aspen_part_two_period: FinalChainBlockNumber::MAX,
            cacti_period: FinalChainBlockNumber::MAX,
            ..Default::default()
        },
        FinalChainBlockNumber::GENESIS,
        test,
    );
}

fn with_chain_config(
    test_name: &str,
    rewards_config: FinalChainRewardsConfig,
    test: impl FnOnce(&FinalChain),
) {
    with_chain_config_and_ficus(test_name, rewards_config, FinalChainBlockNumber::MAX, test);
}

fn with_chain_config_and_ficus(
    test_name: &str,
    rewards_config: FinalChainRewardsConfig,
    ficus_activation_period: FinalChainBlockNumber,
    test: impl FnOnce(&FinalChain),
) {
    with_chain_dpos_config(
        test_name,
        rewards_config,
        ficus_activation_period,
        GenesisDposConfig {
            eligibility_balance_threshold: U256::from(1_000).into(),
            vote_eligibility_balance_step: U256::from(1_000).into(),
            validator_maximum_stake: U256::from(30_000).into(),
            commission_change_delta: 0,
            commission_change_frequency: 0,
            ..Default::default()
        },
        test,
    );
}

fn with_chain_dpos_config(
    test_name: &str,
    rewards_config: FinalChainRewardsConfig,
    ficus_activation_period: FinalChainBlockNumber,
    dpos_config: GenesisDposConfig,
    test: impl FnOnce(&FinalChain),
) {
    with_arc_chain_dpos_config(
        test_name,
        rewards_config,
        ficus_activation_period,
        dpos_config,
        |chain| test(&chain),
    );
}

fn with_arc_chain_dpos_config(
    test_name: &str,
    rewards_config: FinalChainRewardsConfig,
    ficus_activation_period: FinalChainBlockNumber,
    dpos_config: GenesisDposConfig,
    test: impl FnOnce(Arc<FinalChain>),
) {
    let path = temp_db_path(test_name);
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = Arc::new(
        FinalChain::new_with_rewards_config_and_ficus_activation(
            storage.clone(),
            1_000_000.into(),
            0,
            crate::FinalChainGenesisAllocation {
                accounts: Vec::new(),
                validators: vec![GenesisValidator {
                    address: VALIDATOR,
                    vrf_key: [0; 32],
                    total_stake: U256::from(10_000).to_big_endian().to_vec(),
                    delegations: vec![(VALIDATOR, U256::from(10_000).to_big_endian().to_vec())],
                    metadata: GenesisValidatorMetadata {
                        owner: OWNER,
                        commission: 100,
                        ..Default::default()
                    },
                }],
            },
            dpos_config,
            rewards_config,
            ficus_activation_period,
        )
        .unwrap(),
    );
    test(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

fn commission_input(validator: [u8; 20], commission: u16) -> Vec<u8> {
    let mut input = Vec::with_capacity(68);
    input.extend_from_slice(&DPOS_SET_COMMISSION_SELECTOR);
    input.extend_from_slice(&[0; 12]);
    input.extend_from_slice(&validator);
    input.extend_from_slice(&[0; 30]);
    input.extend_from_slice(&commission.to_be_bytes());
    input
}

fn address_word_input(selector: [u8; 4], validator: [u8; 20]) -> Vec<u8> {
    let mut input = Vec::with_capacity(36);
    input.extend_from_slice(&selector);
    input.extend_from_slice(&[0; 12]);
    input.extend_from_slice(&validator);
    input
}

fn address_amount_input(selector: [u8; 4], validator: [u8; 20], amount: U256) -> Vec<u8> {
    let mut input = address_word_input(selector, validator);
    input.extend_from_slice(&amount.to_big_endian());
    input
}

fn address_id_input(selector: [u8; 4], validator: [u8; 20], id: u64) -> Vec<u8> {
    let mut input = address_word_input(selector, validator);
    input.extend_from_slice(&U256::from(id).to_big_endian());
    input
}

fn custody_request(
    sequence: u64,
    caller: [u8; 20],
    value: u64,
    input: Vec<u8>,
    gas: u64,
) -> FinalChainNativeRequest {
    FinalChainNativeRequest {
        id: FinalChainNativeInvocationId {
            transaction: FinalChainTransactionPosition::new(sequence as u32),
            sequence,
        },
        period: FinalChainBlockNumber::new(1),
        depth: 1,
        kind: FinalChainNativeCallKind::Call,
        is_static: false,
        caller,
        contract: DPOS_CONTRACT_ADDRESS,
        state_address: DPOS_CONTRACT_ADDRESS,
        value: FinalChainNativeValue::new(BigUint::from(value)),
        input,
        supplied_gas: gas.into(),
    }
}

fn request(
    sequence: u64,
    caller: [u8; 20],
    commission: u16,
    supplied_gas: u64,
) -> FinalChainNativeRequest {
    FinalChainNativeRequest {
        id: FinalChainNativeInvocationId {
            transaction: FinalChainTransactionPosition::new(0),
            sequence,
        },
        period: FinalChainBlockNumber::new(1),
        depth: 1,
        kind: FinalChainNativeCallKind::Call,
        is_static: false,
        caller,
        contract: DPOS_CONTRACT_ADDRESS,
        state_address: DPOS_CONTRACT_ADDRESS,
        value: FinalChainNativeValue::default(),
        input: commission_input(VALIDATOR, commission),
        supplied_gas: supplied_gas.into(),
    }
}

fn completed(result: FinalChainNativeInvocationResult) -> FinalChainNativeOutcome {
    match result {
        FinalChainNativeInvocationResult::Completed(outcome) => outcome,
        FinalChainNativeInvocationResult::InsufficientGas { .. } => {
            panic!("expected completed native result")
        }
    }
}

fn invoke_custody(
    session: &mut FinalChainNativeSession<'_>,
    state: &RawState,
    request: &FinalChainNativeRequest,
) -> FinalChainNativeOutcome {
    let quote = session.prepare(request, state).unwrap();
    completed(session.invoke(request, quote, state).unwrap())
}

fn apply_raw_mutations(state: &RawState, outcome: &FinalChainNativeOutcome) {
    for mutation in &outcome.raw_mutations {
        state.apply(mutation);
    }
}

fn simulation_request(
    period: FinalChainBlockNumber,
    sequence: u64,
    input: Vec<u8>,
    supplied_gas: u64,
) -> FinalChainNativeRequest {
    FinalChainNativeRequest {
        id: FinalChainNativeInvocationId {
            transaction: FinalChainTransactionPosition::new(0),
            sequence,
        },
        period,
        depth: 0,
        kind: FinalChainNativeCallKind::Call,
        is_static: false,
        caller: OWNER,
        contract: DPOS_CONTRACT_ADDRESS,
        state_address: DPOS_CONTRACT_ADDRESS,
        value: FinalChainNativeValue::default(),
        input,
        supplied_gas: supplied_gas.into(),
    }
}

fn owned_test_signed_block(period: u64) -> Vec<u8> {
    let key = k256::ecdsa::SigningKey::from_slice(&[1; 32]).unwrap();
    let fields = |stream: &mut rlp::RlpStream| {
        for n in 10..14 {
            stream.append(&H256::from_low_u64_be(n));
        }
        stream.append(&period);
        stream.append(&period);
        stream.begin_list(0);
    };
    let mut unsigned = rlp::RlpStream::new_list(7);
    fields(&mut unsigned);
    use tiny_keccak::{Hasher, Keccak};
    let mut digest = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&unsigned.out());
    hasher.finalize(&mut digest);
    let (signature, recovery) = key.sign_prehash(&digest).unwrap();
    let mut bytes = signature.to_bytes().to_vec();
    bytes.push(recovery.to_byte());
    let mut signed = rlp::RlpStream::new_list(8);
    fields(&mut signed);
    signed.append(&bytes);
    signed.out().to_vec()
}

fn replay_invocation(chain: &FinalChain, invocation: &FinalChainConcreteInvocation) -> Result<()> {
    let mut snapshot = chain.dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)?;
    chain.advance_reward_reference_graph_block(&mut snapshot, 1.into())?;
    let mut gas_snapshot = snapshot.clone();
    let mut accounts = chain.account_snapshot_map_at_block(FinalChainBlockNumber::GENESIS)?;
    chain.replay_concrete_precompile_invocation(
        1.into(),
        invocation,
        ConcreteNativeReplayState {
            dpos_snapshot: &mut snapshot,
            dpos_gas_snapshot: &mut gas_snapshot,
            accounts: &mut accounts,
            head_block_number: FinalChainBlockNumber::GENESIS,
            dpos_eligibility_read_snapshot: &mut None,
            slashing_validator_snapshot: None,
            slashing_read_snapshot: &mut None,
        },
    )
}

mod slashing_hard_error_tests;

mod admission;
mod commission;
mod concrete_replay;
mod custody_order;
mod fork_custody;
mod historical_simulation;
mod historical_slashing;
mod legacy_layout;
mod pending_delayed;
mod rewards;
mod v1_cleanup;
mod v1_custody;
