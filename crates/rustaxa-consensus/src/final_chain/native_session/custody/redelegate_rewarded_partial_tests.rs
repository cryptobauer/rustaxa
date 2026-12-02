//! Actual reward-kernel composition and finite rewarded-partial raw/account parity.
//! These tests do not publish P1 or claim commit/reopen or mixed-effect ordering.
use super::*;
use ethereum_types::H160;
use num_bigint::BigInt;

fn reward_chain() -> (FinalChain, Arc<Storage>, std::path::PathBuf) {
    let path = crate::test_paths::new_path("redelegate-composition");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let chain = FinalChain::new_with_rewards_config_and_ficus_activation(
        storage.clone(),
        1_000_000.into(),
        0,
        crate::FinalChainGenesisAllocation {
            accounts: Vec::new(),
            validators: [0x31, 0x32]
                .into_iter()
                .map(|validator| GenesisValidator {
                    address: address(validator),
                    vrf_key: [match validator {
                        0x31 => 0x44,
                        0x32 => 0x55,
                        _ => 0x66,
                    }; 32],
                    total_stake: U256::from(2000).to_big_endian().to_vec(),
                    delegations: vec![(address(0xa1), U256::from(1000).to_big_endian().to_vec())]
                        .into_iter()
                        .chain(Some((
                            address(0xd1),
                            U256::from(1000).to_big_endian().to_vec(),
                        )))
                        .collect(),
                    metadata: GenesisValidatorMetadata {
                        owner: address(0xa1),
                        commission: 100,
                        ..Default::default()
                    },
                })
                .collect(),
        },
        GenesisDposConfig {
            eligibility_balance_threshold: U256::from(100).into(),
            vote_eligibility_balance_step: U256::from(10).into(),
            validator_maximum_stake: U256::from(1_000_000).into(),
            minimum_deposit: U256::from(100).into(),
            delegation_delay: 1,
            ..Default::default()
        },
        FinalChainRewardsConfig {
            magnolia_period: 0.into(),
            cornus_period: 0.into(),
            fix_redelegate_block_num: 0.into(),
            aspen_part_one_period: 0.into(),
            aspen_max_supply: U256::from(8000).into(),
            dpos_blocks_per_year: 1,
            aspen_part_two_period: FinalChainBlockNumber::MAX,
            yield_percentage: 20,
            ..Default::default()
        },
        0.into(),
    )
    .unwrap();
    (chain, storage, path)
}

fn reward_case() -> Value {
    let public: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/native_redelegate_reward/public.json"
    )))
    .unwrap();
    public["cases"][0].clone()
}
struct RewardState {
    physical: Vec<Value>,
    period: u64,
    overlay: RefCell<BTreeMap<ConcreteStorageKey, ConcreteRead<Vec<u8>>>>,
    accounts: BTreeMap<[u8; 20], FinalChainNativeAccount>,
    reads: RefCell<Vec<ConcreteStorageKey>>,
    account_reads: RefCell<Vec<[u8; 20]>>,
    fail_raw: Option<usize>,
    corrupt_raw: Option<ConcreteStorageKey>,
    missing_raw: Option<ConcreteStorageKey>,
    fail_account: Option<[u8; 20]>,
}
impl RewardState {
    fn new(case: &Value, period: u64) -> Self {
        let (rows, accounts) = if period == 0 {
            ("genesis_rows", "reward_accounts_before")
        } else {
            ("reward_committed_rows", "reward_committed_accounts")
        };
        Self {
            physical: case[rows].as_array().unwrap().clone(),
            period,
            overlay: RefCell::new(BTreeMap::new()),
            accounts: case[accounts]
                .as_object()
                .unwrap()
                .iter()
                .map(|(a, row)| {
                    (
                        unhex(a).try_into().unwrap(),
                        FinalChainNativeAccount {
                            exists: true,
                            nonce: row["nonce"]
                                .as_str()
                                .unwrap()
                                .parse::<u64>()
                                .unwrap()
                                .into(),
                            balance: row["balance"].as_str().unwrap().parse().unwrap(),
                        },
                    )
                })
                .collect(),
            reads: RefCell::new(Vec::new()),
            account_reads: RefCell::new(Vec::new()),
            fail_raw: None,
            corrupt_raw: None,
            missing_raw: None,
            fail_account: None,
        }
    }
    fn physical_read(&self, contract: [u8; 20], key: ConcreteStorageKey) -> ConcreteRead<Vec<u8>> {
        let prefix = hex(&rustaxa_storage::storage_version_prefix(contract, key));
        self.physical
            .iter()
            .filter(|row| {
                row["column"] == 4
                    && row["key"].as_str().unwrap().len() == 80
                    && row["key"].as_str().unwrap().starts_with(&prefix)
            })
            .filter(|row| {
                u64::from_str_radix(&row["key"].as_str().unwrap()[64..], 16).unwrap() <= self.period
            })
            .max_by_key(|row| row["key"].as_str().unwrap())
            .map_or(ConcreteRead::Absent, |row| {
                ConcreteRead::Present(unhex(row["value"].as_str().unwrap()))
            })
    }
    fn apply_raw(&self, mutations: &[FinalChainNativeRawMutation]) {
        for m in mutations {
            assert_eq!(self.raw_storage(m.address, &m.key).unwrap(), m.expected);
            self.overlay.borrow_mut().insert(
                m.key,
                match &m.operation {
                    FinalChainNativeRawOperation::Put(v) => {
                        ConcreteRead::Present(v.as_bytes().to_vec())
                    }
                    FinalChainNativeRawOperation::Delete => ConcreteRead::Present(Vec::new()),
                },
            );
        }
    }
}
impl FinalChainNativeStateRead for RewardState {
    fn raw_storage(
        &self,
        contract: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        self.reads.borrow_mut().push(*key);
        if self.fail_raw == Some(self.reads.borrow().len()) {
            return Err(FinalChainNativeStateReadError::Invariant(
                "injected reward raw failure".into(),
            ));
        }
        if self.missing_raw == Some(*key) {
            return Ok(ConcreteRead::Absent);
        }
        if self.corrupt_raw == Some(*key) {
            return Ok(ConcreteRead::Present(vec![0xff]));
        }
        Ok(self
            .overlay
            .borrow()
            .get(key)
            .cloned()
            .unwrap_or_else(|| self.physical_read(contract, *key)))
    }
    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        self.account_reads.borrow_mut().push(address);
        if self.fail_account == Some(address) {
            return Err(FinalChainNativeStateReadError::Invariant(
                "injected reward account failure".into(),
            ));
        }
        self.accounts
            .get(&address)
            .cloned()
            .ok_or_else(|| FinalChainNativeStateReadError::Invariant("unavailable account".into()))
    }
}
fn reward_setup<'a>(
    chain: &'a FinalChain,
    case: &Value,
) -> (FinalChainNativeSession<'a>, RewardState) {
    reward_setup_at(chain, case, 2)
}
/// Private unpublished kernel composition only; public finalized H1 is tested in EVM.
fn reward_setup_at<'a>(
    chain: &'a FinalChain,
    case: &Value,
    period: u64,
) -> (FinalChainNativeSession<'a>, RewardState) {
    let id = [0x81; 32];
    let mut session = chain
        .begin_native_session_bound(id, 1.into(), 0.into())
        .unwrap();
    let genesis = RewardState::new(case, 0);
    let plan = chain
        .plan_external_evm_rewards_stats(
            id,
            FinalizedRewardsPeriodFact {
                period: 1,
                block_author: H160::from(address(0x31)),
                blocks_per_year: 1,
                dpos_eligible_total_vote_count: 0,
                transactions: Vec::new(),
                dag_blocks: Vec::new(),
                cert_votes: vec![RewardCertVoteFact {
                    voter: H160::from(address(0x31)),
                    weight: 1,
                    period: 1,
                }],
            },
        )
        .unwrap();
    let reward = session.finish_rewards(&plan, &genesis).unwrap();
    assert_eq!(reward.total_reward.as_u256(), U256::from(800));
    assert_eq!(
        write_json(&reward.raw_mutations),
        case["reward_ordered_raw_writes"]
    );
    assert_eq!(reward.account_mutations.len(), 1);
    assert!(
        matches!(&reward.account_mutations[0],FinalChainNativeOrdinaryMutation::BalanceReplace{address:a,expected,replacement,..} if *a==DPOS_CONTRACT_ADDRESS && expected==&BigInt::from(4000) && replacement==&BigInt::from(4800))
    );
    genesis.apply_raw(&reward.raw_mutations);
    let state = RewardState::new(case, 1);
    for key in genesis.overlay.borrow().keys() {
        assert_eq!(
            genesis.raw_storage(DPOS_CONTRACT_ADDRESS, key).unwrap(),
            state.raw_storage(DPOS_CONTRACT_ADDRESS, key).unwrap()
        );
    }
    // Advance the real, complete unpublished reward-kernel snapshot. This grants
    // no historical/publication authority; the P2 reader is independently Go P1.
    if period == 2 {
        chain
            .advance_reward_reference_graph_block(&mut session.dpos_state, 2.into())
            .unwrap();
    } else {
        assert_eq!(period, 1);
        session.origin = NativeSessionOrigin::HistoricalSimulation;
    }
    session.pending_period = period.into();
    session.eligibility_period = 1.into();
    session.eligibility_state = session.dpos_state.clone();
    session.period_start_total_vote_count = session.dpos_state.total_vote_count;
    session.period_start_amount_delegated = total_staked_amount(&session.dpos_state).unwrap();
    session.request_id = None;
    session.finished_rewards = false;
    session.next_sequence = 0;
    session.prepared = None;
    session.aborted = false;
    state.reads.borrow_mut().clear();
    (session, state)
}
fn reward_request(case: &Value) -> FinalChainNativeRequest {
    let mut request = staged_request(case, 0);
    request.period = 2.into();
    request.input = unhex(case["attempts"][0]["input"].as_str().unwrap());
    request
}
fn reward_invoke(
    session: &mut FinalChainNativeSession<'_>,
    state: &RewardState,
    request: &FinalChainNativeRequest,
) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
    let quote = session.prepare(request, state)?;
    session.invoke(request, quote, state)
}
fn assert_reward_outcome(out: &FinalChainNativeOutcome, case: &Value) {
    let a = &case["attempts"][0];
    assert_eq!(out.status, FinalChainNativeStatus::Success);
    assert_eq!(out.gas_used, FinalChainGas::new(80000));
    assert!(out.output.is_empty());
    assert_eq!(write_json(&out.raw_mutations), a["ordered_raw_writes"]);
    assert_eq!(log_json(&out.logs), a["logs"]);
    assert_eq!(out.account_mutations.len(), 2);
    for (m, (account, before, after)) in out.account_mutations.iter().zip([
        (DPOS_CONTRACT_ADDRESS, 4800, 4404),
        (address(0xd1), 3000, 3396),
    ]) {
        assert!(
            matches!(m,FinalChainNativeOrdinaryMutation::BalanceReplace{address:a,expected_exists:true,expected,replacement} if *a==account&&*expected==BigInt::from(before)&&*replacement==BigInt::from(after))
        );
    }
}

#[path = "redelegate_rewarded_partial_tests/historical.rs"]
mod historical;
#[path = "redelegate_rewarded_partial_tests/pending.rs"]
mod pending;
