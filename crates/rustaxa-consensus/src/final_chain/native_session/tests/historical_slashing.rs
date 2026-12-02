use super::*;

#[test]
fn historical_slashing_views_select_account_presence_per_period() {
    let rewards = FinalChainRewardsConfig {
        magnolia_period: FinalChainBlockNumber::GENESIS,
        cornus_period: FinalChainBlockNumber::GENESIS,
        cacti_period: FinalChainBlockNumber::MAX,
        ..Default::default()
    };
    with_chain_dpos_config(
        "historical-slashing-account-periods",
        rewards,
        FinalChainBlockNumber::MAX,
        GenesisDposConfig {
            delegation_delay: 1,
            ..Default::default()
        },
        |chain| {
            let mut orphan = chain
                .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
                .unwrap();
            orphan.slashing_jail_blocks.insert(VALIDATOR, 7);
            orphan.slashing_jailed_validators.push(VALIDATOR);
            orphan.slashing_double_voting_proofs.insert([0x51; 32]);
            let mut empty = orphan.clone();
            empty.slashing_jail_blocks.clear();
            empty.slashing_jailed_validators.clear();
            empty.slashing_double_voting_proofs.clear();
            for period in [0, 1] {
                chain
                    .insert_dpos_snapshot(period.into(), orphan.clone())
                    .unwrap();
            }
            chain
                .storage
                .final_chain()
                .write_block_header(1, H256::from_low_u64_be(1), &[0xc0], &[0xc0])
                .unwrap();
            let present = HashMap::from([(
                SLASHING_CONTRACT_ADDRESS,
                Account {
                    nonce: 1.into(),
                    balance: rustaxa_types::FinalChainAccountBalance::zero_new(),
                    storage_root_hash: [0; 32],
                    code_hash: [0; 32],
                    code_size: 0,
                },
            )]);
            for (current_present, delayed_present) in
                [(true, false), (false, true), (true, true), (false, false)]
            {
                {
                    let mut accounts = chain.account_snapshots.lock().unwrap();
                    accounts.insert(
                        0.into(),
                        if delayed_present {
                            present.clone()
                        } else {
                            HashMap::new()
                        },
                    );
                    accounts.insert(
                        1.into(),
                        if current_present {
                            present.clone()
                        } else {
                            HashMap::new()
                        },
                    );
                }
                let simulation = chain.begin_native_simulation(1.into()).unwrap();
                assert_eq!(simulation.session.eligibility_period, 0.into());
                assert_eq!(
                    &simulation.session.dpos_state,
                    if current_present { &orphan } else { &empty }
                );
                assert_eq!(
                    &simulation.session.eligibility_state,
                    if delayed_present { &orphan } else { &empty }
                );
                assert_eq!(
                    chain.dpos_snapshot_at_finalized_block(0.into()).unwrap(),
                    orphan
                );
                assert_eq!(
                    chain.dpos_snapshot_at_finalized_block(1.into()).unwrap(),
                    orphan
                );
            }

            chain.account_snapshots.lock().unwrap().remove(&1.into());
            assert!(matches!(
                chain.begin_native_simulation(1.into()),
                Err(FinalChainNativeSessionError::Domain(_))
            ));
            {
                let mut accounts = chain.account_snapshots.lock().unwrap();
                accounts.insert(1.into(), present);
                accounts.remove(&0.into());
            }
            assert!(matches!(
                chain.begin_native_simulation(1.into()),
                Err(FinalChainNativeSessionError::Domain(_))
            ));
            chain.insert_dpos_snapshot(0.into(), empty.clone()).unwrap();
            chain.insert_dpos_snapshot(1.into(), empty.clone()).unwrap();
            chain.account_snapshots.lock().unwrap().remove(&1.into());
            let simulation = chain.begin_native_simulation(1.into()).unwrap();
            assert_eq!(simulation.session.dpos_state, empty);
            assert_eq!(simulation.session.eligibility_state, empty);
        },
    );
}

#[test]
fn historical_slashing_trace_normalizes_only_parent_initial_state() {
    with_chain_dpos_config(
        "historical-slashing-trace-parent",
        FinalChainRewardsConfig {
            magnolia_period: FinalChainBlockNumber::GENESIS,
            cornus_period: FinalChainBlockNumber::GENESIS,
            cacti_period: FinalChainBlockNumber::MAX,
            ..Default::default()
        },
        FinalChainBlockNumber::MAX,
        GenesisDposConfig::default(),
        |chain| {
            let mut orphan = chain.dpos_snapshot_at_finalized_block(0.into()).unwrap();
            orphan.slashing_jail_blocks.insert(VALIDATOR, 7);
            orphan.slashing_jailed_validators.push(VALIDATOR);
            orphan.slashing_double_voting_proofs.insert([0x51; 32]);
            chain
                .insert_dpos_snapshot(0.into(), orphan.clone())
                .unwrap();
            chain
                .account_snapshots
                .lock()
                .unwrap()
                .get_mut(&0.into())
                .unwrap()
                .remove(&SLASHING_CONTRACT_ADDRESS);
            assert!(
                !chain
                    .account_snapshots
                    .lock()
                    .unwrap()
                    .contains_key(&1.into())
            );

            let mut trace = chain.begin_native_trace(0.into(), 1.into()).unwrap();
            assert!(trace.session.dpos_state.slashing_jail_blocks.is_empty());
            assert!(
                trace
                    .session
                    .dpos_state
                    .slashing_jailed_validators
                    .is_empty()
            );
            assert!(
                trace
                    .session
                    .dpos_state
                    .slashing_double_voting_proofs
                    .is_empty()
            );
            trace.session.dpos_state.slashing_jail_blocks = orphan.slashing_jail_blocks.clone();
            trace.session.dpos_state.slashing_jailed_validators =
                orphan.slashing_jailed_validators.clone();
            trace.session.dpos_state.slashing_double_voting_proofs =
                orphan.slashing_double_voting_proofs.clone();
            let request = simulation_request(
                1.into(),
                0,
                address_word_input(DPOS_GET_VALIDATOR_SELECTOR, VALIDATOR),
                DPOS_GET_METHOD_GAS,
            );
            let state = RawState::fixture();
            let quote = trace.prepare(&request, &state).unwrap();
            completed(trace.invoke(&request, quote, &state).unwrap());
            assert_eq!(
                trace.session.dpos_state.slashing_jail_blocks,
                orphan.slashing_jail_blocks
            );
            assert_eq!(
                trace.session.dpos_state.slashing_jailed_validators,
                orphan.slashing_jailed_validators
            );
            assert_eq!(
                trace.session.dpos_state.slashing_double_voting_proofs,
                orphan.slashing_double_voting_proofs
            );
            assert_eq!(
                chain.dpos_snapshot_at_finalized_block(0.into()).unwrap(),
                orphan
            );

            let fresh = chain.begin_native_trace(0.into(), 1.into()).unwrap();
            assert!(fresh.session.dpos_state.slashing_jail_blocks.is_empty());
            assert!(
                fresh
                    .session
                    .dpos_state
                    .slashing_jailed_validators
                    .is_empty()
            );
            assert!(
                fresh
                    .session
                    .dpos_state
                    .slashing_double_voting_proofs
                    .is_empty()
            );
            drop(fresh);
            chain.account_snapshots.lock().unwrap().remove(&0.into());
            assert!(matches!(
                chain.begin_native_trace(0.into(), 1.into()),
                Err(FinalChainNativeSessionError::Domain(_))
            ));
        },
    );
}
