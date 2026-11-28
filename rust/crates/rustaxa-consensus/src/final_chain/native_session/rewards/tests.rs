use super::*;
use ethereum_types::H160;
use rustaxa_storage::{Config, Storage};
use rustaxa_types::concrete_state::ConcreteStateIdentity;
use rustaxa_types::{FinalChainAccountBalance, GenesisValidatorMetadata};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::Arc;

const VALIDATOR_ONE: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x31,
];
const DELEGATOR_ONE: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x32,
];
const VALIDATOR_TWO: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x41,
];
const DELEGATOR_TWO: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x42,
];
const ZERO_YIELD_DELEGATOR: [u8; 20] = [
    0x1a, 0x64, 0x2f, 0x0e, 0x3c, 0x3a, 0xf5, 0x45, 0xe7, 0xac, 0xbd, 0x38, 0xb0, 0x72, 0x51, 0xb3,
    0x99, 0x09, 0x14, 0xf1,
];
const MISSING_AUTHOR: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x51,
];
type RewardRows = BTreeMap<([u8; 20], [u8; 32]), ConcreteRead<Vec<u8>>>;

type RewardRead = (([u8; 20], [u8; 32]), ConcreteRead<Vec<u8>>);

#[derive(Default)]
struct RewardState {
    rows: RefCell<RewardRows>,
    account_reads: Cell<usize>,
    raw_reads: RefCell<Vec<RewardRead>>,
    dpos_balance: RefCell<BigInt>,
}

impl RewardState {
    fn from_snapshot(snapshot: &DposSnapshot) -> Self {
        let mut rows: RewardRows = canonical_concrete_precompile_storage(snapshot, true)
            .unwrap()
            .into_iter()
            .map(|(identity, values)| {
                (
                    identity,
                    ConcreteRead::Present(
                        values
                            .into_iter()
                            .next()
                            .expect("canonical reward row has one encoding"),
                    ),
                )
            })
            .collect();
        // The Go genesis fixture has not materialized the three Aspen
        // lifecycle keys. Preserve absence instead of normalizing it to an
        // empty value so the staged expectations remain exact.
        for suffix in [6_u8, 7, 8] {
            rows.remove(&(DPOS_CONTRACT_ADDRESS, concrete_storage_key(&[&[suffix]])));
        }
        Self {
            rows: RefCell::new(rows),
            account_reads: Cell::new(0),
            raw_reads: RefCell::new(Vec::new()),
            dpos_balance: RefCell::new(BigInt::from(3_000_u64)),
        }
    }

    fn apply(&self, mutation: &FinalChainNativeRawMutation) {
        let value = match &mutation.operation {
            FinalChainNativeRawOperation::Put(value) => {
                ConcreteRead::Present(value.as_bytes().to_vec())
            }
            FinalChainNativeRawOperation::Delete => ConcreteRead::Present(Vec::new()),
        };
        self.rows
            .borrow_mut()
            .insert((mutation.address, mutation.key.0), value);
    }

    fn set_dpos_balance(&self, balance: u64) {
        *self.dpos_balance.borrow_mut() = BigInt::from(balance);
    }
}

impl FinalChainNativeStateRead for RewardState {
    fn account(
        &self,
        address: [u8; 20],
    ) -> std::result::Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        self.account_reads.set(self.account_reads.get() + 1);
        if address != DPOS_CONTRACT_ADDRESS {
            return Err(FinalChainNativeStateReadError::Invariant(
                "unexpected reward account read".to_owned(),
            ));
        }
        Ok(FinalChainNativeAccount {
            exists: true,
            nonce: FinalChainNonce::from_u64(1),
            balance: self.dpos_balance.borrow().clone(),
        })
    }

    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> std::result::Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        let value = self
            .rows
            .borrow()
            .get(&(address, key.0))
            .cloned()
            .unwrap_or(ConcreteRead::Absent);
        self.raw_reads
            .borrow_mut()
            .push(((address, key.0), value.clone()));
        Ok(value)
    }
}

fn temp_db_path() -> PathBuf {
    crate::test_paths::new_path("rustaxa-current-rewards")
}

fn with_reward_chain(yield_percentage: u16, test: impl FnOnce(&FinalChain)) {
    with_reward_chain_and_jail_policy(yield_percentage, FinalChainBlockNumber::MAX, 0, 0, test);
}

fn with_reward_chain_and_jail_policy(
    yield_percentage: u16,
    cacti_period: FinalChainBlockNumber,
    magnolia_jail_time: u64,
    cacti_jail_time: u64,
    test: impl FnOnce(&FinalChain),
) {
    with_reward_chain_setup(
        yield_percentage,
        cacti_period,
        magnolia_jail_time,
        cacti_jail_time,
        1,
        test,
    );
}

// Frequency-two uses the same complete owner fixture and post-delegation
// ordinary balances as the independent synthetic Go genesis setup.
fn with_reward_chain_setup(
    yield_percentage: u16,
    cacti_period: FinalChainBlockNumber,
    magnolia_jail_time: u64,
    cacti_jail_time: u64,
    distribution_frequency: u32,
    test: impl FnOnce(&FinalChain),
) {
    with_reward_chain_setup_for_magnolia(
        yield_percentage,
        cacti_period,
        magnolia_jail_time,
        cacti_jail_time,
        distribution_frequency,
        FinalChainBlockNumber::GENESIS,
        test,
    );
}
fn with_reward_chain_setup_for_magnolia(
    yield_percentage: u16,
    cacti_period: FinalChainBlockNumber,
    magnolia_jail_time: u64,
    cacti_jail_time: u64,
    distribution_frequency: u32,
    magnolia_period: FinalChainBlockNumber,
    test: impl FnOnce(&FinalChain),
) {
    with_owned_reward_chain_setup(
        yield_percentage,
        cacti_period,
        magnolia_jail_time,
        cacti_jail_time,
        distribution_frequency,
        magnolia_period,
        |chain| test(&chain),
    );
}

fn with_owned_reward_chain_setup(
    yield_percentage: u16,
    cacti_period: FinalChainBlockNumber,
    magnolia_jail_time: u64,
    cacti_jail_time: u64,
    distribution_frequency: u32,
    magnolia_period: FinalChainBlockNumber,
    test: impl FnOnce(Arc<FinalChain>),
) {
    let path = temp_db_path();
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = |address, delegator, stake: u64, commission| GenesisValidator {
        address,
        vrf_key: [0; 32],
        total_stake: U256::from(stake).to_big_endian().to_vec(),
        delegations: vec![(delegator, U256::from(stake).to_big_endian().to_vec())],
        metadata: GenesisValidatorMetadata {
            owner: delegator,
            commission,
            ..Default::default()
        },
    };
    let chain = Arc::new(
        FinalChain::new_with_rewards_config_and_ficus_activation(
            storage.clone(),
            1_000_000.into(),
            0,
            crate::FinalChainGenesisAllocation {
                accounts: if distribution_frequency == 2 {
                    [(DELEGATOR_ONE, 1_000_u64), (DELEGATOR_TWO, 1_000)]
                        .into_iter()
                        .map(|(address, balance)| GenesisAccount {
                            address,
                            balance: FinalChainAccountBalance::from_cpp_genesis_bytes(
                                &U256::from(balance).to_big_endian(),
                            )
                            .unwrap(),
                        })
                        .collect()
                } else {
                    Vec::new()
                },
                validators: vec![
                    validator(VALIDATOR_ONE, DELEGATOR_ONE, 1_000, 100),
                    validator(VALIDATOR_TWO, DELEGATOR_TWO, 2_000, 2_500),
                ],
            },
            GenesisDposConfig {
                eligibility_balance_threshold: U256::from(100).into(),
                vote_eligibility_balance_step: U256::from(10).into(),
                validator_maximum_stake: U256::from(1_000_000).into(),
                minimum_deposit: U256::one().into(),
                ..Default::default()
            },
            FinalChainRewardsConfig {
                committee_size: 10,
                magnolia_period,
                aspen_part_one_period: FinalChainBlockNumber::GENESIS,
                aspen_part_two_period: 1.into(),
                fix_redelegate_block_num: FinalChainBlockNumber::MAX,
                max_block_author_reward_percent: 10,
                dag_proposers_reward_percent: 50,
                yield_percentage,
                dpos_blocks_per_year: 10,
                cornus_period: FinalChainBlockNumber::GENESIS,
                genesis_balance_sum: Some(DposTokenAmount::from(U256::from(5_000))),
                aspen_max_supply: DposTokenAmount::from(U256::from(6_000)),
                aspen_generated_rewards: DposTokenAmount::zero(),
                cacti_period,
                magnolia_jail_time,
                cacti_jail_time,
                rewards_distribution_frequency: vec![(
                    FinalChainBlockNumber::GENESIS,
                    distribution_frequency,
                )],
                ..Default::default()
            },
            FinalChainBlockNumber::GENESIS,
        )
        .unwrap(),
    );
    test(chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

fn with_current_reward_chain(test: impl FnOnce(&FinalChain)) {
    with_reward_chain(1, test);
}

fn seed_committed_jail(chain: &FinalChain, jail_block: u64) {
    let mut snapshots = chain.dpos_snapshots.lock().unwrap();
    let snapshot = snapshots
        .get_mut(&FinalChainBlockNumber::GENESIS)
        .expect("reward test chain has a genesis DPoS snapshot");
    snapshot
        .slashing_jail_blocks
        .insert(ZERO_YIELD_DELEGATOR, jail_block);
    snapshot
        .slashing_jailed_validators
        .push(ZERO_YIELD_DELEGATOR);
}

fn seed_committed_jail_list_without_block(chain: &FinalChain) {
    chain
        .dpos_snapshots
        .lock()
        .unwrap()
        .get_mut(&FinalChainBlockNumber::GENESIS)
        .expect("reward test chain has a genesis DPoS snapshot")
        .slashing_jailed_validators
        .push(ZERO_YIELD_DELEGATOR);
}

fn distribution_rlp(
    period: u64,
    author: [u8; 20],
    validator: [u8; 20],
    fee: u64,
) -> RewardsStatsPeriodRlp {
    distributions_rlp(period, author, &[(validator, fee)], 1, 10)
}

fn distributions_rlp(
    period: u64,
    author: [u8; 20],
    validator_fees: &[([u8; 20], u64)],
    total_dag_blocks_count: u32,
    total_votes_weight: u64,
) -> RewardsStatsPeriodRlp {
    let mut validators = rlp::RlpStream::new_list(validator_fees.len());
    for (validator, fee) in validator_fees {
        let mut validator_stats = rlp::RlpStream::new_list(3);
        validator_stats.append(&1_u32);
        validator_stats.append(&10_u64);
        validator_stats.append(&U256::from(*fee));
        let mut validator_row = rlp::RlpStream::new_list(2);
        validator_row.append(&H160::from(*validator));
        validator_row.append_raw(&validator_stats.out(), 1);
        validators.append_raw(&validator_row.out(), 1);
    }
    let mut block = rlp::RlpStream::new_list(6);
    block.append(&H160::from(author));
    block.append(&10_u32);
    block.append_raw(&validators.out(), 1);
    block.append(&total_dag_blocks_count);
    block.append(&total_votes_weight);
    block.append(&total_votes_weight);
    RewardsStatsPeriodRlp {
        period,
        data: block.out().to_vec(),
    }
}

fn plan(rows: Vec<RewardsStatsPeriodRlp>) -> FinalChainPreparedExternalEvmRewardsStatsPlan {
    FinalChainPreparedExternalEvmRewardsStatsPlan {
        request_id: [0x72; 32],
        period: 1.into(),
        expected_prior_head: FinalChainBlockNumber::GENESIS,
        expected_runtime_generation: 0,
        distribution_stats: rows,
        storage_update: FinalChainExternalEvmRewardsStatsUpdate {
            current_period: 1.into(),
            ..Default::default()
        },
    }
}

struct PreMagnoliaRewardFault<'a> {
    state: &'a RewardState,
    key: ConcreteStorageKey,
    mode: u8,
}
impl FinalChainNativeStateRead for PreMagnoliaRewardFault<'_> {
    fn account(
        &self,
        address: [u8; 20],
    ) -> std::result::Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        self.state.account(address)
    }
    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> std::result::Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        if address == DPOS_CONTRACT_ADDRESS && *key == self.key {
            return match self.mode {
                0 => Err(FinalChainNativeStateReadError::State(
                    ConcreteReadError::HistoryUnavailable(ConcreteStateIdentity {
                        period: 0.into(),
                        state_root: [0; 32],
                    }),
                )),
                1 => Ok(ConcreteRead::Present(vec![0xff])),
                _ => Ok(ConcreteRead::Absent),
            };
        }
        self.state.raw_storage(address, key)
    }
}

fn mutation_value(mutation: &FinalChainNativeRawMutation) -> Vec<u8> {
    match &mutation.operation {
        FinalChainNativeRawOperation::Put(value) => value.as_bytes().to_vec(),
        FinalChainNativeRawOperation::Delete => Vec::new(),
    }
}

fn delegate_request() -> FinalChainNativeRequest {
    let mut input = DPOS_DELEGATE_SELECTOR.to_vec();
    input.extend_from_slice(&[0; 12]);
    input.extend_from_slice(&VALIDATOR_ONE);
    FinalChainNativeRequest {
        id: FinalChainNativeInvocationId {
            transaction: FinalChainTransactionPosition::new(0),
            sequence: 0,
        },
        period: 1.into(),
        depth: 0,
        kind: FinalChainNativeCallKind::Call,
        is_static: false,
        caller: ZERO_YIELD_DELEGATOR,
        contract: DPOS_CONTRACT_ADDRESS,
        state_address: DPOS_CONTRACT_ADDRESS,
        value: FinalChainNativeValue::new(BigUint::from(100_u64)),
        input,
        supplied_gas: DPOS_DELEGATE_GAS.into(),
    }
}

fn hex_bytes(bytes: impl AsRef<[u8]>) -> String {
    bytes
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn hex_decode(value: &str) -> Vec<u8> {
    let (pairs, remainder) = value.as_bytes().as_chunks::<2>();
    assert!(remainder.is_empty());
    pairs
        .iter()
        .map(|chunk| {
            u8::from_str_radix(std::str::from_utf8(chunk).unwrap(), 16)
                .expect("fixture contains hexadecimal bytes")
        })
        .collect()
}

fn fixed_hex<const N: usize>(value: &str) -> [u8; N] {
    hex_decode(value)
        .try_into()
        .unwrap_or_else(|_| panic!("fixture hexadecimal value is not {N} bytes"))
}

fn hex_bytes_with_prefix(bytes: [u8; 20]) -> String {
    format!("0x{}", hex_bytes(bytes))
}

mod nonboundary_fixture;
use nonboundary_fixture::{
    nonboundary_input, nonboundary_plan, validate_nonboundary_input, with_nonboundary_reward_chain,
};

struct CleanupAccountRead<'a> {
    state: &'a RewardState,
    mode: u8,
}

impl FinalChainNativeStateRead for CleanupAccountRead<'_> {
    fn account(
        &self,
        address: [u8; 20],
    ) -> std::result::Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        if address != SLASHING_CONTRACT_ADDRESS {
            return self.state.account(address);
        }
        match self.mode {
            0 => Ok(FinalChainNativeAccount {
                exists: false,
                nonce: FinalChainNonce::zero(),
                balance: BigInt::default(),
            }),
            1 => Ok(FinalChainNativeAccount {
                exists: true,
                nonce: FinalChainNonce::zero(),
                balance: BigInt::default(),
            }),
            _ => Err(FinalChainNativeStateReadError::State(
                ConcreteReadError::IdentityMismatch {
                    expected: ConcreteStateIdentity {
                        period: 1.into(),
                        state_root: [1; 32],
                    },
                    observed: ConcreteStateIdentity {
                        period: 1.into(),
                        state_root: [2; 32],
                    },
                },
            )),
        }
    }

    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> std::result::Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        if self.mode == 3
            && address == SLASHING_CONTRACT_ADDRESS
            && key.0 == slashing_jailed_validators_key()
        {
            return Err(FinalChainNativeStateReadError::State(
                ConcreteReadError::HistoryUnavailable(ConcreteStateIdentity {
                    period: 1.into(),
                    state_root: [1; 32],
                }),
            ));
        }
        self.state.raw_storage(address, key)
    }
}

mod jail_expiry;
mod legacy_rewards;
mod nonboundary;
mod owned_session;
mod scheduler;
