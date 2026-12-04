//! Compares trie claims with each ordered write and log from the pinned Go corpus.
use super::super::prepared_transition::trie_claims;
use super::*;

#[test]
fn imported_claims_match_go_writes_logs_and_transfers() {
    let oracle = fixture();
    for name in ["delegator_accrued", "commission_accrued"] {
        with_reference_chain(name, |chain| {
            let initial = chain.begin_native_session(1.into(), 0.into()).unwrap();
            let state = ReferenceState::from_snapshot(&initial.dpos_state);
            let _session = rewarded_claim_session(chain, &state);
            let case = scenario(&oracle, name);
            for (i, tx) in case["transactions"].as_array().unwrap().iter().enumerate() {
                let request = fixture_request(2, i as u32, i as u64, tx);
                let (gas, PreparedKind::SelectedCustody(operation)) =
                    trie_claims::prepare(chain, &request, &state).unwrap()
                else {
                    panic!("claim admission failed");
                };
                assert_eq!(gas, request.supplied_gas);
                let quote = FinalChainNativeGasQuote {
                    invocation: request.id,
                    required_gas: gas,
                };
                let FinalChainNativeInvocationResult::Completed(outcome) = trie_claims::execute(
                    chain,
                    chain.dpos_validator_maximum_stake.as_u256(),
                    &request,
                    &operation,
                    quote,
                    &state,
                )
                .unwrap() else {
                    panic!("claim failed");
                };
                assert_eq!(outcome.status, FinalChainNativeStatus::Success);
                let writes = tx["ordered_raw_writes"].as_array().unwrap();
                assert_eq!(writes.len(), outcome.raw_mutations.len());
                for (expected, actual) in writes.iter().zip(&outcome.raw_mutations) {
                    assert_eq!(
                        actual.address.as_slice(),
                        hex_decode(expected["address"].as_str().unwrap())
                    );
                    assert_eq!(
                        actual.key.0.as_slice(),
                        hex_decode(expected["key"].as_str().unwrap())
                    );
                    let value = match &actual.operation {
                        FinalChainNativeRawOperation::Put(v) => v.as_bytes(),
                        FinalChainNativeRawOperation::Delete => &[],
                    };
                    assert_eq!(value, hex_decode(expected["value"].as_str().unwrap()));
                }
                let logs = tx["logs"].as_array().unwrap();
                assert_eq!(outcome.logs.len(), logs.len());
                for (expected, actual) in logs.iter().zip(&outcome.logs) {
                    assert_eq!(
                        actual.address.as_slice(),
                        hex_decode(expected["address"].as_str().unwrap())
                    );
                    assert_eq!(actual.data, hex_decode(expected["data"].as_str().unwrap()));
                    let topics = expected["topics"].as_array().unwrap();
                    assert_eq!(actual.topics.len(), topics.len());
                    for (actual, expected) in actual.topics.iter().zip(topics) {
                        assert_eq!(actual.as_slice(), hex_decode(expected.as_str().unwrap()));
                    }
                }
                state.apply_outcome(&outcome);
            }
            for (address, field) in [
                (DPOS_CONTRACT_ADDRESS, "contract_balance"),
                (OWNER, "owner_balance"),
                (DELEGATOR, "delegator_balance"),
            ] {
                assert_eq!(
                    state.account(address).unwrap().balance.to_string(),
                    case["after_claims"][field].as_str().unwrap()
                );
            }
        });
    }
}
