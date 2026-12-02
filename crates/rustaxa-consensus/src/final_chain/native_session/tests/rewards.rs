use super::*;

#[test]
fn bound_rewards_reject_pre_magnolia_unknown_shape_scope_before_state_reads() {
    with_chain_config(
        "bound-rewards-pre-magnolia",
        FinalChainRewardsConfig {
            committee_size: 1,
            magnolia_period: 2.into(),
            cornus_period: FinalChainBlockNumber::GENESIS,
            aspen_part_one_period: FinalChainBlockNumber::GENESIS,
            aspen_part_two_period: FinalChainBlockNumber::MAX,
            cacti_period: FinalChainBlockNumber::MAX,
            max_block_author_reward_percent: 20,
            dag_proposers_reward_percent: 50,
            yield_percentage: 20,
            dpos_blocks_per_year: 1,
            rewards_distribution_frequency: vec![(FinalChainBlockNumber::GENESIS, 1)],
            ..Default::default()
        },
        |chain| {
            let request_id = [0x57; 32];
            let transaction_hash = H256::from([0x78; 32]);
            let plan = chain
                .plan_external_evm_rewards_stats(
                    request_id,
                    FinalizedRewardsPeriodFact {
                        period: 1,
                        block_author: H160::from(VALIDATOR),
                        blocks_per_year: 1,
                        dpos_eligible_total_vote_count: 10,
                        transactions: vec![RewardTransactionFact {
                            hash: transaction_hash,
                            gas_price: U256::one(),
                            gas_used: 21_000_u64.into(),
                        }],
                        dag_blocks: vec![RewardDagBlockFact {
                            author: H160::from(VALIDATOR),
                            difficulty: 1,
                            transaction_hashes: vec![transaction_hash],
                        }],
                        cert_votes: vec![RewardCertVoteFact {
                            voter: H160::from(VALIDATOR),
                            weight: 1,
                            period: 1,
                        }],
                    },
                )
                .unwrap();
            let mut session = chain
                .begin_native_session_bound(request_id, 1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            // Old snapshots cannot acquire Complete authority from configuration.
            session.dpos_state.validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
            let state = RawState::erroring();

            assert_eq!(
                session.finish_rewards(&plan, &state),
                Err(FinalChainNativeSessionError::RewardsScopeUnsupported)
            );
            assert_eq!(state.account_reads.get(), 0);
            assert_eq!(state.reads.get(), 0);
        },
    );
}

#[test]
fn bound_rewards_at_magnolia_activation_preserves_raw_order() {
    with_chain_config(
        "bound-rewards",
        FinalChainRewardsConfig {
            committee_size: 1,
            magnolia_period: 1.into(),
            cornus_period: FinalChainBlockNumber::GENESIS,
            fix_redelegate_block_num: FinalChainBlockNumber::GENESIS,
            aspen_part_one_period: FinalChainBlockNumber::GENESIS,
            aspen_part_two_period: FinalChainBlockNumber::MAX,
            cacti_period: FinalChainBlockNumber::MAX,
            max_block_author_reward_percent: 20,
            dag_proposers_reward_percent: 50,
            yield_percentage: 20,
            dpos_blocks_per_year: 1,
            rewards_distribution_frequency: vec![(FinalChainBlockNumber::GENESIS, 1)],
            ..Default::default()
        },
        |chain| {
            let transaction_hash = H256::from([0x77; 32]);
            let plan = chain
                .plan_external_evm_rewards_stats(
                    [0x55; 32],
                    FinalizedRewardsPeriodFact {
                        period: 1,
                        block_author: H160::from(VALIDATOR),
                        blocks_per_year: 1,
                        dpos_eligible_total_vote_count: 10,
                        transactions: vec![RewardTransactionFact {
                            hash: transaction_hash,
                            gas_price: U256::one(),
                            gas_used: 21_000_u64.into(),
                        }],
                        dag_blocks: vec![RewardDagBlockFact {
                            author: H160::from(VALIDATOR),
                            difficulty: 1,
                            transaction_hashes: vec![transaction_hash],
                        }],
                        cert_votes: vec![RewardCertVoteFact {
                            voter: H160::from(VALIDATOR),
                            weight: 1,
                            period: 1,
                        }],
                    },
                )
                .unwrap();
            let state = RawState::reward_fixture(10, U256::from(10_000_u64));
            let mut session = chain
                .begin_native_session_bound([0x55; 32], 1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();

            let outcome = session.finish_rewards(&plan, &state).unwrap();

            assert_eq!(outcome.total_reward.as_u256(), U256::from(2_000_u64));
            let wide = (BigInt::from(1_u8) << 300_usize) + BigInt::from(10_000_u64);
            assert_eq!(
                outcome.account_mutations,
                vec![
                    FinalChainNativeOrdinaryMutation::BalanceReplace {
                        address: DPOS_CONTRACT_ADDRESS,
                        expected_exists: true,
                        expected: wide.clone(),
                        replacement: &wide + BigInt::from(21_000_u64),
                    },
                    FinalChainNativeOrdinaryMutation::BalanceReplace {
                        address: DPOS_CONTRACT_ADDRESS,
                        expected_exists: true,
                        expected: &wide + BigInt::from(21_000_u64),
                        replacement: &wide + BigInt::from(23_000_u64),
                    },
                ]
            );
            assert_eq!(outcome.raw_mutations.len(), 3);
            let reward_key = ConcreteStorageKey(concrete_storage_key(&[&[0, 2], &VALIDATOR]));
            assert_eq!(outcome.raw_mutations[0].key, reward_key);
            assert_eq!(
                outcome.raw_mutations[0].expected,
                ConcreteRead::Present(vec![0xc2, 0x80, 0x80])
            );
            assert_eq!(outcome.raw_mutations[1].key, reward_key);
            let mut bonus_row = rlp::RlpStream::new_list(2);
            bonus_row.append(&U256::from(396_u64));
            bonus_row.append(&U256::from(4_u64));
            assert_eq!(
                outcome.raw_mutations[1].expected,
                ConcreteRead::Present(bonus_row.out().to_vec())
            );
            let puts = outcome
                .raw_mutations
                .iter()
                .map(|mutation| match &mutation.operation {
                    FinalChainNativeRawOperation::Put(value) => value.as_bytes().to_vec(),
                    FinalChainNativeRawOperation::Delete => Vec::new(),
                })
                .collect::<Vec<_>>();
            let mut final_reward_row = rlp::RlpStream::new_list(2);
            final_reward_row.append(&U256::from(1_980_u64));
            final_reward_row.append(&U256::from(21_020_u64));
            assert_eq!(puts[1], final_reward_row.out().to_vec());
            assert_eq!(puts[2], vec![0x07, 0xd0]);
            assert_eq!(
                session.finish_rewards(&plan, &state),
                Err(FinalChainNativeSessionError::RewardsAlreadyFinished)
            );
            assert_eq!(
                session.prepare(&request(0, OWNER, 200, 20_000), &state),
                Err(FinalChainNativeSessionError::RewardsAlreadyFinished)
            );
            let post_finish_request = request(0, OWNER, 200, 20_000);
            assert_eq!(
                session.invoke(
                    &post_finish_request,
                    FinalChainNativeGasQuote {
                        invocation: post_finish_request.id,
                        required_gas: 20_000.into(),
                    },
                    &state,
                ),
                Err(FinalChainNativeSessionError::RewardsAlreadyFinished)
            );

            let mismatch_state = RawState::reward_fixture(10, U256::from(10_000_u64));
            let mut mismatched = chain
                .begin_native_session_bound([0x56; 32], 1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            assert_eq!(
                mismatched.finish_rewards(&plan, &mismatch_state),
                Err(FinalChainNativeSessionError::RewardsPlanMismatch)
            );
            assert_eq!(mismatch_state.reads.get(), 0);

            let set_commission_state = RawState::fixture();
            let mut outstanding = chain
                .begin_native_session_bound([0x55; 32], 1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let invocation = request(0, OWNER, 200, 20_000);
            let outstanding_quote = outstanding
                .prepare(&invocation, &set_commission_state)
                .unwrap();
            assert_eq!(
                outstanding.finish_rewards(&plan, &state),
                Err(FinalChainNativeSessionError::QuoteOutstanding)
            );
            assert_eq!(
                completed(
                    outstanding
                        .invoke(&invocation, outstanding_quote, &set_commission_state)
                        .unwrap()
                )
                .status,
                FinalChainNativeStatus::Success
            );

            let mut unbound = chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            assert_eq!(
                unbound.finish_rewards(&plan, &state),
                Err(FinalChainNativeSessionError::UnboundRewards)
            );

            let corrupt = RawState::reward_fixture(10, U256::from(10_000_u64));
            corrupt.set(
                DPOS_CONTRACT_ADDRESS,
                concrete_storage_key(&[&[0, 2], &VALIDATOR]),
                ConcreteRead::Present(vec![0xff]),
            );
            let mut corrupt_session = chain
                .begin_native_session_bound([0x55; 32], 1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            assert!(matches!(
                corrupt_session.finish_rewards(&plan, &corrupt),
                Err(FinalChainNativeSessionError::RawIntegrity(_))
            ));
            assert_eq!(
                corrupt_session.finish_rewards(&plan, &state),
                Err(FinalChainNativeSessionError::Aborted)
            );
        },
    );
}
