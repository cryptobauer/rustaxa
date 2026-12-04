//! Compares imported execution with pinned Go precompile write and log traces.
use super::*;
use crate::final_chain::native_session::tests::hex_decode;
use crate::final_chain::native_session::{
    cancel_custody_reference_tests as cancel, v1_custody_reference_tests as v1,
};
use serde_json::Value;

fn bytes(field: &Value) -> Vec<u8> {
    hex_decode(field.as_str().unwrap())
}

fn config() -> RetainedDposConfig {
    RetainedDposConfig {
        eligibility_balance_threshold: 100.into(),
        vote_eligibility_balance_step: 10.into(),
        validator_maximum_stake: 1_000_000.into(),
        minimum_deposit: 1.into(),
        delegation_locking_period: 2,
    }
}
fn check(
    chain: &FinalChain,
    request: &FinalChainNativeRequest,
    state: &dyn FinalChainNativeStateRead,
    expected: &Value,
    policy: RetainedDposConfig,
) -> FinalChainNativeOutcome {
    let (gas, kind) = prepare(chain, request, state).unwrap();
    let PreparedKind::SelectedCustody(transaction) = kind else {
        panic!("unexpected custody admission")
    };
    let quote = FinalChainNativeGasQuote {
        invocation: request.id,
        required_gas: gas,
    };
    let (result, delta) = run(chain, policy, request, transaction, quote, state).unwrap();
    let FinalChainNativeInvocationResult::Completed(outcome) = result else {
        panic!("expected completed custody call")
    };
    let error = match &outcome.status {
        FinalChainNativeStatus::Success => String::new(),
        FinalChainNativeStatus::ContractFailure { error } => {
            assert_eq!(delta, TrieStakeDelta::default());
            error.clone()
        }
    };
    assert_eq!(error, expected["execution_error"].as_str().unwrap());
    assert_eq!(outcome.output, bytes(&expected["output"]));
    let logs = expected["logs"].as_array().map_or(&[][..], Vec::as_slice);
    assert_eq!(outcome.logs.len(), logs.len());
    for (log, reference) in outcome.logs.iter().zip(logs) {
        assert_eq!(log.address.as_slice(), bytes(&reference["address"]));
        assert_eq!(log.data, bytes(&reference["data"]));
        let topics = reference["topics"].as_array().unwrap();
        assert_eq!(log.topics.len(), topics.len());
        for (a, b) in log.topics.iter().zip(topics) {
            assert_eq!(a.as_slice(), bytes(b));
        }
    }
    let writes = expected["ordered_raw_writes"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    assert_eq!(outcome.raw_mutations.len(), writes.len());
    for (row, reference) in outcome.raw_mutations.iter().zip(writes) {
        let value = match &row.operation {
            FinalChainNativeRawOperation::Delete => &[][..],
            FinalChainNativeRawOperation::Put(v) => v.as_bytes(),
        };
        assert_eq!(row.address.as_slice(), bytes(&reference["address"]));
        assert_eq!(row.key.0.as_slice(), bytes(&reference["key"]));
        assert_eq!(value, bytes(&reference["value"]));
    }
    outcome
}
#[test]
fn stake_queues_match_go_through_fork_boundaries() {
    for (corpus, v1_calls) in [(v1::fixture(), true), (cancel::fixture(), false)] {
        for scenario in corpus["scenarios"].as_array().unwrap() {
            let run_scenario = |chain: &FinalChain| {
                let session = chain.begin_native_session(1.into(), 0.into()).unwrap();
                let state = cancel::ReferenceState::from_snapshot(&session.dpos_state);
                for (i, tx) in scenario["transactions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .enumerate()
                {
                    let name = tx["name"].as_str().unwrap();
                    let period = if matches!(name, "mature_confirm" | "missing_confirm") {
                        scenario["unlock_period"].as_u64().unwrap()
                    } else {
                        1
                    };
                    let request = if v1_calls {
                        v1::fixture_request(period, i as u32, i as u64, scenario, tx)
                    } else {
                        cancel::fixture_request(period, i as u32, i as u64, scenario, tx)
                    };
                    let outcome = check(chain, &request, &state, tx, config());
                    state.apply_raw(&outcome);
                    state.apply_accounts(&outcome.account_mutations);
                }
            };
            if v1_calls {
                v1::with_reference_chain(scenario, run_scenario)
            } else {
                cancel::with_reference_chain(scenario, run_scenario)
            }
        }
    }
}

struct GoRows<'a>(&'a Value);
impl FinalChainNativeStateRead for GoRows<'_> {
    fn account(
        &self,
        address: Address,
    ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        for (key, value) in self.0["accounts_before"].as_object().unwrap() {
            if hex_decode(key) == address {
                return Ok(FinalChainNativeAccount {
                    exists: true,
                    nonce: FinalChainNonce::from_u64(
                        value["nonce"].as_str().unwrap().parse().unwrap(),
                    ),
                    balance: value["balance"].as_str().unwrap().parse().unwrap(),
                });
            }
        }
        Err(FinalChainNativeStateReadError::Invariant(
            "missing Go account".into(),
        ))
    }
    fn raw_storage(
        &self,
        address: Address,
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        assert_eq!(address, DPOS_CONTRACT_ADDRESS);
        for (field, row) in self.0["raw_before"].as_object().unwrap() {
            if hex_decode(field) == key.0 {
                return Ok(if row["present"] == true {
                    ConcreteRead::Present(bytes(&row["value"]))
                } else {
                    ConcreteRead::Absent
                });
            }
        }
        for read in self.0["ordered_reads"].as_array().unwrap() {
            if bytes(&read["key"]) == key.0 {
                return Ok(if read["present"] == true {
                    ConcreteRead::Present(bytes(&read["value"]))
                } else {
                    ConcreteRead::Absent
                });
            }
        }
        Err(FinalChainNativeStateReadError::Invariant(format!(
            "missing Go raw row {:?}",
            key.0
        )))
    }
}

#[test]
fn redelegation_matches_go_reward_and_membership_writes() {
    let forks = &v1::fixture()["scenarios"][0];
    v1::with_reference_chain(forks, |chain| {
        for (name, period) in [
            ("native_redelegate_both_current_four", 1),
            ("native_redelegate_both_current_three", 1),
            ("native_redelegate_existing_current", 1),
            ("native_redelegate_reward", 2),
            ("native_redelegate_current_source", 1),
            ("native_redelegate_source_last_absent", 1),
            ("native_redelegate_source_last_current", 1),
        ] {
            let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(name)
                .join("public.json");
            let corpus: Value = serde_json::from_slice(&std::fs::read(corpus).unwrap()).unwrap();
            for case in corpus["cases"].as_array().unwrap() {
                for tx in case["attempts"].as_array().unwrap() {
                    let request = FinalChainNativeRequest {
                        id: FinalChainNativeInvocationId {
                            transaction: 0.into(),
                            sequence: 0,
                        },
                        period: period.into(),
                        depth: 1,
                        kind: FinalChainNativeCallKind::Call,
                        is_static: false,
                        caller: bytes(tx.get("caller").unwrap_or(&case["caller"]))
                            .try_into()
                            .unwrap(),
                        contract: DPOS_CONTRACT_ADDRESS,
                        state_address: DPOS_CONTRACT_ADDRESS,
                        value: FinalChainNativeValue::default(),
                        input: bytes(tx.get("input").unwrap_or(&case["input"])),
                        supplied_gas: 80_000.into(),
                    };
                    let mut policy = config();
                    policy.minimum_deposit = 100.into();
                    let state = GoRows(tx);
                    check(chain, &request, &state, tx, policy);
                }
            }
        }
    });
}

#[test]
fn short_staking_arguments_fail_at_the_first_missing_abi_word() {
    let corpus = v1::fixture();
    let scenario = &corpus["scenarios"][0];
    v1::with_reference_chain(scenario, |chain| {
        let session = chain.begin_native_session(1.into(), 0.into()).unwrap();
        let state = cancel::ReferenceState::from_snapshot(&session.dpos_state);
        let mut request = v1::fixture_request(1, 0, 0, scenario, &scenario["transactions"][0]);
        request.supplied_gas = 100_000.into();
        for (selector, words) in [
            (DPOS_DELEGATE_SELECTOR, 1),
            (DPOS_UNDELEGATE_SELECTOR, 2),
            (DPOS_CONFIRM_UNDELEGATE_SELECTOR, 1),
            (DPOS_CANCEL_UNDELEGATE_SELECTOR, 1),
            (DPOS_UNDELEGATE_V2_SELECTOR, 2),
            (DPOS_CONFIRM_UNDELEGATE_V2_SELECTOR, 2),
            (DPOS_CANCEL_UNDELEGATE_V2_SELECTOR, 2),
            (DPOS_REDELEGATE_SELECTOR, 3),
        ] {
            for len in [0, 31, 32, 63, 64, 95]
                .into_iter()
                .filter(|len| *len < words * 32)
            {
                request.input = selector.to_vec();
                request.input.resize(4 + len, 0);
                let (_, kind) = prepare(chain, &request, &state).unwrap();
                let PreparedKind::AbiFailure(message) = kind else {
                    panic!("expected malformed calldata")
                };
                let required = 32 * (len / 32 + 1);
                assert_eq!(
                    message,
                    format!(
                        "abi: cannot marshal in to go type: length insufficient {len} require {required}"
                    )
                );
            }
        }
    });
}
