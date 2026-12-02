//! Actual full/existing current nodes: source-copy restoration and local atomicity.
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
                            address(0xaa),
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
            yield_percentage: 0,
            ..Default::default()
        },
        0.into(),
    )
    .unwrap();
    (chain, storage, path)
}

fn assert_facts(snapshot: &DposSnapshot, facts: &Value) {
    for owner in [address(0xaa), address(0xa1)] {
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
        "/tests/fixtures/native_redelegate_both_current_three/public.json"
    )))
    .unwrap();
    public["cases"][0].clone()
}
fn request(case: &Value, attempt: usize, sequence: u64) -> FinalChainNativeRequest {
    let mut request = staged_request(case, sequence);
    request.input = unhex(case["attempts"][attempt]["input"].as_str().unwrap());
    request.caller = unhex(case["attempts"][attempt]["caller"].as_str().unwrap())
        .try_into()
        .unwrap();
    request
}
fn raw_view(view: &Value, case: &Value) -> AuthenticatedRaw {
    let mut raw = AuthenticatedRaw::from_attempt(&json!({"ordered_reads":[]}));
    for (key, row) in view.as_object().unwrap() {
        if row["present"] == true {
            raw.rows.insert(
                ConcreteStorageKey(unhex(key).try_into().unwrap()),
                unhex(row["value"].as_str().unwrap()),
            );
        }
    }
    // Complete Go rows retain actual immutable genesis0 owner versions. These
    // rows were never changed by any real prefix/target; do not guess their bytes.
    for validator in [address(0x31), address(0x32)] {
        let key = validator_owner_key(validator);
        assert!(case["attempts"].as_array().unwrap().iter().all(|a| {
            a["ordered_raw_writes"]
                .as_array()
                .into_iter()
                .flatten()
                .all(|w| w["key"] != hex(&key.0))
        }));
        let prefix = rustaxa_storage::storage_version_prefix(DPOS_CONTRACT_ADDRESS, key);
        let physical = rustaxa_storage::versioned_key(prefix, 0.into());
        let row = case["committed_rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["column"] == 4 && row["key"] == hex(&physical))
            .unwrap();
        raw.rows.insert(key, unhex(row["value"].as_str().unwrap()));
    }

    raw
}
fn assert_raw(raw: &AuthenticatedRaw, view: &Value) {
    for (key, row) in view.as_object().unwrap() {
        let key = ConcreteStorageKey(unhex(key).try_into().unwrap());
        let value = raw.rows.get(&key).filter(|value| !value.is_empty());
        assert_eq!(value.is_some(), row["present"] == true, "{key:?}");
        assert_eq!(
            value.cloned().unwrap_or_default(),
            unhex(row["value"].as_str().unwrap())
        );
    }
}
fn invoke(
    session: &mut FinalChainNativeSession<'_>,
    request: &FinalChainNativeRequest,
    raw: &AuthenticatedRaw,
) -> FinalChainNativeOutcome {
    let quote = session.prepare(request, raw).unwrap();
    completed(session.invoke(request, quote, raw).unwrap())
}

/// Cold state is derived only from real successful prefixes, not edited counts.
fn setup<'a>(
    chain: &'a FinalChain,
    case: &Value,
    attempt: usize,
    warm: bool,
) -> (FinalChainNativeSession<'a>, AuthenticatedRaw, u64) {
    let mut session = chain.begin_native_session(1.into(), 0.into()).unwrap();
    let mut raw = raw_view(&case["attempts"][0]["raw_before"], case);
    for prefix in 0..attempt {
        let out = invoke(&mut session, &request(case, prefix, prefix as u64), &raw);
        assert_eq!(
            write_json(&out.raw_mutations),
            case["attempts"][prefix]["ordered_raw_writes"]
        );
        assert_eq!(log_json(&out.logs), case["attempts"][prefix]["logs"]);
        raw.apply(&out.raw_mutations);
        assert_raw(&raw, &case["attempts"][prefix]["raw_after"]);
        assert_facts(
            &session.dpos_state,
            &case["attempts"][prefix]["facts_after"],
        );
    }
    let seq = if warm { attempt as u64 } else { 0 };
    if !warm {
        let state = session.dpos_state.clone();
        drop(session);
        session = chain.begin_native_session(1.into(), 0.into()).unwrap();
        session.dpos_state = state;
        raw = raw_view(&case["attempts"][attempt]["raw_before"], case);
    }
    raw.reads.borrow_mut().clear();
    (session, raw, seq)
}

#[path = "redelegate_both_current_three_tests/authority.rs"]
mod authority;
#[path = "redelegate_both_current_three_tests/faults.rs"]
mod faults;
