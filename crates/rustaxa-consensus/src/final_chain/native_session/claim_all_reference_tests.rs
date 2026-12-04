//! Focused binding and scope rejection for the finite positive claim-all path.
//! Synthetic semantic fixtures exercise rejection; public integration owns Go
//! measurement parity and full physical-reader fault coverage.
use super::*;
use rustaxa_storage::{Config, Storage};
use rustaxa_types::{GenesisValidator, GenesisValidatorMetadata};
use std::{cell::RefCell, collections::BTreeMap, path::PathBuf, sync::Arc};
const DELEGATOR: [u8; 20] = [0xd1; 20];
const OWNER: [u8; 20] = [0xa1; 20];
const VALIDATOR: [u8; 20] = [0x31; 20];
const SECOND: [u8; 20] = [0x32; 20];

type RawRows = BTreeMap<([u8; 20], [u8; 32]), ConcreteRead<Vec<u8>>>;

struct ReferenceState {
    rows: RefCell<RawRows>,
    accounts: RefCell<BTreeMap<[u8; 20], FinalChainNativeAccount>>,
}

/// Renamed semantic corpus for the measured preloaded underfunded profile.
/// Public integration supplies the independent authenticated canonical P1.
fn underfunded_session(chain: &FinalChain, historical: bool) -> FinalChainNativeSession<'_> {
    let mut s = if historical {
        historical_session(chain)
    } else {
        session(chain)
    };
    s.dpos_state.aspen_supply_state = AspenSupplyState::Unmigrated {
        minted_tokens: StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(800)),
    };
    s
}

struct CountOnlyState<'a> {
    inner: &'a ReferenceState,
    count_key: ConcreteStorageKey,
    reads: RefCell<Vec<ConcreteStorageKey>>,
}
impl FinalChainNativeStateRead for CountOnlyState<'_> {
    fn account(
        &self,
        _: [u8; 20],
    ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        panic!("underfunded scalar account read")
    }
    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        assert_eq!(*key, self.count_key);
        assert!(
            self.reads.borrow().is_empty(),
            "underfunded invocation count re-read"
        );
        self.reads.borrow_mut().push(*key);
        self.inner.raw_storage(address, key)
    }
}

impl ReferenceState {
    fn from_snapshot(snapshot: &DposSnapshot) -> Self {
        let rows = canonical_concrete_precompile_storage(snapshot, true)
            .expect("claims snapshot has canonical raw rows")
            .into_iter()
            .map(|(identity, candidates)| {
                (
                    identity,
                    ConcreteRead::Present(
                        candidates
                            .into_iter()
                            .next()
                            .expect("canonical raw row has an encoding"),
                    ),
                )
            })
            .collect();
        let account = |balance| FinalChainNativeAccount {
            exists: true,
            nonce: FinalChainNonce::zero(),
            balance: BigInt::from(balance),
        };
        Self {
            rows: RefCell::new(rows),
            accounts: RefCell::new(BTreeMap::from([
                (DPOS_CONTRACT_ADDRESS, account(1_000_u64)),
                (DELEGATOR, account(1_000_u64)),
                (OWNER, account(1_000_u64)),
            ])),
        }
    }
}
impl FinalChainNativeStateRead for ReferenceState {
    fn account(
        &self,
        address: [u8; 20],
    ) -> std::result::Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        self.accounts
            .borrow()
            .get(&address)
            .cloned()
            .ok_or_else(|| {
                FinalChainNativeStateReadError::Invariant(format!(
                    "claims corpus account is unavailable: {address:?}"
                ))
            })
    }

    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> std::result::Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        Ok(self
            .rows
            .borrow()
            .get(&(address, key.0))
            .cloned()
            .unwrap_or(ConcreteRead::Absent))
    }
}

fn temp_db_path(test_name: &str) -> PathBuf {
    crate::test_paths::new_path(&format!("rustaxa-consensus-claims-corpus-{test_name}"))
}

fn with_claim_all_chain(test_name: &str, test: impl FnOnce(&FinalChain)) {
    with_claim_all_chain_config(test_name, |_, _| {}, test);
}

fn with_claim_all_chain_config(
    test_name: &str,
    configure: impl FnOnce(&mut FinalChainRewardsConfig, &mut FinalChainBlockNumber),
    test: impl FnOnce(&FinalChain),
) {
    let path = temp_db_path(test_name);
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let mut rewards = FinalChainRewardsConfig {
        magnolia_period: FinalChainBlockNumber::GENESIS,
        fix_claim_all_block_num: FinalChainBlockNumber::GENESIS,
        fix_redelegate_block_num: FinalChainBlockNumber::GENESIS,
        dpos_blocks_per_year: 1,
        dpos_delegation_locking_period: 2,
        cornus_period: FinalChainBlockNumber::GENESIS,
        cornus_delegation_locking_period: 3,
        cacti_period: FinalChainBlockNumber::MAX,
        cacti_delegation_locking_period: 2,
        aspen_part_one_period: FinalChainBlockNumber::GENESIS,
        aspen_part_two_period: FinalChainBlockNumber::MAX,
        committee_size: 1,
        rewards_distribution_frequency: vec![(FinalChainBlockNumber::GENESIS, 1)],
        yield_percentage: 20,
        max_block_author_reward_percent: 0,
        dag_proposers_reward_percent: 0,
        ..Default::default()
    };
    let mut ficus = FinalChainBlockNumber::GENESIS;
    configure(&mut rewards, &mut ficus);
    let chain = FinalChain::new_with_rewards_config_and_ficus_activation(
        storage.clone(),
        1_000_000.into(),
        0,
        crate::FinalChainGenesisAllocation {
            accounts: Vec::new(),
            validators: [VALIDATOR, SECOND]
                .into_iter()
                .map(|validator| GenesisValidator {
                    address: validator,
                    vrf_key: [0x44; 32],
                    total_stake: U256::from(2_000_u64).to_big_endian().to_vec(),
                    delegations: vec![
                        (OWNER, U256::from(1000).to_big_endian().to_vec()),
                        (DELEGATOR, U256::from(1000).to_big_endian().to_vec()),
                    ],
                    metadata: GenesisValidatorMetadata {
                        owner: OWNER,
                        commission: 100,
                        ..Default::default()
                    },
                })
                .collect(),
        },
        GenesisDposConfig {
            eligibility_balance_threshold: U256::from(100_u64).into(),
            vote_eligibility_balance_step: U256::from(10_u64).into(),
            validator_maximum_stake: U256::from(1_000_000_u64).into(),
            minimum_deposit: U256::one().into(),
            delegation_delay: 1,
            ..Default::default()
        },
        rewards,
        ficus,
    )
    .unwrap();
    test(&chain);
    drop(chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

fn session(chain: &FinalChain) -> FinalChainNativeSession<'_> {
    let mut s = chain.begin_native_session(1.into(), 0.into()).unwrap();
    chain
        .advance_reward_reference_graph_block(&mut s.dpos_state, 2.into())
        .unwrap();
    s.dpos_state.delegator_rewards.insert(
        VALIDATOR,
        StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(792)),
    );
    s.dpos_state.commission_rewards.insert(
        VALIDATOR,
        StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(8)),
    );
    s.pending_period = 2.into();
    s
}
fn request() -> FinalChainNativeRequest {
    FinalChainNativeRequest {
        id: FinalChainNativeInvocationId {
            transaction: FinalChainTransactionPosition::new(0),
            sequence: 0,
        },
        period: 2.into(),
        depth: 0,
        kind: FinalChainNativeCallKind::Call,
        is_static: false,
        caller: DELEGATOR,
        contract: DPOS_CONTRACT_ADDRESS,
        state_address: DPOS_CONTRACT_ADDRESS,
        value: FinalChainNativeValue::default(),
        input: DPOS_CLAIM_ALL_REWARDS_SELECTOR.to_vec(),
        supplied_gas: 90000.into(),
    }
}

/// Synthetic renamed H1 topology is constructed at graph1 without regressing a
/// graph2 view. Public integration separately owns exact finalized P1 authority.
fn historical_session(chain: &FinalChain) -> FinalChainNativeSession<'_> {
    let mut s = chain.begin_native_session(1.into(), 0.into()).unwrap();
    s.origin = NativeSessionOrigin::HistoricalSimulation;
    s.dpos_state.delegator_rewards.insert(
        VALIDATOR,
        StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(792)),
    );
    s.dpos_state.commission_rewards.insert(
        VALIDATOR,
        StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(8)),
    );
    s
}

/// The trace constructor checks exact P0 before changing only its private context.
/// No ordinary account callback is permitted by the zero-reward scalar lane.
struct NoTraceAccounts<'a>(&'a ReferenceState);
impl FinalChainNativeStateRead for NoTraceAccounts<'_> {
    fn account(
        &self,
        _: [u8; 20],
    ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        panic!("H1/P0 native account read")
    }
    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        self.0.raw_storage(address, key)
    }
}

/// Qualified guard terminals must not manufacture count/bootstrap/account reads.
struct NoNonpayableReads;
impl FinalChainNativeStateRead for NoNonpayableReads {
    fn account(
        &self,
        _: [u8; 20],
    ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        panic!("nonpayable native account callback")
    }
    fn raw_storage(
        &self,
        _: [u8; 20],
        _: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        panic!("nonpayable native raw callback")
    }
}
fn nonpayable_session(chain: &FinalChain, historical: bool) -> FinalChainNativeSession<'_> {
    let mut s = underfunded_session(chain, historical);
    s.origin = NativeSessionOrigin::ClaimAllNonPayable;
    s
}

struct LegacySecondSerializationFault<'a> {
    base: &'a ReferenceState,
    key: ConcreteStorageKey,
    first_key: ConcreteStorageKey,
    first_hits: std::cell::Cell<usize>,
    fault_hits: std::cell::Cell<usize>,
}
impl FinalChainNativeStateRead for LegacySecondSerializationFault<'_> {
    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        self.base.account(address)
    }
    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        if address == DPOS_CONTRACT_ADDRESS && *key == self.first_key {
            self.first_hits.set(self.first_hits.get() + 1);
        }
        if address == DPOS_CONTRACT_ADDRESS && *key == self.key {
            assert!(
                self.first_hits.get() > 0,
                "first serializer read precedes second fault"
            );
            self.fault_hits.set(self.fault_hits.get() + 1);
            return Err(FinalChainNativeStateReadError::Invariant(
                "injected second serialization fault".into(),
            ));
        }
        self.base.raw_storage(address, key)
    }
}

fn with_legacy_members_chain(test_name: &str, members: usize, test: impl FnOnce(&FinalChain)) {
    let path = temp_db_path(test_name);
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let mut rewards = FinalChainRewardsConfig {
        magnolia_period: FinalChainBlockNumber::GENESIS,
        fix_claim_all_block_num: FinalChainBlockNumber::GENESIS,
        fix_redelegate_block_num: FinalChainBlockNumber::GENESIS,
        dpos_blocks_per_year: 1,
        dpos_delegation_locking_period: 2,
        cornus_period: FinalChainBlockNumber::GENESIS,
        cornus_delegation_locking_period: 3,
        cacti_period: FinalChainBlockNumber::MAX,
        cacti_delegation_locking_period: 2,
        aspen_part_one_period: FinalChainBlockNumber::GENESIS,
        aspen_part_two_period: FinalChainBlockNumber::MAX,
        committee_size: 1,
        rewards_distribution_frequency: vec![(FinalChainBlockNumber::GENESIS, 1)],
        yield_percentage: 20,
        max_block_author_reward_percent: 0,
        dag_proposers_reward_percent: 0,
        ..Default::default()
    };
    let ficus = FinalChainBlockNumber::GENESIS;
    rewards.fix_claim_all_block_num = 3.into();
    rewards.cornus_period = FinalChainBlockNumber::MAX;
    let chain = FinalChain::new_with_rewards_config_and_ficus_activation(
        storage.clone(),
        1_000_000.into(),
        0,
        crate::FinalChainGenesisAllocation {
            accounts: Vec::new(),
            validators: [VALIDATOR, SECOND, [0x33; 20]]
                .into_iter()
                .take(members)
                .map(|validator| GenesisValidator {
                    address: validator,
                    vrf_key: [0x44; 32],
                    total_stake: U256::from(2_000_u64).to_big_endian().to_vec(),
                    delegations: vec![
                        (OWNER, U256::from(1000).to_big_endian().to_vec()),
                        (DELEGATOR, U256::from(1000).to_big_endian().to_vec()),
                    ],
                    metadata: GenesisValidatorMetadata {
                        owner: OWNER,
                        commission: 100,
                        ..Default::default()
                    },
                })
                .collect(),
        },
        GenesisDposConfig {
            eligibility_balance_threshold: U256::from(100_u64).into(),
            vote_eligibility_balance_step: U256::from(10_u64).into(),
            validator_maximum_stake: U256::from(1_000_000_u64).into(),
            minimum_deposit: U256::one().into(),
            delegation_delay: 1,
            ..Default::default()
        },
        rewards,
        ficus,
    )
    .unwrap();
    test(&chain);
    drop(chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

fn legacy_request() -> FinalChainNativeRequest {
    let mut r = request();
    r.input = DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR.to_vec();
    r.input.extend([0u8; 32]);
    r.supplied_gas = 100_000.into();
    r
}

fn assert_legacy_scope(
    mut s: FinalChainNativeSession<'_>,
    r: FinalChainNativeRequest,
    state: &ReferenceState,
) {
    let before = s.dpos_state.clone();
    let rows = state.rows.borrow().clone();
    let accounts = state.accounts.borrow().clone();
    assert_eq!(
        s.prepare(&r, state),
        Err(FinalChainNativeSessionError::ClaimsScopeUnsupported)
    );
    assert!(s.prepared.is_none() && s.aborted);
    assert_eq!(s.dpos_state, before);
    assert_eq!(*state.rows.borrow(), rows);
    assert_eq!(*state.accounts.borrow(), accounts);
}

mod historical;
mod legacy;
mod legacy_guards;
mod nonpayable;
mod qualified;
mod trace;

mod imported;
