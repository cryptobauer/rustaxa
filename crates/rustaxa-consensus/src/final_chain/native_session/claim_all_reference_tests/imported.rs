//! Checks imported claim-all gas, order and transfer effects against the qualified claim corpus.
use super::super::prepared_transition::trie_claims;
use super::*;

#[test]
fn imported_claim_all_matches_two_ordered_claims() {
    with_claim_all_chain("imported-all", |chain| {
        let mut session = session(chain);
        let state = ReferenceState::from_snapshot(&session.dpos_state);
        let req = request();
        let quote = session.prepare(&req, &state).unwrap();
        let expected = session.invoke(&req, quote, &state).unwrap();
        let (gas, PreparedKind::SelectedCustody(transaction)) =
            trie_claims::prepare(chain, &req, &state).unwrap()
        else {
            panic!("funded claim-all failed admission")
        };
        assert_eq!(gas, quote.required_gas);
        let actual = trie_claims::execute(
            chain,
            chain.dpos_validator_maximum_stake.as_u256(),
            &req,
            &transaction,
            quote,
            &state,
        )
        .unwrap();
        assert_eq!(actual, expected);
        let count_only = CountOnlyState {
            inner: &state,
            count_key: custody::iterable_count_key(&custody::delegator_validators_prefix(
                req.caller,
            )),
            reads: RefCell::default(),
        };
        let mut underfunded = req;
        underfunded.supplied_gas = 89999.into();
        let (gas, kind) = trie_claims::prepare(chain, &underfunded, &count_only).unwrap();
        assert_eq!(gas.as_u64(), 90000);
        assert!(matches!(kind, PreparedKind::InsufficientGas));
        assert_eq!(count_only.reads.borrow().len(), 1);
    });
}

#[test]
fn imported_claim_all_historical_page_and_retired_selector() {
    with_claim_all_chain_config(
        "imported-batch",
        |rewards, _| {
            rewards.fix_claim_all_block_num = 3.into();
            rewards.aspen_part_one_period = 3.into();
        },
        |chain| {
            let session = session(chain);
            let state = ReferenceState::from_snapshot(&session.dpos_state);
            let mut req = legacy_request();
            req.input[4] = 0xff;
            req.input[35] = 1;
            let (gas, PreparedKind::SelectedCustody(transaction)) =
                trie_claims::prepare(chain, &req, &state).unwrap()
            else {
                panic!("batch admission failed")
            };
            assert_eq!(gas.as_u64(), 45000);
            let quote = FinalChainNativeGasQuote {
                invocation: req.id,
                required_gas: gas,
            };
            let FinalChainNativeInvocationResult::Completed(actual) = trie_claims::execute(
                chain,
                chain.dpos_validator_maximum_stake.as_u256(),
                &req,
                &transaction,
                quote,
                &state,
            )
            .unwrap() else {
                panic!("batch failed")
            };
            assert_eq!(actual.output, abi_word_from_bool(true));
            assert!(actual.raw_mutations.is_empty() && actual.logs.is_empty());
            req.period = 3.into();
            let (gas, kind) = trie_claims::prepare(chain, &req, &state).unwrap();
            assert_eq!(gas, FinalChainGas::ZERO);
            assert!(
                matches!(kind,PreparedKind::AbiFailure(s) if s=="no method with id: 0x09b72e00")
            );
        },
    );
}
