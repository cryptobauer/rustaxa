use super::*;

#[test]
fn nonboundary_manifest_rejects_drift_at_every_field() {
    fn visit(root: &Value, node: &Value, path: &str, cases: &mut usize) {
        let mut changed = root.clone();
        *changed.pointer_mut(path).unwrap() = if node.is_null() {
            serde_json::json!(false)
        } else {
            Value::Null
        };
        assert!(
            validate_nonboundary_input(&changed).is_err(),
            "changed {path}"
        );
        *cases += 1;
        match node {
            Value::Object(fields) => {
                let mut unknown = root.clone();
                unknown
                    .pointer_mut(path)
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("unknown_input".into(), serde_json::json!(0));
                assert!(
                    validate_nonboundary_input(&unknown).is_err(),
                    "unknown {path}"
                );
                *cases += 1;
                for (key, value) in fields {
                    let mut missing = root.clone();
                    missing
                        .pointer_mut(path)
                        .unwrap()
                        .as_object_mut()
                        .unwrap()
                        .remove(key);
                    assert!(
                        validate_nonboundary_input(&missing).is_err(),
                        "missing {path}/{key}"
                    );
                    *cases += 1;
                    let escaped = key.replace('~', "~0").replace('/', "~1");
                    visit(root, value, &format!("{path}/{escaped}"), cases);
                }
            }
            Value::Array(items) => {
                let mut extra = root.clone();
                extra
                    .pointer_mut(path)
                    .unwrap()
                    .as_array_mut()
                    .unwrap()
                    .push(Value::Null);
                assert!(validate_nonboundary_input(&extra).is_err(), "extra {path}");
                *cases += 1;
                for (index, item) in items.iter().enumerate() {
                    visit(root, item, &format!("{path}/{index}"), cases);
                }
            }
            _ => {
                let replacement = match node {
                    Value::Bool(value) => serde_json::json!(!value),
                    Value::Number(value) => {
                        serde_json::json!(value.as_u64().unwrap().wrapping_add(1))
                    }
                    Value::String(value) => serde_json::json!(format!("{value}drift")),
                    Value::Null => serde_json::json!(0),
                    _ => unreachable!(),
                };
                let mut changed = root.clone();
                *changed.pointer_mut(path).unwrap() = replacement;
                assert!(
                    validate_nonboundary_input(&changed).is_err(),
                    "value {path}"
                );
                *cases += 1;
            }
        }
    }
    let fixture = nonboundary_input();
    let mut cases = 0;
    visit(&fixture, &fixture, "", &mut cases);
    println!("nonboundary manifest drift controls: {cases}");
}

#[test]
fn empty_distribution_stream_is_a_zero_effect_nonboundary_phase() {
    with_nonboundary_reward_chain(|chain| {
        let reward_plan = nonboundary_plan(chain);
        let mut session = chain
            .begin_native_session_bound(
                reward_plan.request_id,
                1.into(),
                FinalChainBlockNumber::GENESIS,
            )
            .unwrap();
        let before = session.dpos_state.clone();
        let state = RewardState::from_snapshot(&before);
        let outcome = session.finish_rewards(&reward_plan, &state).unwrap();
        assert_eq!(outcome.total_reward, DposTokenAmount::zero());
        assert!(outcome.account_mutations.is_empty());
        assert!(outcome.raw_mutations.is_empty());
        assert_eq!(outcome.dpos_snapshot, before);
        assert_eq!(state.account_reads.get(), 0);
        let expected = vec![
            (
                (DPOS_CONTRACT_ADDRESS, concrete_storage_key(&[&[4]])),
                ConcreteRead::Present(concrete_compact_u64(300)),
            ),
            (
                (DPOS_CONTRACT_ADDRESS, concrete_storage_key(&[&[5]])),
                ConcreteRead::Present(concrete_u256_bytes(U256::from(3_000))),
            ),
        ];
        assert_eq!(*state.raw_reads.borrow(), expected);
        let expected_rewards: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/synthetic_rewards_expected.json"
        )))
        .unwrap();
        assert_eq!(expected_rewards["nonboundary"], true);
        assert_eq!(
            expected_rewards["ordered_raw_writes"],
            serde_json::json!([])
        );
        assert_eq!(expected_rewards["positive_accepted"], true);
        for counter in [
            "backend_put_attempts",
            "commit_attempts",
            "trie_mutation_attempts",
        ] {
            assert_eq!(expected_rewards[counter], 0);
        }
        let canonical = canonical_concrete_precompile_storage(&before, true).unwrap();
        let go_rows = expected_rewards["genesis_raw_rows"].as_array().unwrap();
        assert_eq!(go_rows.len(), 27);
        for row in go_rows {
            let address = fixed_hex::<20>(row["address"].as_str().unwrap());
            let key = fixed_hex::<32>(row["key"].as_str().unwrap());
            assert_eq!(
                canonical[&(address, key)][0],
                hex_decode(row["value"].as_str().unwrap())
            );
        }
        assert_eq!(canonical.len(), 29);
        // Go leaves the empty DPoS minted-token row and slashing jail-list absent.
        // These two representational rows are not exact raw snapshot parity.
        let rust_only = canonical
            .iter()
            .filter(|((address, key), _)| {
                !go_rows
                    .iter()
                    .any(|row| row["address"] == hex_bytes(address) && row["key"] == hex_bytes(key))
            })
            .collect::<Vec<_>>();
        assert_eq!(rust_only.len(), 2);
        assert!(
            rust_only
                .iter()
                .all(|((address, _), values)| (*address == DPOS_CONTRACT_ADDRESS
                    && values[0].is_empty())
                    || (*address == SLASHING_CONTRACT_ADDRESS && values[0] == vec![0xc0]))
        );
    });
}

#[test]
fn nonboundary_rewards_reject_missing_and_malformed_origins() {
    with_nonboundary_reward_chain(|chain| {
        let plan = nonboundary_plan(chain);
        for suffix in [4_u8, 5] {
            for malformed in [false, true] {
                let mut session = chain
                    .begin_native_session_bound(
                        plan.request_id,
                        1.into(),
                        FinalChainBlockNumber::GENESIS,
                    )
                    .unwrap();
                let before = session.dpos_state.clone();
                let state = RewardState::from_snapshot(&before);
                let identity = (DPOS_CONTRACT_ADDRESS, concrete_storage_key(&[&[suffix]]));
                if malformed {
                    state
                        .rows
                        .borrow_mut()
                        .insert(identity, ConcreteRead::Present(vec![0xff]));
                } else {
                    state.rows.borrow_mut().remove(&identity);
                }
                assert!(matches!(
                    session.finish_rewards(&plan, &state),
                    Err(FinalChainNativeSessionError::RawIntegrity(_))
                ));
                assert_eq!(session.dpos_state, before);
                assert_eq!(state.account_reads.get(), 0);
                assert_eq!(
                    session.finish_rewards(&plan, &state),
                    Err(FinalChainNativeSessionError::Aborted)
                );
            }
        }
    });
}

#[test]
fn nonboundary_rewards_reject_request_period_and_authority_before_reads() {
    with_nonboundary_reward_chain(|chain| {
        let plan = nonboundary_plan(chain);
        assert!(matches!(
            chain.begin_native_session_bound(
                plan.request_id,
                2.into(),
                FinalChainBlockNumber::GENESIS
            ),
            Err(FinalChainNativeSessionError::PendingPeriodMismatch)
        ));
        {
            let request = [0x75; 32];
            let period = 1_u64;
            let mut session = chain
                .begin_native_session_bound(request, period.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let before = session.dpos_state.clone();
            let state = RewardState::from_snapshot(&before);
            assert_eq!(
                session.finish_rewards(&plan, &state),
                Err(FinalChainNativeSessionError::RewardsPlanMismatch)
            );
            assert_eq!(session.dpos_state, before);
            assert!(state.raw_reads.borrow().is_empty());
            assert_eq!(state.account_reads.get(), 0);
        }
        let mut session = chain
            .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
            .unwrap();
        let state = RewardState::from_snapshot(&session.dpos_state);
        assert_eq!(
            session.finish_rewards(&plan, &state),
            Err(FinalChainNativeSessionError::UnboundRewards)
        );
        assert!(state.raw_reads.borrow().is_empty());
        let mut session = chain
            .begin_native_session_bound(plan.request_id, 1.into(), FinalChainBlockNumber::GENESIS)
            .unwrap();
        chain.rewards_stats_runtime.lock().unwrap().generation += 1;
        assert!(
            matches!(session.finish_rewards(&plan, &state), Err(FinalChainNativeSessionError::Domain(message)) if message.contains("RUNTIME_GENERATION_MISMATCH"))
        );
        assert!(state.raw_reads.borrow().is_empty());
        assert_eq!(state.account_reads.get(), 0);
    });
}

#[test]
fn zero_yield_skips_distribution_but_flushes_deferred_end_block_rows() {
    let fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/current_rewards_public.json"
    )))
    .unwrap();
    let fixture = &fixture["zero_yield_end_block"];
    assert!(fixture["distribution_return"].is_null());
    assert!(
        fixture["distribution_ordered_raw_writes"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    with_reward_chain(0, |chain| {
        let reward_plan = plan(vec![distribution_rlp(1, VALIDATOR_ONE, VALIDATOR_ONE, 11)]);
        let mut session = chain
            .begin_native_session_bound(
                reward_plan.request_id,
                1.into(),
                FinalChainBlockNumber::GENESIS,
            )
            .unwrap();
        let state = RewardState::from_snapshot(&session.dpos_state);
        let delegate = delegate_request();
        let quote = session.prepare(&delegate, &state).unwrap();
        let FinalChainNativeInvocationResult::Completed(delegate_outcome) =
            session.invoke(&delegate, quote, &state).unwrap()
        else {
            panic!("delegate fixture has sufficient gas")
        };
        assert_eq!(delegate_outcome.status, FinalChainNativeStatus::Success);
        for mutation in &delegate_outcome.raw_mutations {
            state.apply(mutation);
        }
        // The surrounding ordinary EVM frame has already transferred the
        // delegate value before terminal rewards execute.
        state.set_dpos_balance(3_100);

        let outcome = session.finish_rewards(&reward_plan, &state).unwrap();
        assert_eq!(outcome.total_reward, DposTokenAmount::zero());
        assert!(outcome.account_mutations.is_empty());
        assert_eq!(outcome.raw_mutations.len(), 2);
        assert!(matches!(
            outcome.boundaries.last().unwrap().phase,
            FinalChainNativeRewardsPhase::SlashingCleanup
        ));
        let mut raw = 0;
        let mut ordinary = 0;
        for boundary in &outcome.boundaries {
            assert_eq!(boundary.raw_start, raw);
            assert_eq!(boundary.ordinary_start, ordinary);
            assert!(boundary.raw_end >= raw && boundary.ordinary_end >= ordinary);
            raw = boundary.raw_end;
            ordinary = boundary.ordinary_end;
        }
        assert_eq!(raw, outcome.raw_mutations.len());
        assert_eq!(ordinary, outcome.account_mutations.len());
        let expected = fixture["end_block_ordered_raw_writes"].as_array().unwrap();
        for (actual, expected) in outcome.raw_mutations.iter().zip(expected) {
            assert_eq!(hex_bytes(actual.address), expected["address"]);
            assert_eq!(hex_bytes(actual.key.0), expected["key"]);
            assert_eq!(hex_bytes(mutation_value(actual)), expected["value"]);
        }
        assert_eq!(
            outcome
                .raw_mutations
                .iter()
                .map(|mutation| mutation.expected.clone())
                .collect::<Vec<_>>(),
            vec![
                ConcreteRead::Present(vec![0x01, 0x2c]),
                ConcreteRead::Present(vec![0x0b, 0xb8]),
            ]
        );
        assert_eq!(
            outcome.dpos_snapshot.total_stakes[&VALIDATOR_ONE].as_u256(),
            U256::from(1_100)
        );
        assert_eq!(outcome.dpos_snapshot.total_vote_count, 310);
        assert!(matches!(
            outcome.dpos_snapshot.aspen_supply_state,
            AspenSupplyState::Unmigrated { .. }
        ));
    });
}
