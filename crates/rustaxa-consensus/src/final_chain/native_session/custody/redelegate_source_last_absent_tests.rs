//! Actual source-last genesis full removal: ordered parity and atomicity.
use super::*;
fn swap_append_chain() -> (FinalChain, Arc<Storage>, std::path::PathBuf) {
    let path = crate::test_paths::new_path("redelegate-composition");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let chain = FinalChain::new_with_rewards_config_and_ficus_activation(
        storage.clone(),
        1_000_000.into(),
        0,
        crate::FinalChainGenesisAllocation {
            accounts: Vec::new(),
            validators: [0x33, 0x31, 0x32]
                .into_iter()
                .map(|validator| GenesisValidator {
                    address: address(validator),
                    vrf_key: [match validator {
                        0x31 => 0x44,
                        0x32 => 0x55,
                        _ => 0x66,
                    }; 32],
                    total_stake: U256::from(if validator != 0x32 { 2000 } else { 1000 })
                        .to_big_endian()
                        .to_vec(),
                    delegations: vec![(address(0xa1), U256::from(1000).to_big_endian().to_vec())]
                        .into_iter()
                        .chain(
                            (validator != 0x32).then_some((
                                address(0xd1),
                                U256::from(1000).to_big_endian().to_vec(),
                            )),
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
            yield_percentage: 0,
            ..Default::default()
        },
        0.into(),
    )
    .unwrap();
    (chain, storage, path)
}

fn assert_facts(snapshot: &DposSnapshot, facts: &Value) {
    for owner in [address(0xd1), address(0xa1)] {
        let members = snapshot
            .delegator_validators
            .get(&owner)
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            json!(members.iter().map(|member| hex(member)).collect::<Vec<_>>()),
            facts["memberships"][hex(&owner)]
        );
        for validator in [address(0x31), address(0x32), address(0x33)] {
            let row = &facts["delegations"][format!("{}/{}", hex(&owner), hex(&validator))];
            if row.is_null() {
                assert!(delegation(snapshot, validator, owner).is_none());
                assert!(matches!(
                    snapshot
                        .reward_reference_graph
                        .read_cursor(&validator, &owner),
                    Err(DposRewardGraphError::MissingCursor { .. })
                ));
                assert!(
                    snapshot
                        .delegation_reward_cursors
                        .get(&validator)
                        .is_none_or(|rows| !rows.contains_key(&owner))
                );
            } else {
                assert_eq!(
                    delegation(snapshot, validator, owner).unwrap().to_string(),
                    row["stake"]
                );
                assert_eq!(
                    snapshot
                        .reward_reference_graph
                        .read_cursor(&validator, &owner)
                        .unwrap(),
                    row["last_updated"].as_u64().unwrap()
                );
            }
        }
    }
}

fn assert_aborted(session: &FinalChainNativeSession<'_>, before: &DposSnapshot, sequence: u64) {
    assert_eq!(&session.dpos_state, before);
    assert_eq!(session.next_sequence, sequence);
    assert!(session.aborted && session.prepared.is_none());
}

fn oracle_case() -> Value {
    let public: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/native_redelegate_source_last_absent/public.json"
    )))
    .unwrap();
    public["cases"][0].clone()
}
fn request(case: &Value, attempt: usize, sequence: u64) -> FinalChainNativeRequest {
    let mut request = staged_request(case, sequence);
    request.input = unhex(case["attempts"][attempt]["input"].as_str().unwrap());
    request
}
fn raw_view(view: &Value) -> AuthenticatedRaw {
    let mut raw = AuthenticatedRaw::from_attempt(&json!({"ordered_reads":[]}));
    for (key, row) in view.as_object().unwrap() {
        if row["present"] == true {
            raw.rows.insert(
                ConcreteStorageKey(unhex(key).try_into().unwrap()),
                unhex(row["value"].as_str().unwrap()),
            );
        }
    }
    raw
}
fn invoke(
    session: &mut FinalChainNativeSession<'_>,
    request: &FinalChainNativeRequest,
    raw: &AuthenticatedRaw,
) -> FinalChainNativeOutcome {
    let quote = session.prepare(request, raw).unwrap();
    assert_eq!(quote.required_gas.as_u64(), 80000);
    let outcome = completed(session.invoke(request, quote, raw).unwrap());
    assert_eq!(outcome.gas_used.as_u64(), 80000);
    outcome
}

fn setup<'a>(
    chain: &'a FinalChain,
    case: &Value,
    mode: u8,
) -> (FinalChainNativeSession<'a>, AuthenticatedRaw, usize, u64) {
    let mut session = chain.begin_native_session(1.into(), 0.into()).unwrap();
    let mut raw = raw_view(&case["attempts"][0]["raw_before"]);
    if mode == 1 {
        let result = invoke(&mut session, &request(case, 0, 0), &raw);
        raw.apply(&result.raw_mutations);
    }
    raw.reads.borrow_mut().clear();
    (session, raw, mode as usize, mode as u64)
}

#[test]
fn redelegate_source_last_absent_explicit_zero_indices_match_genesis_omission() {
    let case = oracle_case();
    let (chain, storage, path) = swap_append_chain();
    let (mut session, raw, _, _) = setup(&chain, &case, 0);
    assert!(session.dpos_state.validator_reward_per_stake.is_empty());
    for validator in [address(0x31), address(0x32), address(0x33)] {
        session
            .dpos_state
            .validator_reward_per_stake
            .insert(validator, Vec::<u8>::new().into());
    }
    let outcome = invoke(&mut session, &request(&case, 0, 0), &raw);
    assert_eq!(outcome.status, FinalChainNativeStatus::Success);
    assert_eq!(
        write_json(&outcome.raw_mutations),
        case["attempts"][0]["ordered_raw_writes"]
    );
    assert_eq!(log_json(&outcome.logs), case["attempts"][0]["logs"]);
    assert_facts(&session.dpos_state, &case["facts_after"]);
    drop(session);
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn redelegate_source_last_absent_wrong_intermediate_is_atomic() {
    let case = oracle_case();
    let (chain, storage, path) = swap_append_chain();
    let (session, raw, _, _) = setup(&chain, &case, 0);
    let before = session.dpos_state.clone();
    let original = raw.rows.clone();
    let mut next = before.clone();
    let mut accounts = StagedDposAccountPort::new([]).unwrap();
    chain
        .apply_dpos_redelegate(
            &mut next,
            &mut accounts,
            address(0xd1),
            address(0x31),
            address(0x32),
            U256::from(1000).to_big_endian().to_vec(),
            1.into(),
        )
        .unwrap();
    let mut trace = FinalChainNativeRawTrace::new(&raw);
    session
        .serialize_undelegate_principal(address(0xd1), address(0x31), &before, &next, &mut trace)
        .unwrap();
    assert!(matches!(
        session.serialize_delegate(address(0xd1), address(0x32), &before, &next, &mut trace),
        Err(FinalChainNativeSessionError::RawIntegrity(_))
    ));
    drop(trace);
    assert_eq!(session.dpos_state, before);
    assert_eq!(session.next_sequence, 0);
    assert_eq!(raw.rows, original);
    drop(session);
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn redelegate_source_last_absent_cold_warm_auth_failure_is_atomic() {
    let case = oracle_case();
    let (chain, storage, path) = swap_append_chain();
    let committed = chain.dpos_snapshot(0.into()).unwrap();
    for mode in 0..2 {
        let (mut probe, raw, attempt, seq) = setup(&chain, &case, mode);
        let out = invoke(&mut probe, &request(&case, attempt, seq), &raw);
        assert_eq!(
            out.status,
            if mode == 0 {
                FinalChainNativeStatus::Success
            } else {
                FinalChainNativeStatus::ContractFailure {
                    error: "Delegation does not exist".into(),
                }
            }
        );
        let keys = raw.reads.borrow().clone();
        assert_eq!(
            keys.iter().collect::<std::collections::BTreeSet<_>>().len(),
            keys.len()
        );
        println!(
            "current-source mode={mode}: {} unique Rust auth keys",
            keys.len()
        );
        for (index, key) in keys.iter().enumerate() {
            for read_error in [false, true] {
                let (mut session, mut raw, attempt, seq) = setup(&chain, &case, mode);
                let before = session.dpos_state.clone();
                if read_error {
                    raw.fail_at = Some(index + 1);
                } else {
                    raw.rows.insert(*key, vec![0xff]);
                }
                let backing = raw.rows.clone();
                let req = request(&case, attempt, seq);
                let quote = session.prepare(&req, &raw).unwrap();
                let error = session.invoke(&req, quote, &raw).unwrap_err();
                assert!(
                    if read_error {
                        matches!(error, FinalChainNativeSessionError::StateRead(_))
                    } else {
                        matches!(error, FinalChainNativeSessionError::RawIntegrity(_))
                    },
                    "mode={mode} {key:?} {error:?}"
                );
                assert_aborted(&session, &before, seq);
                assert_eq!(raw.rows, backing);
                assert!(session.prepare(&req, &raw).is_err());
                assert_eq!(chain.dpos_snapshot(0.into()).unwrap(), committed);
                assert_eq!(chain.last_block_number_typed().unwrap(), 0.into());
                let (mut retry, retry_raw, attempt, seq) = setup(&chain, &case, mode);
                let result = invoke(&mut retry, &request(&case, attempt, seq), &retry_raw);
                assert_eq!(
                    write_json(&result.raw_mutations),
                    case["attempts"][attempt]["ordered_raw_writes"]
                        .as_array()
                        .cloned()
                        .map(Value::Array)
                        .unwrap_or_else(|| json!([]))
                );
            }
        }
    }
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[path = "redelegate_source_last_absent_tests/predicate.rs"]
mod predicate;
