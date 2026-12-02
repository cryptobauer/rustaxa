use super::*;

#[test]
fn total_eligibility_uses_delayed_jailed_list_after_expiry() {
    let fixture: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../../tests/fixtures/actual-source108-aggregate-boundary.json"
    ))
    .unwrap();
    let decode = |s: &str| -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    };
    let rows = fixture["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 9);
    let first_facts = &rows[0]["planner_facts"];
    let votes = first_facts["certificate_votes"].as_array().unwrap();
    let counts = first_facts["eligible_votes_by_validator"]
        .as_array()
        .unwrap();
    let validators: Vec<[u8; 20]> = votes
        .iter()
        .map(|v| decode(v["validator"].as_str().unwrap()).try_into().unwrap())
        .collect();
    let proof: [u8; 32] = decode(fixture["proof_marker_slot"]["key"].as_str().unwrap())
        .try_into()
        .unwrap();
    let jail = fixture["jail_scalar_slot"]["period"].as_u64().unwrap();
    let scalar_bytes = decode(fixture["jail_scalar_slot"]["value"].as_str().unwrap());
    assert_eq!(rlp::Rlp::new(&scalar_bytes).as_val::<u64>().unwrap(), jail);
    let list_bytes = decode(fixture["list_slot"]["nonempty"].as_str().unwrap());
    let list = rlp::Rlp::new(&list_bytes);
    assert_eq!(list.item_count().unwrap(), 1);
    assert_eq!(list.val_at::<Vec<u8>>(0).unwrap(), validators[0]);
    assert_eq!(
        decode(fixture["list_slot"]["cleaned"].as_str().unwrap()),
        vec![0xc0]
    );
    let path = temp_db_path("total-eligibility-delayed-list");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let component_validators: Vec<_> = validators
        .iter()
        .zip(counts)
        .map(|(validator, count)| {
            genesis_validator(*validator, U256::from(count.as_u64().unwrap()))
        })
        .collect();
    let component_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::one()),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::one()),
        validator_maximum_stake: DposTokenAmount::from(U256::from(100_000u64)),
        delegation_delay: 5,
        ..Default::default()
    };
    let rewards = FinalChainRewardsConfig {
        magnolia_period: 0.into(),
        cacti_period: 5_893_465u64.into(),
        ..Default::default()
    };
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        vec![],
        component_validators.clone(),
        component_config.clone(),
        rewards.clone(),
    )
    .unwrap();
    let mut retained = final_chain.dpos_snapshot(0.into()).unwrap();
    retained.vote_counts.clear();
    for (index, validator) in validators.iter().enumerate() {
        retained
            .vote_counts
            .insert(*validator, counts[index].as_u64().unwrap());
    }
    retained.total_vote_count = rows.last().unwrap()["planner_facts"]["total_eligible_vote_count"]
        .as_u64()
        .unwrap();
    retained.slashing_jailed_validators = vec![validators[0]];
    retained.slashing_jail_blocks.insert(validators[0], jail);
    retained.slashing_double_voting_proofs.insert(proof);
    let mut before_expiry = retained.clone();
    cleanup_slashing_jailed_validators(&mut before_expiry, (jail - 1).into());
    assert_eq!(before_expiry, retained);
    let mut expected_cleaned = retained.clone();
    expected_cleaned.slashing_jailed_validators.clear();
    let mut cleaned = retained.clone();
    cleanup_slashing_jailed_validators(&mut cleaned, jail.into());
    assert_eq!(cleaned, expected_cleaned);
    let retained_expected = retained.clone();
    let retained_raw = encode_dpos_snapshot_rlp(&retained).unwrap();
    let cleaned_raw = encode_dpos_snapshot_rlp(&cleaned).unwrap();
    {
        let mut snapshots = final_chain.dpos_snapshots.lock().unwrap();
        for period in 5_893_454u64..=5_893_468 {
            let snapshot = if period < jail { &retained } else { &cleaned };
            snapshots.insert(period.into(), snapshot.clone());
            let raw = if period < jail {
                &retained_raw
            } else {
                &cleaned_raw
            };
            let header = StoredFinalChainBlockHeader {
                parent_hash: H256::zero(),
                state_root: H256::zero(),
                transactions_root: empty_trie_root(),
                receipts_root: empty_trie_root(),
                log_bloom: FinalChainLogBloom::ZERO,
                gas_used: 0.into(),
                total_reward: DposTokenAmount::zero(),
            };
            let encoded_header = StoredBlockHeaderRlpOwned::from(&header);
            storage
                .final_chain()
                .write_block_header_with_snapshots(
                    period,
                    H256::from_low_u64_be(period),
                    encoded_header.as_bytes(),
                    empty_receipts_rlp().as_slice(),
                    Some(raw),
                    None,
                )
                .unwrap();
        }
    }
    let snapshots_before = final_chain.dpos_snapshots.lock().unwrap().clone();
    for row in rows {
        let planner = row["period"].as_u64().unwrap();
        let reader = &row["planner_facts"]["eligibility_reader"];
        let request = reader["request_period"].as_u64().unwrap();
        let delayed = reader["factory_periods"][0].as_u64().unwrap();
        assert_eq!(request + 1, planner);
        assert_eq!(request - 5, delayed);
        let expected = row["planner_facts"]["total_eligible_vote_count"]
            .as_u64()
            .unwrap();
        assert_eq!(
            final_chain
                .dpos_eligible_total_vote_count(request.into())
                .unwrap(),
            expected
        );
        assert_eq!(
            final_chain
                .pbft_dpos_eligible_total_vote_count(request)
                .unwrap(),
            Some(expected)
        );
        let outcome = final_chain
            .call(dpos_call_request(
                request,
                DPOS_GET_TOTAL_ELIGIBLE_VOTES_SELECTOR.to_vec(),
            ))
            .unwrap();
        assert_eq!(outcome.code_err, "");
        assert_eq!(
            u256_from_big_endian(&outcome.code_retval),
            U256::from(expected)
        );
        let selected = final_chain.dpos_snapshot(request.into()).unwrap();
        assert_eq!(
            selected.slashing_jailed_validators.is_empty(),
            delayed >= jail
        );
        assert_eq!(
            selected.slashing_jail_blocks.get(&validators[0]),
            Some(&jail)
        );
        assert!(selected.slashing_double_voting_proofs.contains(&proof));
    }
    assert_eq!(
        *final_chain.dpos_snapshots.lock().unwrap(),
        snapshots_before
    );
    assert!(final_chain.slashing_is_jailed(&retained, (jail - 1).into(), validators[0]));
    assert!(final_chain.slashing_is_jailed(&retained, jail.into(), validators[0]));
    assert!(!final_chain.slashing_is_jailed(&retained, (jail + 1).into(), validators[0]));
    for fact in fixture["reader_facts"].as_array().unwrap() {
        let head = fact["head"].as_u64().unwrap();
        let direct = final_chain
            .dpos_snapshot_at_finalized_block(head.into())
            .unwrap();
        let delayed = final_chain.dpos_snapshot(head.into()).unwrap();
        assert_eq!(
            direct.slashing_jailed_validators.is_empty(),
            fact["direct_list"].as_array().unwrap().is_empty()
        );
        assert_eq!(
            delayed.slashing_jailed_validators.is_empty(),
            fact["delayed_list"].as_array().unwrap().is_empty()
        );
        assert_eq!(
            final_chain.slashing_is_jailed(&direct, head.into(), validators[0]),
            fact["direct_is_jailed"].as_bool().unwrap()
        );
        assert_eq!(
            final_chain.slashing_is_jailed(&delayed, head.into(), validators[0]),
            fact["delayed_is_jailed"].as_bool().unwrap()
        );
        assert_eq!(direct.slashing_jail_blocks.get(&validators[0]), Some(&jail));
        assert!(direct.slashing_double_voting_proofs.contains(&proof));
    }
    for head in (jail - 1)..=(jail + 5) {
        let expected = head <= jail;
        let direct = final_chain
            .dpos_snapshot_at_finalized_block(head.into())
            .unwrap();
        let delayed = final_chain.dpos_snapshot(head.into()).unwrap();
        assert_eq!(
            final_chain.slashing_is_jailed(&direct, head.into(), validators[0]),
            expected
        );
        assert_eq!(
            final_chain.slashing_is_jailed(&delayed, head.into(), validators[0]),
            expected
        );
    }
    let at_expiry = final_chain.dpos_snapshot((jail + 5).into()).unwrap();
    assert!(at_expiry.slashing_jailed_validators.is_empty());
    assert!(!final_chain.slashing_is_jailed(&at_expiry, (jail + 5).into(), validators[0]));
    assert!(!final_chain.slashing_is_jailed(&at_expiry, (jail + 6).into(), validators[0]));
    assert_eq!(
        final_chain.dpos_effective_vote_count(&retained, jail.into(), validators[0]),
        counts[0].as_u64().unwrap()
    );
    let failed = &rows[3];
    assert_eq!(failed["period"], 5_893_463);
    let request = failed["planner_facts"]["eligibility_reader"]["request_period"]
        .as_u64()
        .unwrap();
    let expected = failed["planner_facts"]["total_eligible_vote_count"]
        .as_u64()
        .unwrap();
    let mut former_total = retained.total_vote_count;
    for validator in &retained.slashing_jailed_validators {
        if final_chain.slashing_is_jailed(&retained, request.into(), *validator) {
            former_total = former_total
                .checked_sub(*retained.vote_counts.get(validator).unwrap_or(&0))
                .unwrap();
        }
    }
    assert_eq!(expected, 2000);
    assert_eq!(former_total, 3003);
    assert_ne!(former_total, expected);
    assert_eq!(
        final_chain
            .dpos_eligible_total_vote_count(request.into())
            .unwrap(),
        expected
    );
    retained
        .slashing_jail_blocks
        .insert(validators[0], 5_893_466);
    assert_eq!(
        final_chain.dpos_effective_vote_count(&retained, 5_893_466u64.into(), validators[0]),
        0
    );
    retained.slashing_jail_blocks.remove(&validators[0]);
    assert_eq!(
        final_chain
            .dpos_effective_total_vote_count(&retained, 5_893_466u64.into())
            .unwrap(),
        2000
    );
    retained.slashing_jailed_validators.push([0x20; 20]);
    assert_eq!(
        final_chain
            .dpos_effective_total_vote_count(&retained, 5_893_466u64.into())
            .unwrap(),
        2000
    );
    retained.slashing_jailed_validators.push(validators[0]);
    assert_eq!(
        final_chain
            .dpos_effective_total_vote_count(&retained, 5_893_466u64.into())
            .unwrap(),
        997
    );
    retained.total_vote_count = 1002;
    assert!(
        final_chain
            .dpos_effective_total_vote_count(&retained, 5_893_466u64.into())
            .unwrap_err()
            .to_string()
            .contains("underflow")
    );
    drop(final_chain);
    drop(storage);
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let reopened = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        vec![],
        component_validators,
        component_config,
        rewards,
    )
    .unwrap();
    assert_eq!(
        reopened
            .dpos_snapshot_at_finalized_block((jail - 1).into())
            .unwrap(),
        retained_expected
    );
    assert_eq!(
        reopened
            .dpos_snapshot_at_finalized_block(jail.into())
            .unwrap(),
        cleaned
    );
    assert_eq!(
        storage.final_chain().dpos_snapshot_raw(jail - 1).unwrap(),
        Some(retained_raw)
    );
    assert_eq!(
        storage.final_chain().dpos_snapshot_raw(jail).unwrap(),
        Some(cleaned_raw)
    );
    for row in rows {
        let request = row["planner_facts"]["eligibility_reader"]["request_period"]
            .as_u64()
            .unwrap();
        let expected = row["planner_facts"]["total_eligible_vote_count"]
            .as_u64()
            .unwrap();
        assert_eq!(
            reopened
                .dpos_eligible_total_vote_count(request.into())
                .unwrap(),
            expected
        );
        assert_eq!(
            reopened
                .pbft_dpos_eligible_total_vote_count(request)
                .unwrap(),
            Some(expected)
        );
        let outcome = reopened
            .call(dpos_call_request(
                request,
                DPOS_GET_TOTAL_ELIGIBLE_VOTES_SELECTOR.to_vec(),
            ))
            .unwrap();
        assert_eq!(outcome.code_err, "");
        assert_eq!(
            u256_from_big_endian(&outcome.code_retval),
            U256::from(expected)
        );
        let selected = reopened.dpos_snapshot(request.into()).unwrap();
        assert_eq!(
            selected.slashing_jail_blocks.get(&validators[0]),
            Some(&jail)
        );
        assert!(selected.slashing_double_voting_proofs.contains(&proof));
    }
    for head in (jail - 1)..=(jail + 5) {
        let expected = head <= jail;
        let direct = reopened
            .dpos_snapshot_at_finalized_block(head.into())
            .unwrap();
        let delayed = reopened.dpos_snapshot(head.into()).unwrap();
        assert_eq!(
            reopened.slashing_is_jailed(&direct, head.into(), validators[0]),
            expected
        );
        assert_eq!(
            reopened.slashing_is_jailed(&delayed, head.into(), validators[0]),
            expected
        );
    }
    assert!(!reopened.slashing_is_jailed(
        &reopened.dpos_snapshot((jail + 5).into()).unwrap(),
        (jail + 5).into(),
        validators[0]
    ));
    drop(reopened);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
