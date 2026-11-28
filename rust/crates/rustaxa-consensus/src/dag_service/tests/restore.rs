//! Checks DAG storage restore and lock failures.

use super::*;

#[test]
fn fresh_restore_publishes_complete_empty_session_owner() -> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_fresh");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let service = DagService::restore(
        storage.clone(),
        DagServiceConfig {
            genesis_hash: H256::repeat_byte(1),
            dag_expiry_limit: 32,
            max_levels_per_period: 100,
        },
    )?;
    let runtime = service.lock()?;
    assert!(Arc::ptr_eq(&runtime.storage, &storage));
    assert_eq!(runtime.state.anchor(), H256::repeat_byte(1));
    assert_eq!(runtime.next_proposer_session_id, 1);
    assert_eq!(runtime.next_verify_block_session_id, 1);
    assert_eq!(runtime.next_add_block_session_id, 1);
    assert!(runtime.proposer_sessions.is_empty());
    assert!(runtime.proposer_retry_states.is_empty());
    assert!(runtime.verify_block_session.is_none());
    assert!(runtime.pending_add_block.is_none());
    drop(runtime);
    drop(service);
    let restarted = DagService::restore(
        storage.clone(),
        DagServiceConfig {
            genesis_hash: H256::repeat_byte(1),
            dag_expiry_limit: 32,
            max_levels_per_period: 100,
        },
    )?;
    assert_eq!(restarted.lock()?.state.anchor(), H256::repeat_byte(1));
    drop(restarted);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn poisoned_lock_returns_stable_identifier() -> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_poison");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let service = Arc::new(DagService::restore(
        storage.clone(),
        DagServiceConfig {
            genesis_hash: H256::repeat_byte(2),
            dag_expiry_limit: 8,
            max_levels_per_period: 10,
        },
    )?);
    let poison_owner = service.clone();
    let _ = std::thread::spawn(move || {
        let _guard = poison_owner.lock().expect("lock before poisoning");
        panic!("poison dag service");
    })
    .join();
    let error = service.lock().err().expect("poisoned lock must fail");
    assert_eq!(error.to_string(), DAG_TRANSACTION_SERVICE_DAG_LOCK_POISONED);
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn restore_rebuilds_persisted_head_and_non_finalized_graph() -> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_restore");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let genesis = H256::repeat_byte(1);
    let anchor_rlp = dag_block(genesis, 3, 3);
    let anchor = dag_manager_block_from_rlp(&anchor_rlp)?;
    let live_rlp = dag_block(anchor.hash, 4, 4);
    let live = dag_manager_block_from_rlp(&live_rlp)?;

    seed_pbft_head(storage.as_ref(), 1, anchor.hash)?;
    storage.dag().write(
        anchor.hash,
        anchor.level,
        anchor.tips.len() as u64,
        &anchor_rlp,
    )?;
    storage
        .dag()
        .write(live.hash, live.level, live.tips.len() as u64, &live_rlp)?;

    let service = DagService::restore(
        storage.clone(),
        DagServiceConfig {
            genesis_hash: genesis,
            dag_expiry_limit: 32,
            max_levels_per_period: 100,
        },
    )?;
    let runtime = service.lock()?;
    assert_eq!(runtime.state.period(), 1);
    assert_eq!(runtime.state.anchor(), anchor.hash);
    assert!(runtime.state.has_vertex(live.hash));
    assert_eq!(runtime.state.max_level(), 4);
    assert_eq!(runtime.state.non_finalized_min_difficulty(), 3);
    assert_eq!(runtime.state.non_finalized_blocks_size().1, 2);
    drop(runtime);
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn restore_fails_before_publication_when_persisted_anchor_is_missing() -> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_missing_anchor");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    seed_pbft_head(storage.as_ref(), 1, H256::repeat_byte(9))?;
    let error = DagService::restore(
        storage.clone(),
        DagServiceConfig {
            genesis_hash: H256::repeat_byte(1),
            dag_expiry_limit: 32,
            max_levels_per_period: 100,
        },
    )
    .err()
    .expect("missing anchor must reject restoration");
    assert!(
        error
            .to_string()
            .contains("DAG_RUNTIME_RESTORE_ANCHOR_BLOCK")
    );
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn runtime_period_block_hash_exposes_canonical_genesis_anchor() -> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_genesis_period_hash");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let service = DagService::restore(
        storage.clone(),
        DagServiceConfig {
            genesis_hash: H256::repeat_byte(1),
            dag_expiry_limit: 32,
            max_levels_per_period: 100,
        },
    )?;

    let lookup = service.runtime_period_block_hash(0)?;
    assert!(lookup.found);
    assert_eq!(lookup.hash, H256::zero());

    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn restore_fails_before_publication_on_malformed_non_finalized_payload() -> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_malformed");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    storage.dag().write(H256::repeat_byte(7), 1, 0, &[0xc0])?;
    let error = DagService::restore(
        storage.clone(),
        DagServiceConfig {
            genesis_hash: H256::repeat_byte(1),
            dag_expiry_limit: 32,
            max_levels_per_period: 100,
        },
    )
    .err()
    .expect("malformed DAG payload must reject restoration");
    assert!(
        error
            .to_string()
            .contains("DAG_RUNTIME_RESTORE_NON_FINALIZED_BLOCKS"),
        "{error:#}"
    );
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
