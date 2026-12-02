use super::*;

#[test]
fn rewarded_partial_all_raw_and_account_faults_abort_and_fresh_retry_matches() {
    let case = reward_case();
    let (chain, storage, path) = reward_chain();
    let (mut session, state) = reward_setup(&chain, &case);
    let request = reward_request(&case);
    let out = completed(reward_invoke(&mut session, &state, &request).unwrap());
    assert_reward_outcome(&out, &case);
    let reads = state.reads.borrow().len();
    let keys = state
        .reads
        .borrow()
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    let present=keys.iter().copied().filter(|key|matches!(state.physical_read(DPOS_CONTRACT_ADDRESS,*key),ConcreteRead::Present(ref v) if !v.is_empty())).collect::<Vec<_>>();
    let raw_faults = reads + keys.len() + present.len();
    let mut caller_authority_failures_after_debit = 0;
    for fault in 0..raw_faults + 4 {
        let (mut session, mut state) = reward_setup(&chain, &case);
        let before = session.dpos_state.clone();
        let accounts = state.accounts.clone();
        if fault < reads {
            state.fail_raw = Some(fault + 1)
        } else if fault < reads + keys.len() {
            state.corrupt_raw = Some(*keys.iter().nth(fault - reads).unwrap())
        } else if fault < raw_faults {
            state.missing_raw = Some(present[fault - reads - keys.len()]);
        } else {
            match fault - raw_faults {
                0 => state.fail_account = Some(DPOS_CONTRACT_ADDRESS),
                1 => state.fail_account = Some(address(0xd1)),
                2 => {
                    state
                        .accounts
                        .get_mut(&DPOS_CONTRACT_ADDRESS)
                        .unwrap()
                        .balance = BigInt::from(395)
                }
                _ => state.accounts.get_mut(&address(0xd1)).unwrap().exists = false,
            }
        }
        assert!(
            reward_invoke(&mut session, &state, &request).is_err(),
            "fault{fault}"
        );
        assert_eq!(session.dpos_state, before);
        assert!(session.aborted && session.prepared.is_none());
        assert_eq!(session.next_sequence, 0);
        assert!(state.overlay.borrow().is_empty());
        if state.account_reads.borrow().len() == 2 {
            caller_authority_failures_after_debit += 1;
        }
        // Reader facts are never mutated; scratch balances are discarded on errors.
        if fault < raw_faults + 2 {
            assert_eq!(state.accounts, accounts);
        }
        assert!(reward_invoke(&mut session, &state, &request).is_err());
        let (mut retry, clean) = reward_setup(&chain, &case);
        assert_reward_outcome(
            &completed(reward_invoke(&mut retry, &clean, &request).unwrap()),
            &case,
        );
    }
    assert_eq!(caller_authority_failures_after_debit, 2);
    println!(
        "rewarded-partial {reads} reader faults, {} raw corruptions,{} missingrows,4accountfaults;all fresh retries;{caller_authority_failures_after_debit} caller authority failures after staged native debit",
        keys.len(),
        present.len()
    );
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn rewarded_partial_normal_preflight_failure_never_reads_accounts() {
    let case = reward_case();
    let (chain, storage, path) = reward_chain();
    for amount in [1001u64, 950] {
        let (mut session, state) = reward_setup(&chain, &case);
        let before = session.dpos_state.clone();
        let mut request = reward_request(&case);
        request.input[68..100].copy_from_slice(&U256::from(amount).to_big_endian());
        let out = completed(reward_invoke(&mut session, &state, &request).unwrap());
        assert!(matches!(
            out.status,
            FinalChainNativeStatus::ContractFailure { .. }
        ));
        assert!(
            out.raw_mutations.is_empty() && out.account_mutations.is_empty() && out.logs.is_empty()
        );
        assert!(state.account_reads.borrow().is_empty());
        assert_eq!(session.dpos_state, before);
    }
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn rewarded_partial_excludes_unmeasured_shapes_without_accounts_or_state_advancement() {
    let case = reward_case();
    let (mut chain, storage, path) = reward_chain();
    for shape in 0..22 {
        let (mut session, state) = reward_setup(&chain, &case);
        let mut request = reward_request(&case);
        match shape {
            0 => session.dpos_state.delegation_ledger_history_complete = false,
            1 => {
                session
                    .dpos_state
                    .redelegate_same_validator_history_complete = false
            }
            2 => {
                session
                    .dpos_state
                    .redelegate_same_validator_corruption
                    .insert(address(0x31));
            }
            3 => session.pending_period = 3.into(),
            4 => session.pending_period = 1.into(),
            5 => request.input[68..100].copy_from_slice(&U256::from(1000).to_big_endian()),
            6 => request.input[68..100].fill(0),
            7 => {
                session.dpos_state.delegator_rewards.insert(
                    address(0x32),
                    StoredDposTokenAmount::canonical_after_mutation(U256::from(1).into()),
                );
            }
            8 => {
                session.dpos_state.commission_rewards.insert(
                    address(0x32),
                    StoredDposTokenAmount::canonical_after_mutation(U256::from(1).into()),
                );
            }
            9 => {
                session.dpos_state.commission_rewards.remove(&address(0x31));
            }
            10 => {
                session
                    .dpos_state
                    .validator_reward_per_stake
                    .insert(address(0x31), StoredDposRewardIndex::default());
            }
            11 => {
                session
                    .dpos_state
                    .delegation_reward_cursors
                    .get_mut(&address(0x31))
                    .unwrap()
                    .remove(&address(0xa1));
            }
            12 => {
                session
                    .dpos_state
                    .validator_metadata
                    .get_mut(&address(0x32))
                    .unwrap()
                    .owner = address(0xa2)
            }
            13 => {
                session
                    .dpos_state
                    .validator_metadata
                    .get_mut(&address(0x31))
                    .unwrap()
                    .owner = address(0xd1)
            }
            14 => session
                .dpos_state
                .delegator_validators
                .get_mut(&address(0xa1))
                .unwrap()
                .reverse(),
            15 => session.dpos_state.validator_order.reverse(),
            16 => {
                session
                    .dpos_state
                    .undelegations
                    .entry(address(0xa1))
                    .or_default();
            }
            17 => {
                session
                    .dpos_state
                    .undelegations_v2
                    .entry(address(0xa1))
                    .or_default();
            }
            18 => {
                session
                    .dpos_state
                    .undelegation_v2_last_ids
                    .insert(address(0xa1), 1);
            }
            19 => {
                session
                    .dpos_state
                    .slashing_jail_blocks
                    .insert(address(0x31), 0);
            }
            20 => {
                session
                    .dpos_state
                    .slashing_double_voting_proofs
                    .insert([0x81; 32]);
            }
            _ => {
                session.dpos_state.delegator_rewards.insert(
                    address(0x33),
                    StoredDposTokenAmount::canonical_after_mutation(U256::from(1).into()),
                );
            }
        }
        request.period = session.pending_period;
        let before = session.dpos_state.clone();
        assert!(
            reward_invoke(&mut session, &state, &request).is_err(),
            "shape{shape}"
        );
        assert_eq!(session.dpos_state, before);
        assert!(session.aborted && session.prepared.is_none());
        assert_eq!(session.next_sequence, 0);
        assert!(state.account_reads.borrow().is_empty() && state.overlay.borrow().is_empty());
    }
    for fork in 0..5 {
        let (session, state) = reward_setup(&chain, &case);
        let before = session.dpos_state.clone();
        drop(session);
        let original = chain.rewards_config.clone();
        let ficus = chain.ficus_activation_period;
        match fork {
            0 => chain.rewards_config.magnolia_period = FinalChainBlockNumber::MAX,
            1 => chain.rewards_config.aspen_part_one_period = FinalChainBlockNumber::MAX,
            2 => chain.rewards_config.aspen_part_two_period = 2.into(),
            3 => chain.rewards_config.fix_redelegate_block_num = 2.into(),
            _ => chain.ficus_activation_period = FinalChainBlockNumber::MAX,
        }
        let mut session = chain.begin_native_session(1.into(), 0.into()).unwrap();
        session.pending_period = 2.into();
        session.dpos_state = before.clone();
        let result = reward_invoke(&mut session, &state, &reward_request(&case));
        assert!(result.is_err(), "fork{fork}");
        assert_eq!(session.dpos_state, before);
        assert!(state.account_reads.borrow().is_empty());
        drop(session);
        chain.rewards_config = original;
        chain.ficus_activation_period = ficus;
    }
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

/// A deliberately malformed working clone fails destination serialization
/// after the real kernel completed payout. This tests the codec composition,
/// not a late reader failure through invoke (all its raw keys are cached).
#[test]
fn rewarded_partial_destination_codec_error_after_completed_payout_discards_scratch() {
    let case = reward_case();
    let (chain, storage, path) = reward_chain();
    let (session, state) = reward_setup(&chain, &case);
    let before = session.dpos_state.clone();
    let original_accounts = state.accounts.clone();
    let mut next = before.clone();
    let mut accounts = StagedDposAccountPort::from_state(&state);
    let outcome = chain
        .apply_dpos_redelegate(
            &mut next,
            &mut accounts,
            address(0xd1),
            address(0x31),
            address(0x32),
            U256::from(300).to_big_endian().to_vec(),
            2.into(),
        )
        .unwrap();
    assert_eq!(outcome.status_code, 1);
    assert_eq!(accounts.into_mutations().len(), 2);
    assert_eq!(
        log_json(
            &outcome
                .logs
                .iter()
                .map(|log| FinalChainCallLog {
                    address: log.address,
                    topics: log.topics.clone(),
                    data: log.data.clone()
                })
                .collect::<Vec<_>>()
        ),
        case["attempts"][0]["logs"]
    );
    // Corrupt only the disposable kernel result, not seed/history authority.
    next.delegations
        .get_mut(&address(0x32))
        .unwrap()
        .remove(&address(0xd1));
    let mut trace = FinalChainNativeRawTrace::new(&state);
    session
        .serialize_undelegate_principal(address(0xd1), address(0x31), &before, &next, &mut trace)
        .unwrap();
    assert!(
        session
            .serialize_delegate(address(0xd1), address(0x32), &before, &next, &mut trace)
            .is_err()
    );
    let scratch = trace.finish();
    assert_eq!(
        write_json(&scratch),
        serde_json::Value::Array(
            case["attempts"][0]["ordered_raw_writes"]
                .as_array()
                .unwrap()[..8]
                .to_vec()
        )
    );
    assert_eq!(session.dpos_state, before);
    assert_eq!(session.next_sequence, 0);
    assert!(state.overlay.borrow().is_empty());
    assert_eq!(state.accounts, original_accounts);
    drop(session);
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}
