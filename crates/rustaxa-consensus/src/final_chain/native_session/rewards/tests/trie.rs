use super::*;
use rustaxa_storage::ConcreteCheckpointReaders;

#[test]
fn trie_end_block_removes_expired_member_and_keeps_future_member() -> anyhow::Result<()> {
    let prior = FinalChainBlockNumber::new(10);
    let period = FinalChainBlockNumber::new(11);
    let mut scheduler = reward_scheduler::FinalChainRewardSchedulerRuntime::new(prior);
    scheduler.authorize_joint_startup(1, prior)?;
    scheduler.complete_recovery(1)?;
    let basis = scheduler.basis(1, prior, period, [1; 32])?;
    let state = RewardState::default();
    let key = slashing_jailed_validators_key();
    let list = |members: &[[u8; 20]]| {
        let mut out = rlp::RlpStream::new_list(members.len());
        for member in members {
            out.append(&member.as_slice());
        }
        out.out().to_vec()
    };
    let before = list(&[VALIDATOR_ONE, VALIDATOR_TWO]);
    state.rows.borrow_mut().insert(
        (SLASHING_CONTRACT_ADDRESS, key),
        ConcreteRead::Present(before.clone()),
    );
    for (validator, end) in [(VALIDATOR_ONE, 17), (VALIDATOR_TWO, 11)] {
        state.rows.borrow_mut().insert(
            (
                SLASHING_CONTRACT_ADDRESS,
                concrete_storage_key(&[&[0], &validator]),
            ),
            ConcreteRead::Present(concrete_rlp_u64(end)),
        );
    }
    let result = trie_end_block(basis, &state).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    assert_eq!(result.scheduler_successor, Some(basis.successor(11)));
    assert_eq!(result.raw_mutations.len(), 1);
    let mutation = &result.raw_mutations[0];
    assert_eq!(mutation.address, SLASHING_CONTRACT_ADDRESS);
    assert_eq!(mutation.key.0, key);
    assert_eq!(mutation.expected, ConcreteRead::Present(before));
    assert_eq!(mutation_value(mutation), list(&[VALIDATOR_ONE]));
    assert!(result.account_mutations.is_empty());
    assert!(result.dpos_snapshot.is_none());
    Ok(())
}

#[test]
#[ignore = "requires the retained mainnet state database"]
fn retained_mainnet_trie_end_block_matches_both_contracts() -> anyhow::Result<()> {
    let path = PathBuf::from(std::env::var("RUSTAXA_QUALIFIED_STATE_DB")?);
    let prior = ConcreteStateIdentity {
        period: 25_706_948.into(),
        state_root: fixed_hex("926d41bdd76e2815dff741a33d66142546c57ae6a041e5d8d8cd5445aaf712e2"),
    };
    let head = ConcreteStateIdentity {
        period: 25_706_949.into(),
        state_root: fixed_hex("b12e770de99e3ca011ea30d63b1321d4d7a7ca7dfa4ba189fc4e8ca4c73d0227"),
    };
    let readers = ConcreteCheckpointReaders::open_read_only(&path, head, [prior, head])?;
    let state = ConcreteCheckpointNativeStateRead::new(&readers, prior)
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let mut scheduler = reward_scheduler::FinalChainRewardSchedulerRuntime::new(prior.period);
    scheduler.authorize_joint_startup(1, prior.period)?;
    scheduler.complete_recovery(1)?;
    let basis = scheduler.basis(1, prior.period, head.period, [1; 32])?;
    let result = trie_end_block(basis, &state).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    assert_eq!(result.total_reward, DposTokenAmount::zero());
    assert!(result.account_mutations.is_empty());
    for change in result.raw_mutations {
        let expected = readers.storage_at(head, change.address, change.key)?;
        assert_eq!(expected, ConcreteRead::Present(mutation_value(&change)));
    }
    for address in [DPOS_CONTRACT_ADDRESS, SLASHING_CONTRACT_ADDRESS] {
        assert_eq!(
            readers.account_at(prior, address)?,
            readers.account_at(head, address)?
        );
    }
    Ok(())
}

#[test]
fn trie_supply_migration_and_distributions_match_go_reward_writes_and_custody() {
    let oracle: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/current_rewards_public.json"
    )))
    .unwrap();
    with_current_reward_chain(|chain| {
        let prior = FinalChainBlockNumber::GENESIS;
        let period = FinalChainBlockNumber::new(1);
        let plan = plan(vec![
            distribution_rlp(0, VALIDATOR_ONE, VALIDATOR_ONE, 11),
            distribution_rlp(1, VALIDATOR_TWO, VALIDATOR_TWO, 17),
        ]);
        let mut scheduler = reward_scheduler::FinalChainRewardSchedulerRuntime::new(prior);
        scheduler.authorize_joint_startup(1, prior).unwrap();
        scheduler.complete_recovery(1).unwrap();
        let basis = scheduler.basis(1, prior, period, plan.request_id).unwrap();
        let initial = chain.dpos_snapshot_at_finalized_block(prior).unwrap();
        let state = RewardState::from_snapshot(&initial);
        let mut required = BTreeSet::new();
        for validator in [VALIDATOR_ONE, VALIDATOR_TWO] {
            required.insert(custody::validator_key(validator).0);
            required.insert(custody::rewards_key(validator).0);
            required.insert(concrete_storage_key(&[&[0, 5, 2], &validator]));
        }
        for suffix in [4, 5] {
            required.insert(concrete_storage_key(&[&[suffix]]));
        }
        state.rows.borrow_mut().retain(|(contract, key), _| {
            *contract == DPOS_CONTRACT_ADDRESS && required.contains(key)
        });
        let result = finish_trie_rewards(
            chain,
            plan.request_id,
            period,
            basis,
            &plan,
            &state,
            &Default::default(),
        )
        .unwrap();
        assert_eq!(
            result.total_reward.as_u256().to_string(),
            oracle["total_minted"].as_str().unwrap()
        );
        let expected: Vec<_> = oracle["distributions"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|source| source["ordered_raw_writes"].as_array().unwrap().iter())
            .collect();
        assert_eq!(result.raw_mutations.len(), expected.len());
        for (actual, expected) in result.raw_mutations.iter().zip(expected) {
            assert_eq!(actual.key.0, fixed_hex(expected["key"].as_str().unwrap()));
            assert_eq!(
                mutation_value(actual),
                hex_decode(expected["value"].as_str().unwrap())
            );
        }
        let Some(FinalChainNativeOrdinaryMutation::BalanceReplace { replacement, .. }) =
            result.account_mutations.last()
        else {
            panic!("missing final DPoS custody credit");
        };
        assert_eq!(
            replacement.to_string(),
            oracle["after"]["dpos_account"]["balance"].as_str().unwrap()
        );
        assert_eq!(result.boundaries.len(), 4);
        assert!(result.dpos_snapshot.is_none());

        state.rows.borrow_mut().remove(&(
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[0, 5, 2], &VALIDATOR_TWO]),
        ));
        assert!(matches!(
            finish_trie_rewards(
                chain,
                plan.request_id,
                period,
                basis,
                &plan,
                &state,
                &Default::default()
            ),
            Err(FinalChainNativeSessionError::RawIntegrity(_))
        ));
    });
}

#[test]
fn redelegation_correction_changes_only_the_validator_after_the_aggregate_flush() {
    with_owned_reward_chain_setup(0, 0.into(), 0, 0, 2, 0.into(), |mut owner| {
        let chain = Arc::get_mut(&mut owner).unwrap();
        let period = FinalChainBlockNumber::new(1);
        chain.rewards_config.fix_redelegate_block_num = period;
        chain.rewards_config.redelegations = vec![rustaxa_types::RedelegationCorrection {
            validator: VALIDATOR_ONE,
            delegator: DELEGATOR_ONE,
            amount: U256::from(11).into(),
        }];
        let state = RewardState::default();
        let validator = custody::validator_key(VALIDATOR_ONE);
        let mut delegation = rlp::RlpStream::new_list(2);
        delegation.append(&90u64).append(&5u64);
        for (key, value) in [
            (
                validator,
                semantic_port::encode_validator_facts((100.into(), 3, 1, 9, 2), true),
            ),
            (
                custody::delegation_key(VALIDATOR_ONE, DELEGATOR_ONE),
                delegation.out().to_vec(),
            ),
            (
                custody::reward_node_key(VALIDATOR_ONE, 5),
                vec![0xc2, 0x80, 1],
            ),
            (ConcreteStorageKey(concrete_storage_key(&[&[5]])), vec![200]),
        ] {
            state
                .rows
                .borrow_mut()
                .insert((DPOS_CONTRACT_ADDRESS, key.0), ConcreteRead::Present(value));
        }
        let prior = FinalChainBlockNumber::GENESIS;
        let mut scheduler = reward_scheduler::FinalChainRewardSchedulerRuntime::new(prior);
        scheduler.authorize_joint_startup(1, prior).unwrap();
        scheduler.complete_recovery(1).unwrap();
        let plan = plan(vec![distribution_rlp(1, VALIDATOR_ONE, VALIDATOR_ONE, 0)]);
        let basis = scheduler.basis(1, prior, period, plan.request_id).unwrap();
        let mut delta = TrieStakeDelta::default();
        for (delegated, votes) in [(20, 2), (-23, -2)] {
            delta.add(&TrieStakeDelta {
                delegated: delegated.into(),
                votes: votes.into(),
            });
        }
        let run =
            || finish_trie_rewards(chain, plan.request_id, period, basis, &plan, &state, &delta);
        let writes = run().unwrap().raw_mutations;
        assert_eq!(writes.len(), 2);
        assert_eq!(writes[0].key.0, concrete_storage_key(&[&[5]]));
        assert_eq!(mutation_value(&writes[0]), [197]);
        assert_eq!(writes[1].key, validator);
        assert_eq!(
            semantic_port::decode_validator_facts(&mutation_value(&writes[1]), true).unwrap(),
            (89.into(), 3, 1, 5, 2)
        );
        state.rows.borrow_mut().insert(
            (
                DPOS_CONTRACT_ADDRESS,
                custody::reward_node_key(VALIDATOR_ONE, 9).0,
            ),
            ConcreteRead::Present(vec![0xc2, 0x80, 1]),
        );
        assert!(matches!(
            run(),
            Err(FinalChainNativeSessionError::RawIntegrity(_))
        ));
    });
}
