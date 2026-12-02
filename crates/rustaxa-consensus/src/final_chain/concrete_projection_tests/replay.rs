//! Checks sequential replay and frozen eligibility for concrete native execution.

use super::*;

#[test]
fn concrete_mixed_lane_uses_arbitrary_effect_for_next_native_sender() {
    let path = temp_db_path("concrete-mixed-next-sender");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let sender = [0x51; 20];
    let recipient = [0x52; 20];
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig::default(),
    )
    .unwrap();
    let mut accounts = final_chain.current_account_snapshot().unwrap();
    let mut concrete_sender = RlpStream::new_list(5);
    concrete_sender.append(&1u64);
    concrete_sender.append(&U256::from(100_000u64));
    concrete_sender.append_empty_data();
    concrete_sender.append_empty_data();
    concrete_sender.append(&0u64);
    apply_concrete_account_projection(
        &mut accounts,
        &[FinalChainConcreteAccountProjection {
            address: sender,
            raw_account_rlp: concrete_sender.out().to_vec(),
        }],
    )
    .unwrap();
    let mut dpos = final_chain
        .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
        .unwrap();
    final_chain
        .advance_reward_reference_graph_block(&mut dpos, 1.into())
        .unwrap();
    let gas = intrinsic_gas(&[], false).unwrap();
    let execution = final_chain
        .execute_native_transactions_from_state(
            1.into(),
            &[test_transaction(TestTransactionInput {
                hash_byte: 0x53,
                sender,
                receiver: Some(recipient),
                nonce: 1,
                value: U256::from(5_000u64),
                gas_price: U256::one(),
                gas_limit: gas,
                data: vec![],
                rlp: vec![0xc0],
            })],
            accounts,
            dpos,
            false,
        )
        .unwrap();
    let sender_after = execution.accounts.get(&sender).unwrap();
    assert_eq!(sender_after.nonce, 2);
    assert_eq!(
        sender_after.balance.as_u256(),
        &U256::from(100_000u64 - 5_000u64 - gas)
    );
    assert_eq!(
        execution
            .accounts
            .get(&recipient)
            .unwrap()
            .balance
            .as_u256(),
        &U256::from(5_000u64)
    );
    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn pending_jail_direct_envelope_rejects_empty_transcript_without_view() {
    use crate::final_chain_execution::{
        FinalChainExternalEvmRewardsStatsUpdate, FinalChainPreparedExternalEvmRewardsStatsPlan,
    };
    use crate::native_projection_context::FinalChainNativeProjectionContext;
    let path = temp_db_path("pending-jail-empty-transcript");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            magnolia_period: 1.into(),
            cornus_period: FinalChainBlockNumber::MAX,
            ..Default::default()
        },
    )
    .unwrap();
    chain
        .authorize_reward_scheduler_joint_startup(91, 0.into())
        .unwrap();
    chain.complete_reward_scheduler_recovery(91).unwrap();
    let request_id = [0x39; 32];
    let plan = FinalChainPreparedExternalEvmRewardsStatsPlan {
        request_id,
        period: 1.into(),
        expected_prior_head: 0.into(),
        expected_runtime_generation: 0,
        distribution_stats: vec![],
        storage_update: FinalChainExternalEvmRewardsStatsUpdate {
            current_period: 1.into(),
            cache_current_period: false,
            clear_cached_stats: false,
            current_block_stats_rlp: vec![],
        },
    };
    let context = FinalChainNativeProjectionContext {
        request_id,
        projection_hash: [0; 32],
        invocations: vec![],
        rewards: Default::default(),
        lifecycle: vec![],
    };
    for data in [SLASHING_GET_JAILED_VALIDATORS_SELECTOR.to_vec(), {
        let mut input = SLASHING_GET_JAIL_BLOCK_SELECTOR.to_vec();
        input.extend([0; 32]);
        input
    }] {
        let transaction = FinalChainEvmTransactionInput {
            position: 0_u32.into(),
            hash: [0; 32],
            sender: [1; 20],
            receiver: Some(SLASHING_CONTRACT_ADDRESS),
            nonce: Default::default(),
            value: Default::default(),
            gas_price: Default::default(),
            gas_limit: 100_000.into(),
            data,
            rlp: vec![],
            kind: FINAL_CHAIN_EXECUTION_TX_KIND_SLASHING_CONTRACT,
            is_system: false,
        };
        let projection = FinalChainConcreteStateProjection {
            transaction_effects: vec![crate::FinalChainConcreteTransactionEffect {
                index: 0,
                transaction_rlp: encode_concrete_evm_transaction(&transaction),
                ..Default::default()
            }],
            ..Default::default()
        };
        let error = chain
            .external_evm_concrete_projection(
                FinalChainProjectionIdentity {
                    request_id,
                    state_api_epoch: 91,
                    block_number: 1.into(),
                    block_author: [0; 20],
                },
                &[transaction],
                &projection,
                &plan,
                &[],
                (Some(&context), None),
            )
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("FINAL_CHAIN_DELAYED_VIEW_REQUIRED")
        );
    }
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn concrete_nested_parent_reverted_eligibility_read_uses_frozen_snapshot() {
    let path = temp_db_path("concrete-nested-eligibility-read");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x61; 20];
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![genesis_validator(validator, U256::from(10_000u64))],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    let mut accounts = final_chain.current_account_snapshot().unwrap();
    let mut dpos = final_chain
        .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
        .unwrap();
    final_chain
        .advance_reward_reference_graph_block(&mut dpos, 1.into())
        .unwrap();
    let mut gas_snapshot = dpos.clone();
    let mut eligibility_snapshot = None;
    let mut slashing_read_snapshot = None;
    final_chain
        .replay_concrete_precompile_invocation(1.into(),
&FinalChainConcreteInvocation {
                transaction_index: 0,
                sequence: 0,
                depth: 2,
                call_type: 0,
                caller: [0x62; 20],
                contract: DPOS_CONTRACT_ADDRESS,
                input: DPOS_GET_TOTAL_ELIGIBLE_VOTES_SELECTOR.to_vec(),
                output: abi_word_from_u64(10).to_vec(),
                supplied_gas: DPOS_DEFAULT_METHOD_GAS,
                required_gas: DPOS_DEFAULT_METHOD_GAS,
                gas_used: DPOS_DEFAULT_METHOD_GAS,
                disposition: crate::concrete_state_projection::FINAL_CHAIN_CONCRETE_INVOCATION_PARENT_FRAME_REVERTED,
                ..Default::default()
            },
ConcreteNativeReplayState { dpos_snapshot: &mut dpos, dpos_gas_snapshot: &mut gas_snapshot, accounts: &mut accounts, head_block_number: FinalChainBlockNumber::GENESIS, dpos_eligibility_read_snapshot: &mut eligibility_snapshot, slashing_validator_snapshot: None, slashing_read_snapshot: &mut slashing_read_snapshot },)
        .unwrap();
    assert!(eligibility_snapshot.is_some());

    let dpos_before_oog = dpos.clone();
    let mut no_eligibility_snapshot = None;
    final_chain
        .replay_concrete_precompile_invocation(
            1.into(),
            &FinalChainConcreteInvocation {
                transaction_index: 1,
                sequence: 1,
                depth: 3,
                call_type: 3,
                caller: [0x63; 20],
                contract: DPOS_CONTRACT_ADDRESS,
                input: DPOS_GET_TOTAL_ELIGIBLE_VOTES_SELECTOR.to_vec(),
                supplied_gas: DPOS_DEFAULT_METHOD_GAS - 1,
                required_gas: DPOS_DEFAULT_METHOD_GAS,
                gas_used: 0,
                error: "out of gas".to_string(),
                disposition: FINAL_CHAIN_CONCRETE_INVOCATION_OWN_FRAME_REVERTED,
                ..Default::default()
            },
            ConcreteNativeReplayState {
                dpos_snapshot: &mut dpos,
                dpos_gas_snapshot: &mut gas_snapshot,
                accounts: &mut accounts,
                head_block_number: FinalChainBlockNumber::GENESIS,
                dpos_eligibility_read_snapshot: &mut no_eligibility_snapshot,
                slashing_validator_snapshot: None,
                slashing_read_snapshot: &mut slashing_read_snapshot,
            },
        )
        .unwrap();
    assert_eq!(dpos, dpos_before_oog);
    assert!(no_eligibility_snapshot.is_none());
    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn concrete_native_result_requires_exact_status_gas_logs_and_output() {
    let mut result = RlpStream::new_list(6);
    result.append(&Vec::<u8>::new());
    result.append(&[0u8; 20].as_slice());
    result.begin_list(0);
    result.append(&21_000u64);
    result.append(&String::new());
    result.append(&String::new());
    let effect = crate::concrete_state_projection::FinalChainConcreteTransactionEffect {
        execution_result_rlp: result.out().to_vec(),
        ..Default::default()
    };
    let receipt = NativeReceipt {
        status_code: 1,
        gas_used: 21_000.into(),
        cumulative_gas_used: 21_000.into(),
        logs: vec![],
        new_contract_address: None,
    };
    validate_concrete_native_execution_result(&effect, &receipt).unwrap();

    let mut wrong_gas = receipt;
    wrong_gas.gas_used = 20_999.into();
    assert!(
        validate_concrete_native_execution_result(&effect, &wrong_gas)
            .unwrap_err()
            .to_string()
            .contains("NATIVE_GAS_MISMATCH")
    );
}
