use super::*;

#[test]
fn redelegate_both_current_three_every_prefix_target_cold_warm_fault_is_atomic() {
    let case = oracle_case();
    let (chain, storage, path) = swap_append_chain();
    let committed = chain.dpos_snapshot(0.into()).unwrap();
    let mut failures = 0;
    for attempt in 0..3 {
        for warm in [false, true] {
            let (mut probe, raw, seq) = setup(&chain, &case, attempt, warm);
            let outcome = invoke(&mut probe, &request(&case, attempt, seq), &raw);
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            let keys = raw.reads.borrow().clone();
            assert_eq!(
                keys.iter().collect::<std::collections::BTreeSet<_>>().len(),
                keys.len()
            );
            println!(
                "both-current-three attempt={attempt} warm={warm}: {} authentication keys",
                keys.len()
            );
            for (index, key) in keys.iter().enumerate() {
                for read_error in [false, true] {
                    let (mut session, mut raw, seq) = setup(&chain, &case, attempt, warm);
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
                        "{attempt} {warm} {key:?} {error:?}"
                    );
                    assert_aborted(&session, &before, seq);
                    assert_eq!(raw.rows, backing);
                    assert!(session.prepare(&req, &raw).is_err());
                    assert_eq!(chain.dpos_snapshot(0.into()).unwrap(), committed);
                    assert_eq!(chain.last_block_number_typed().unwrap(), 0.into());
                    let (mut retry, mut retry_raw, seq) = setup(&chain, &case, attempt, warm);
                    let out = invoke(&mut retry, &request(&case, attempt, seq), &retry_raw);
                    assert_eq!(out.status, FinalChainNativeStatus::Success);
                    assert_eq!(
                        write_json(&out.raw_mutations),
                        case["attempts"][attempt]["ordered_raw_writes"]
                    );
                    assert_eq!(log_json(&out.logs), case["attempts"][attempt]["logs"]);
                    retry_raw.apply(&out.raw_mutations);
                    assert_raw(&retry_raw, &case["attempts"][attempt]["raw_after"]);
                    assert_facts(&retry.dpos_state, &case["attempts"][attempt]["facts_after"]);
                    failures += 1;
                }
            }
        }
    }
    println!("both-current-three {failures} faults and fresh retries");
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

/// Missing rows and independently valid wrong bytes must fail before effects.
#[test]
fn redelegate_both_current_three_valid_physical_faults_are_atomic() {
    let case = oracle_case();
    let (chain, storage, path) = swap_append_chain();
    let committed = chain.dpos_snapshot(0.into()).unwrap();
    let owner = address(0xa1);
    let mut failures = 0;
    for warm in [false, true] {
        let (mut probe, raw, seq) = setup(&chain, &case, 2, warm);
        invoke(&mut probe, &request(&case, 2, seq), &raw);
        let mut variants: Vec<(ConcreteStorageKey, Option<Vec<u8>>)> = raw
            .reads
            .borrow()
            .iter()
            .filter(|key| {
                raw.rows.get(key).is_some_and(|value| !value.is_empty())
                    && ![rewards_key(address(0x31)), rewards_key(address(0x32))].contains(key)
            })
            .map(|key| (*key, None))
            .collect();
        for (validator, stake) in [(address(0x31), 900_u64), (address(0x32), 1100)] {
            for (wrong_stake, wrong_cursor) in [(stake + 1, 1_u64), (stake, 0)] {
                let mut encoded = rlp::RlpStream::new_list(2);
                encoded.append(&U256::from(wrong_stake));
                encoded.append(&wrong_cursor);
                variants.push((
                    delegation_key(validator, owner),
                    Some(encoded.out().to_vec()),
                ));
            }
            variants.push((validator_owner_key(validator), Some(address(0xaa).to_vec())));
            // These are canonical RLP nodes, not malformed byte strings.
            variants.push((reward_node_key(validator, 0), Some(vec![0xc2, 0x80, 1])));
            variants.push((reward_node_key(validator, 1), Some(vec![0xc2, 0x80, 4])));
            variants.push((reward_node_key(validator, 1), Some(vec![0xc2, 1, 3])));
        }
        for prefix in [vec![0, 5], delegator_validators_prefix(owner)] {
            variants.push((
                iterable_count_key(&prefix),
                Some(3_u32.to_le_bytes().to_vec()),
            ));
            for (position, validator, wrong) in [
                (1, address(0x31), address(0x32)),
                (2, address(0x32), address(0x31)),
            ] {
                variants.push((iterable_item_key(&prefix, position), Some(wrong.to_vec())));
                variants.push((
                    iterable_position_key(&prefix, &validator),
                    Some((3_u32 - position).to_le_bytes().to_vec()),
                ));
            }
        }
        for (key, value) in variants {
            let (mut session, mut raw, seq) = setup(&chain, &case, 2, warm);
            let before = session.dpos_state.clone();
            match value {
                Some(value) => {
                    assert_ne!(raw.rows.get(&key), Some(&value));
                    raw.rows.insert(key, value);
                }
                None => {
                    assert!(raw.rows.remove(&key).is_some());
                }
            }
            let backing = raw.rows.clone();
            let req = request(&case, 2, seq);
            let quote = session.prepare(&req, &raw).unwrap();
            let result = session.invoke(&req, quote, &raw);
            assert!(result.is_err(), "accepted physical fault {key:?}");
            let error = result.unwrap_err();
            assert!(
                matches!(error, FinalChainNativeSessionError::RawIntegrity(_)),
                "{warm} {key:?} {error:?}"
            );
            assert_aborted(&session, &before, seq);
            assert_eq!(raw.rows, backing);
            assert!(session.prepare(&req, &raw).is_err());
            assert_eq!(chain.dpos_snapshot(0.into()).unwrap(), committed);
            assert_eq!(chain.last_block_number_typed().unwrap(), 0.into());
            let (mut retry, mut retry_raw, seq) = setup(&chain, &case, 2, warm);
            let out = invoke(&mut retry, &request(&case, 2, seq), &retry_raw);
            assert_eq!(out.status, FinalChainNativeStatus::Success);
            assert_eq!(
                write_json(&out.raw_mutations),
                case["attempts"][2]["ordered_raw_writes"]
            );
            assert_eq!(log_json(&out.logs), case["attempts"][2]["logs"]);
            retry_raw.apply(&out.raw_mutations);
            assert_raw(&retry_raw, &case["attempts"][2]["raw_after"]);
            assert_facts(&retry.dpos_state, &case["attempts"][2]["facts_after"]);
            assert_eq!(chain.dpos_snapshot(0.into()).unwrap(), committed);
            failures += 1;
        }
    }
    println!("both-current-three {failures} valid physical faults and fresh retries");
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn redelegate_both_current_three_late_serialization_failure_discards_local_restore() {
    let case = oracle_case();
    let (chain, storage, path) = swap_append_chain();
    let committed = chain.dpos_snapshot(0.into()).unwrap();
    let (session, mut raw, seq) = setup(&chain, &case, 2, true);
    let before = session.dpos_state.clone();
    let mut next = before.clone();
    let mut accounts = StagedDposAccountPort::new([]).unwrap();
    chain
        .apply_dpos_redelegate(
            &mut next,
            &mut accounts,
            address(0xaa),
            address(0x31),
            address(0x32),
            U256::from(700).to_big_endian().to_vec(),
            1.into(),
        )
        .unwrap();
    raw.rows
        .insert(delegation_key(address(0x32), address(0xaa)), vec![0xff]);
    let backing = raw.rows.clone();
    let mut trace = FinalChainNativeRawTrace::new(&raw);
    session
        .serialize_undelegate_principal(address(0xaa), address(0x31), &before, &next, &mut trace)
        .unwrap();
    assert_eq!(
        trace
            .current(DPOS_CONTRACT_ADDRESS, reward_node_key(address(0x31), 1))
            .unwrap(),
        ConcreteRead::Present(vec![0xc2, 0x80, 3])
    );
    assert!(matches!(
        session.serialize_delegate(address(0xaa), address(0x32), &before, &next, &mut trace),
        Err(FinalChainNativeSessionError::RawIntegrity(_))
    ));
    drop(trace);
    assert_eq!(session.dpos_state, before);
    assert_eq!(session.next_sequence, seq);
    assert_eq!(raw.rows, backing);
    assert_eq!(chain.dpos_snapshot(0.into()).unwrap(), committed);
    assert_eq!(chain.last_block_number_typed().unwrap(), 0.into());
    drop(session);
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}
