//! Actual Go parity prerequisites and authenticated staged session checks.
use super::*;
use rustaxa_storage::Config;
use rustaxa_types::GenesisValidatorMetadata;
use serde_json::{Value, json};
use std::cell::RefCell;

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

fn address(last: u8) -> [u8; 20] {
    let mut result = [0; 20];
    result[19] = last;
    result
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

struct RawOnly(BTreeMap<ConcreteStorageKey, Vec<u8>>);
impl FinalChainNativeStateRead for RawOnly {
    fn raw_storage(
        &self,
        contract: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        assert_eq!(contract, DPOS_CONTRACT_ADDRESS);
        Ok(self
            .0
            .get(key)
            .cloned()
            .map_or(ConcreteRead::Absent, ConcreteRead::Present))
    }
    fn account(
        &self,
        _: [u8; 20],
    ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        panic!("zero-reward redelegation must not read or mutate accounts")
    }
}

fn kernel_chain(maximum: u64) -> (FinalChain, Arc<Storage>, std::path::PathBuf) {
    kernel_chain_destination(maximum, address(0xd1))
}

fn kernel_chain_destination(
    maximum: u64,
    destination_delegator: [u8; 20],
) -> (FinalChain, Arc<Storage>, std::path::PathBuf) {
    kernel_chain_profile(maximum, destination_delegator, None)
}

/// Complete zero-reward seed; optional second source delegator retains a
/// validator after full caller-row removal. Existing helpers retain their seeds.
fn kernel_chain_profile(
    maximum: u64,
    destination_delegator: [u8; 20],
    retained_source: Option<u8>,
) -> (FinalChain, Arc<Storage>, std::path::PathBuf) {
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
                    vrf_key: [if validator == 0x31 { 0x44 } else { 0x55 }; 32],
                    total_stake: U256::from(if retained_source == Some(validator) {
                        2000
                    } else {
                        1000
                    })
                    .to_big_endian()
                    .to_vec(),
                    delegations: vec![(
                        if validator == 0x31 {
                            address(0xd1)
                        } else {
                            destination_delegator
                        },
                        U256::from(1000).to_big_endian().to_vec(),
                    )]
                    .into_iter()
                    .chain(
                        (retained_source == Some(validator))
                            .then_some((address(0xa1), U256::from(1000).to_big_endian().to_vec())),
                    )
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
            validator_maximum_stake: U256::from(maximum).into(),
            minimum_deposit: U256::from(100).into(),
            delegation_delay: 1,
            ..Default::default()
        },
        FinalChainRewardsConfig {
            magnolia_period: 0.into(),
            cornus_period: 0.into(),
            fix_redelegate_block_num: 0.into(),
            aspen_part_two_period: FinalChainBlockNumber::MAX,
            yield_percentage: 0,
            ..Default::default()
        },
        0.into(),
    )
    .unwrap();
    (chain, storage, path)
}

#[test]
fn redelegate_kernel_normal_preflight_errors_do_not_advance_state() {
    let public: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/native_redelegate_observation/public.json"
    )))
    .unwrap();
    let names = [
        "destination_cap_before_insufficient_source",
        "missing_source",
        "missing_destination",
        "missing_source_delegation",
        "insufficient_source",
        "remainder_below_minimum",
        "same_validator",
    ];
    let raw = RawOnly(BTreeMap::new());
    for name in names {
        let case = public["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == name)
            .unwrap();
        let maximum = if name == "destination_cap_before_insufficient_source" {
            1500
        } else {
            1_000_000
        };
        let (chain, storage, path) = kernel_chain(maximum);
        let session = chain.begin_native_session(1.into(), 0.into()).unwrap();
        let committed_before = chain.dpos_snapshot(0.into()).unwrap();
        let before = session.dpos_state.clone();
        let mut after = before.clone();
        let input = unhex(case["input"].as_str().unwrap());
        let mut accounts = StagedDposAccountPort::from_state(&raw);
        let outcome = chain
            .apply_dpos_redelegate(
                &mut after,
                &mut accounts,
                unhex(case["caller"].as_str().unwrap()).try_into().unwrap(),
                input[16..36].try_into().unwrap(),
                input[48..68].try_into().unwrap(),
                input[68..100].to_vec(),
                1.into(),
            )
            .unwrap();
        assert_eq!(outcome.status_code, 0, "{name}");
        assert!(outcome.contract_error.is_some(), "{name}");
        assert!(outcome.logs.is_empty(), "{name}");
        assert!(accounts.into_mutations().is_empty(), "{name}");
        assert_eq!(after, before, "{name}");
        assert_eq!(chain.dpos_snapshot(0.into()).unwrap(), committed_before);
        drop(session);
        drop(chain);
        drop(storage);
        std::fs::remove_dir_all(path).unwrap();
    }
}

fn oracle() -> Value {
    serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/native_redelegate_observation/public.json"
    )))
    .unwrap()
}

struct AuthenticatedRaw {
    rows: BTreeMap<ConcreteStorageKey, Vec<u8>>,
    reads: RefCell<Vec<ConcreteStorageKey>>,
    fail_at: Option<usize>,
}
impl AuthenticatedRaw {
    fn from_attempt(attempt: &Value) -> Self {
        let mut rows = BTreeMap::new();
        for read in attempt["ordered_reads"].as_array().unwrap() {
            if read["present"].as_bool().unwrap() {
                rows.insert(
                    ConcreteStorageKey(unhex(read["key"].as_str().unwrap()).try_into().unwrap()),
                    unhex(read["value"].as_str().unwrap()),
                );
            }
        }
        Self {
            rows,
            reads: RefCell::new(Vec::new()),
            fail_at: None,
        }
    }
    fn apply(&mut self, mutations: &[FinalChainNativeRawMutation]) {
        for mutation in mutations {
            let current = self
                .rows
                .get(&mutation.key)
                .cloned()
                .map_or(ConcreteRead::Absent, ConcreteRead::Present);
            assert_eq!(current, mutation.expected);
            let value = match &mutation.operation {
                FinalChainNativeRawOperation::Put(value) => value.as_bytes().to_vec(),
                FinalChainNativeRawOperation::Delete => Vec::new(),
            };
            self.rows.insert(mutation.key, value);
        }
    }
}
impl FinalChainNativeStateRead for AuthenticatedRaw {
    fn raw_storage(
        &self,
        contract: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        assert_eq!(contract, DPOS_CONTRACT_ADDRESS);
        self.reads.borrow_mut().push(*key);
        if self.fail_at == Some(self.reads.borrow().len()) {
            return Err(FinalChainNativeStateReadError::Invariant(
                "injected raw reader failure".to_owned(),
            ));
        }
        Ok(self
            .rows
            .get(key)
            .cloned()
            .map_or(ConcreteRead::Absent, ConcreteRead::Present))
    }
    fn account(
        &self,
        _: [u8; 20],
    ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        panic!("bounded redelegation must not access accounts")
    }
}

fn staged_request(case: &Value, sequence: u64) -> FinalChainNativeRequest {
    FinalChainNativeRequest {
        id: FinalChainNativeInvocationId {
            transaction: FinalChainTransactionPosition::new(sequence as u32),
            sequence,
        },
        period: 1.into(),
        depth: 1,
        kind: FinalChainNativeCallKind::Call,
        is_static: false,
        caller: unhex(case["caller"].as_str().unwrap()).try_into().unwrap(),
        contract: DPOS_CONTRACT_ADDRESS,
        state_address: DPOS_CONTRACT_ADDRESS,
        value: FinalChainNativeValue::default(),
        input: unhex(case["input"].as_str().unwrap()),
        supplied_gas: 80_000.into(),
    }
}
fn completed(result: FinalChainNativeInvocationResult) -> FinalChainNativeOutcome {
    let FinalChainNativeInvocationResult::Completed(outcome) = result else {
        panic!("expected completed native action")
    };
    outcome
}
fn write_json(mutations: &[FinalChainNativeRawMutation]) -> Value {
    Value::Array(mutations.iter().map(|mutation| {
        let value = match &mutation.operation { FinalChainNativeRawOperation::Put(value) => value.as_bytes(), FinalChainNativeRawOperation::Delete => &[] };
        json!({"address": hex(&mutation.address), "key": hex(&mutation.key.0), "value": hex(value)})
    }).collect())
}
fn log_json(logs: &[FinalChainCallLog]) -> Value {
    Value::Array(logs.iter().map(|log| json!({"address": hex(&log.address), "topics": log.topics.iter().map(|topic| hex(topic)).collect::<Vec<_>>(), "data": hex(&log.data)})).collect())
}

#[path = "redelegate_new_destination_tests.rs"]
mod new_destination;

#[path = "redelegate_full_source_tests.rs"]
mod full_source;

#[path = "redelegate_zero_existing_tests.rs"]
mod zero_existing;

#[path = "redelegate_full_new_tests.rs"]
mod full_new;

#[path = "redelegate_swap_append_tests.rs"]
mod redelegate_swap_append_tests;

#[path = "redelegate_current_source_tests.rs"]
mod redelegate_current_source_tests;

#[path = "redelegate_source_last_current_tests.rs"]
mod redelegate_source_last_current_tests;

#[path = "redelegate_source_last_absent_tests.rs"]
mod redelegate_source_last_absent_tests;

#[path = "redelegate_existing_current_tests.rs"]
mod redelegate_existing_current_tests;

#[path = "redelegate_both_current_three_tests.rs"]
mod redelegate_both_current_three_tests;

#[path = "redelegate_both_current_four_tests.rs"]
mod redelegate_both_current_four_tests;

#[path = "redelegate_rewarded_partial_tests.rs"]
mod redelegate_rewarded_partial_tests;

fn historical_partial_snapshot(chain: &FinalChain) -> DposSnapshot {
    let mut session = chain.begin_native_session(1.into(), 0.into()).unwrap();
    let raw = RawOnly(BTreeMap::new());
    let mut accounts = StagedDposAccountPort::from_state(&raw);
    chain
        .apply_dpos_delegator_reward_claim(
            &mut session.dpos_state,
            &mut accounts,
            address(0x31),
            address(0xd1),
        )
        .unwrap();
    assert!(accounts.into_mutations().is_empty());
    session.dpos_state.delegator_rewards.insert(
        address(0x32),
        StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(100)),
    );
    session.dpos_state.clone()
}

struct HistoricalAuthenticatedRaw {
    rows: BTreeMap<([u8; 20], ConcreteStorageKey), Vec<u8>>,
    reads: RefCell<Vec<([u8; 20], ConcreteStorageKey)>>,
    fail_at: Option<usize>,
}
impl FinalChainNativeStateRead for HistoricalAuthenticatedRaw {
    fn raw_storage(
        &self,
        contract: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        assert!(contract == DPOS_CONTRACT_ADDRESS || contract == SLASHING_CONTRACT_ADDRESS);
        self.reads.borrow_mut().push((contract, *key));
        if self.fail_at == Some(self.reads.borrow().len()) {
            return Err(FinalChainNativeStateReadError::Invariant(
                "injected historical raw reader failure".into(),
            ));
        }
        Ok(self
            .rows
            .get(&(contract, *key))
            .cloned()
            .map_or(ConcreteRead::Absent, ConcreteRead::Present))
    }
    fn account(
        &self,
        _: [u8; 20],
    ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        panic!("zero-payout historical fixture must not read accounts")
    }
}

fn historical_partial_raw(snapshot: &DposSnapshot) -> HistoricalAuthenticatedRaw {
    HistoricalAuthenticatedRaw {
        rows: canonical_concrete_precompile_storage(snapshot, true)
            .unwrap()
            .into_iter()
            .map(|((contract, key), rows)| {
                (
                    (contract, ConcreteStorageKey(key)),
                    rows.into_iter().next().expect("self-owned canonical row"),
                )
            })
            .collect(),
        reads: RefCell::new(Vec::new()),
        fail_at: None,
    }
}

#[path = "redelegate_reference_tests/historical.rs"]
mod historical;
#[path = "redelegate_reference_tests/staged.rs"]
mod staged;
