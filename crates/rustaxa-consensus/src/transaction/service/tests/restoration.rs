use super::*;

fn append_gas_price_transaction(stream: &mut RlpStream, gas_price: u64) {
    stream.begin_list(9);
    stream.append(&0u64);
    stream.append(&gas_price);
    stream.append(&21_000u64);
    stream.append_empty_data();
    stream.append(&0u64);
    stream.append_empty_data();
    stream.append(&27u64);
    stream.append(&1u64);
    stream.append(&1u64);
}

fn seed_gas_price_history(storage: &Storage, blocks: &[(u64, &[u64])]) -> Result<()> {
    for &(period, prices) in blocks {
        let mut period_rlp = RlpStream::new_list(4);
        period_rlp.append_empty_data();
        period_rlp.append_empty_data();
        period_rlp.begin_list(0);
        period_rlp.begin_list(prices.len());
        for &gas_price in prices {
            append_gas_price_transaction(&mut period_rlp, gas_price);
        }
        storage.period().write(period, &period_rlp.out())?;
    }
    Ok(())
}

fn seed_last_finalized_block(storage: &Storage, block: u64) -> Result<()> {
    storage
        .final_chain()
        .write_block_header(block, H256::zero(), &[], &[])
        .context("seed_last_finalized_block")
}

#[test]
fn restore_defaults_missing_count_to_zero() -> Result<()> {
    let (service, path) = build_service_with_defaults(
        None,
        16,
        GasPricerConfig {
            percentile: 50,
            minimum_price: ethereum_types::U256::one(),
            history_blocks: 10,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let runtime = service.lock()?;

    assert_eq!(runtime.sidecar.transaction_count(), 0);

    drop(runtime);
    drop(service);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn restore_reads_persisted_count() -> Result<()> {
    let (service, path) = build_service_with_defaults(
        Some(73),
        16,
        GasPricerConfig {
            percentile: 50,
            minimum_price: ethereum_types::U256::one(),
            history_blocks: 10,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let runtime = service.lock()?;

    assert_eq!(runtime.sidecar.transaction_count(), 73);

    drop(runtime);
    drop(service);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn restored_owner_keeps_storage_queue_sidecar_and_packing_coherent() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_transaction_service_coherence");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let service = TransactionService::restore(
        storage.clone(),
        TransactionServiceConfig {
            queue_max_size: 8,
            gas_pricer_config: GasPricerConfig {
                percentile: 50,
                minimum_price: ethereum_types::U256::one(),
                history_blocks: 0,
                is_light_node: false,
                blocks_gas_pricer: false,
            },
            proposal_dag_gas_limit: 42_000,
        },
    )?;
    let runtime = service.lock()?;

    assert!(Arc::ptr_eq(&runtime.storage, &storage));
    assert_eq!(runtime.sidecar.transaction_count(), 0);
    assert_eq!(runtime.queue.size(), 0);
    assert!(!runtime.transaction_packing.is_active()?);
    assert_eq!(runtime.proposal_dag_gas_limit, 42_000);
    assert!(runtime.last_drop_observed.is_none());

    drop(runtime);
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn gas_pricer_updates_history_and_ignores_empty_blocks() -> Result<()> {
    let temp_dir = unique_temp_dir("rustaxa_consensus_transaction_service_test_gas_oracle");
    let storage = Arc::new(Storage::new(Config::new(temp_dir.clone()))?);
    let config = GasPricerConfig {
        percentile: 50,
        minimum_price: ethereum_types::U256::one(),
        history_blocks: 10,
        is_light_node: false,
        blocks_gas_pricer: true,
    };
    let service = TransactionService::restore(
        storage,
        TransactionServiceConfig {
            queue_max_size: 16,
            gas_pricer_config: config,
            proposal_dag_gas_limit: 1_000_000,
        },
    )?;
    let mut runtime = service.lock()?;

    runtime
        .gas_price_oracle
        .update_from_gas_prices(std::iter::empty::<ethereum_types::U256>());
    assert_eq!(
        runtime.gas_price_oracle.bid(),
        ethereum_types::U256::from(1_u64)
    );

    for price in [1_u64, 2, 3, 4, 5] {
        runtime
            .gas_price_oracle
            .update_from_gas_prices([ethereum_types::U256::from(price)]);
    }
    assert_eq!(
        runtime.gas_price_oracle.bid(),
        ethereum_types::U256::from(3_u64)
    );

    std::fs::remove_dir_all(temp_dir)?;
    Ok(())
}

#[test]
fn restore_restores_gas_history_and_restarts() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_transaction_service_restart");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    seed_gas_price_history(&storage, &[(2, &[9, 5]), (1, &[8])])?;
    seed_last_finalized_block(&storage, 2)?;

    for _ in 0..2 {
        let service = TransactionService::restore(
            storage.clone(),
            TransactionServiceConfig {
                queue_max_size: 16,
                gas_pricer_config: GasPricerConfig {
                    percentile: 50,
                    minimum_price: ethereum_types::U256::one(),
                    history_blocks: 10,
                    is_light_node: false,
                    blocks_gas_pricer: true,
                },
                proposal_dag_gas_limit: 1_000_000,
            },
        )?;
        let runtime = service.lock()?;
        assert_eq!(
            runtime.gas_price_oracle.bid(),
            ethereum_types::U256::from(5_u64)
        );
    }

    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn light_mode_stops_without_full_missing_history() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_transaction_service_light_history");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    seed_gas_price_history(&storage, &[(2, &[9])])?;
    seed_last_finalized_block(&storage, 3)?;

    let light = TransactionService::restore(
        storage.clone(),
        TransactionServiceConfig {
            queue_max_size: 16,
            gas_pricer_config: GasPricerConfig {
                percentile: 50,
                minimum_price: ethereum_types::U256::from(7_u64),
                history_blocks: 10,
                is_light_node: true,
                blocks_gas_pricer: true,
            },
            proposal_dag_gas_limit: 1_000_000,
        },
    )?;
    let runtime = light.lock()?;
    assert_eq!(
        runtime.gas_price_oracle.bid(),
        ethereum_types::U256::from(7_u64)
    );

    let err = TransactionService::restore(
        storage,
        TransactionServiceConfig {
            queue_max_size: 16,
            gas_pricer_config: GasPricerConfig {
                percentile: 50,
                minimum_price: ethereum_types::U256::one(),
                history_blocks: 10,
                is_light_node: false,
                blocks_gas_pricer: true,
            },
            proposal_dag_gas_limit: 1_000_000,
        },
    )
    .err()
    .expect("full-node history restore must reject missing period data");
    assert!(
        format!("{err:#}").contains("missing finalized transactions for block 3"),
        "unexpected restoration error: {err:#}"
    );

    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn pool_bid_respects_queue_limit_and_oracle_floor() -> Result<()> {
    let temp_dir = unique_temp_dir("rustaxa_consensus_transaction_service_test_pool_bid");
    let storage = Arc::new(Storage::new(Config::new(temp_dir.clone()))?);
    let service = TransactionService::restore(
        storage,
        TransactionServiceConfig {
            queue_max_size: 100,
            gas_pricer_config: GasPricerConfig {
                percentile: 50,
                minimum_price: ethereum_types::U256::from(4_u64),
                history_blocks: 0,
                is_light_node: false,
                blocks_gas_pricer: false,
            },
            proposal_dag_gas_limit: 42_000,
        },
    )?;
    {
        let mut runtime = service.lock()?;
        runtime
            .queue
            .insert(
                crate::transaction::queue::TransactionQueueEntry {
                    hash: ethereum_types::H256::from_low_u64_be(1),
                    sender: ethereum_types::H160::from_low_u64_be(1),
                    nonce: ethereum_types::U256::zero(),
                    gas_price: ethereum_types::U256::from(2_u64),
                    gas: 21_000,
                    data_size: 0,
                    rlp: vec![1],
                    last_block_number: 0,
                },
                true,
            )
            .expect("queue insert should work");
        runtime
            .queue
            .insert(
                crate::transaction::queue::TransactionQueueEntry {
                    hash: ethereum_types::H256::from_low_u64_be(2),
                    sender: ethereum_types::H160::from_low_u64_be(2),
                    nonce: ethereum_types::U256::zero(),
                    gas_price: ethereum_types::U256::from(4_u64),
                    gas: 21_000,
                    data_size: 0,
                    rlp: vec![2],
                    last_block_number: 0,
                },
                true,
            )
            .expect("queue insert should work");

        let pool_price = runtime.queue.min_gas_price_for_block_inclusion(42_000);
        assert_eq!(pool_price, ethereum_types::U256::from(3_u64));
        assert_eq!(
            runtime.gas_price_oracle.configured_bid(pool_price),
            ethereum_types::U256::from(4_u64)
        );
        runtime.sidecar.gas_estimation_cache_insert(
            H256::from_low_u64_be(2),
            7,
            19_000,
            vec![0xC1],
        )?;
    }
    assert_eq!(
        U256::from_big_endian(&service.gas_price_bid()?),
        U256::from(4_u64)
    );
    assert_eq!(service.queue_size()?, 2);
    assert_eq!(service.queue_transaction_groups()?.len(), 2);
    assert_eq!(service.queue_proposable_accounts()?.len(), 2);
    assert!(!service.queue_non_proposable_over_limit()?);
    assert_eq!(
        service.plan_gas_estimation(TransactionServiceGasEstimationRequest {
            hash: H256::from_low_u64_be(1),
            declared_gas: 21_000,
            proposal_period: 7,
            estimate_gas_limit: 30_000,
        })?,
        TransactionServiceGasEstimationPlan::Declared { gas_used: 21_000 }
    );
    assert_eq!(
        service.plan_gas_estimation(TransactionServiceGasEstimationRequest {
            hash: H256::from_low_u64_be(2),
            declared_gas: 50_000,
            proposal_period: 7,
            estimate_gas_limit: 30_000,
        })?,
        TransactionServiceGasEstimationPlan::Cached {
            gas_used: 19_000,
            result_rlp: vec![0xC1],
        }
    );
    assert_eq!(
        service.plan_gas_estimation(TransactionServiceGasEstimationRequest {
            hash: H256::from_low_u64_be(3),
            declared_gas: 50_000,
            proposal_period: 7,
            estimate_gas_limit: 30_000,
        })?,
        TransactionServiceGasEstimationPlan::ExecuteEvm
    );

    std::fs::remove_dir_all(temp_dir)?;
    Ok(())
}

#[test]
fn invalid_gas_config_fails_before_service_publication() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_transaction_service_invalid_config");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let error = TransactionService::restore(
        storage,
        TransactionServiceConfig {
            queue_max_size: 8,
            gas_pricer_config: GasPricerConfig {
                percentile: 101,
                minimum_price: ethereum_types::U256::one(),
                history_blocks: 1,
                is_light_node: false,
                blocks_gas_pricer: true,
            },
            proposal_dag_gas_limit: 42_000,
        },
    )
    .err()
    .expect("invalid percentile must reject construction");
    assert!(error.to_string().contains("percentile"));
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn poisoned_service_lock_uses_stable_identifier() -> Result<()> {
    let (service, path) = build_service_with_defaults(
        None,
        8,
        GasPricerConfig {
            percentile: 50,
            minimum_price: ethereum_types::U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    std::thread::scope(|scope| {
        let handle = scope.spawn(|| {
            let _guard = service.state.lock().unwrap();
            panic!("poison native transaction service");
        });
        assert!(handle.join().is_err());
    });
    assert_eq!(
        service
            .lock()
            .err()
            .expect("poisoned service must reject locking")
            .to_string(),
        DAG_TRANSACTION_SERVICE_TRANSACTION_LOCK_POISONED
    );
    std::fs::remove_dir_all(path)?;
    Ok(())
}
