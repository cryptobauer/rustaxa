//! Checks DAG and FinalChain limits and stale cursor rejection.

use super::*;

#[test]
fn finalization_advancement_validates_dag_and_reaches_next_leaf() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_finalization_advance_dag");
    let first_hash = H256::repeat_byte(2);
    let anchor_hash = H256::repeat_byte(3);
    {
        let mut dag_state = dag.lock_dag().unwrap();
        dag_state
            .state
            .add_block(DagManagerBlock {
                hash: first_hash,
                pivot: H256::repeat_byte(1),
                tips: Vec::new(),
                level: 1,
                difficulty: 90,
            })
            .unwrap();
        dag_state
            .state
            .add_block(DagManagerBlock {
                hash: anchor_hash,
                pivot: first_hash,
                tips: Vec::new(),
                level: 2,
                difficulty: 90,
            })
            .unwrap();
    }
    let storage = manager.lock().storage.clone();
    save_dag_block_to_storage(
        storage.as_ref(),
        first_hash,
        1,
        0,
        &finalization_dag_block_rlp(H256::repeat_byte(1), 1),
    )
    .unwrap();
    save_dag_block_to_storage(
        storage.as_ref(),
        anchor_hash,
        2,
        0,
        &finalization_dag_block_rlp(first_hash, 2),
    )
    .unwrap();
    let mut write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    write_set.anchor_hash = anchor_hash;
    write_set.dag_block_period_writes = vec![
        PbftFinalizationPositionedHash {
            hash: first_hash,
            position: 0,
        },
        PbftFinalizationPositionedHash {
            hash: anchor_hash,
            position: 1,
        },
    ];
    let mut runtime = manager.lock();
    install_owned_finalization_runtime(
        &mut runtime,
        write_set,
        PbftFinalizationCleanupIntent {
            set_dag_block_order: true,
            finalize_final_chain: true,
            ..empty_finalization_cleanup()
        },
        false,
        Some(vec![
            PbftFinalizationRuntimeAction::SetDagBlockOrder,
            PbftFinalizationRuntimeAction::FinalizeFinalChain,
        ]),
    );

    let (step, expired_hashes, refresh_counters) = runtime
        .advance_finalization_set_dag_order(&dag, 0)
        .expect("native DAG order validates");
    assert!(expired_hashes.is_empty());
    assert!(refresh_counters);
    let dag_state = dag.lock_dag().unwrap();
    assert_eq!(dag_state.state.period(), 1);
    assert_eq!(dag_state.state.anchor(), anchor_hash);
    let drain = runtime
        .continue_finalization_executor_from_step(step)
        .expect("owned drain reaches the next external leaf");
    let drain = runtime
        .finish_finalization_executor(Ok(drain))
        .expect("active boundary remains retained");

    assert_eq!(
        drain.next_step.action,
        Some(PbftFinalizationRuntimeAction::FinalizeFinalChain)
    );
    assert!(runtime.finalization_runtime_session.is_some());
    assert!(runtime.finalization_runtime_plan.is_some());

    drop(runtime);
    drop(manager);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_dag_advancement_rejects_stale_cursor_before_mutation() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_finalization_advance_dag_stale");
    let write_set = finalization_sortition_write_set(
        1,
        true,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let initial_period = dag.lock_dag().unwrap().state.period();
    let mut runtime = manager.lock();
    install_owned_finalization_runtime(
        &mut runtime,
        write_set,
        PbftFinalizationCleanupIntent {
            set_dag_block_order: true,
            ..empty_finalization_cleanup()
        },
        false,
        Some(vec![PbftFinalizationRuntimeAction::SetDagBlockOrder]),
    );

    let (step, expired_hashes, refresh_counters) = runtime
        .advance_finalization_set_dag_order(&dag, 1)
        .expect("stale cursor returns a terminal step");
    assert_eq!(
        step.runtime_status,
        PbftFinalizationRuntimeStatus::ActionMismatch
    );
    assert!(expired_hashes.is_empty());
    assert!(!refresh_counters);
    assert_eq!(dag.lock_dag().unwrap().state.period(), initial_period);

    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_advancement_failure_and_stale_cursor_clear_runtime() {
    for (name, stale_cursor) in [("failure", false), ("stale", true)] {
        let (path, manager, _dag) =
            finalization_sortition_services(&format!("pbft_manager_finalization_advance_{name}"));
        let write_set = finalization_sortition_write_set(
            1,
            false,
            finalization_period_data(H256::repeat_byte(4), 0, &[]),
        );
        let mut runtime = manager.lock();
        install_owned_finalization_runtime(
            &mut runtime,
            write_set,
            PbftFinalizationCleanupIntent {
                finalize_final_chain: true,
                ..empty_finalization_cleanup()
            },
            false,
            Some(vec![PbftFinalizationRuntimeAction::FinalizeFinalChain]),
        );

        let step = runtime
            .fail_finalization_external_effect(
                u32::from(stale_cursor),
                77,
                "PBFT_FINALIZE_TEST_EXTERNAL_FAILURE".to_string(),
            )
            .expect("failure report returns a terminal step");
        let drain = runtime
            .continue_finalization_executor_from_step(step)
            .expect("terminal step projects");
        let drain = runtime
            .finish_finalization_executor(Ok(drain))
            .expect("terminal boundary clears");

        assert_eq!(
            drain.next_step.runtime_status,
            if stale_cursor {
                PbftFinalizationRuntimeStatus::ActionMismatch
            } else {
                PbftFinalizationRuntimeStatus::ActionFailed
            }
        );
        assert_eq!(
            drain.next_step.error_code,
            if stale_cursor {
                "PBFT_FINALIZE_RUNTIME_CURSOR_MISMATCH"
            } else {
                "PBFT_FINALIZE_TEST_EXTERNAL_FAILURE"
            }
        );
        assert!(runtime.finalization_runtime_session.is_none());
        assert!(runtime.finalization_runtime_plan.is_none());

        drop(runtime);
        drop(manager);
        let _ = std::fs::remove_dir_all(path);
    }
}

#[test]
fn finalization_advancement_validates_final_chain_facts() {
    for (name, last_block, accepted) in [("accepted", 1, true), ("mismatch", 0, false)] {
        let (path, manager, _dag) = finalization_sortition_services(&format!(
            "pbft_manager_finalization_advance_final_chain_{name}"
        ));
        let write_set = finalization_sortition_write_set(
            1,
            false,
            finalization_period_data(H256::repeat_byte(4), 0, &[]),
        );
        let mut runtime = manager.lock();
        install_owned_finalization_runtime(
            &mut runtime,
            write_set,
            PbftFinalizationCleanupIntent {
                finalize_final_chain: true,
                advance_period: true,
                ..empty_finalization_cleanup()
            },
            false,
            Some(vec![
                PbftFinalizationRuntimeAction::FinalizeFinalChain,
                PbftFinalizationRuntimeAction::AdvancePeriod,
            ]),
        );

        let step = runtime
            .advance_finalization_live_mutation(0, |action, write_set| {
                let mut report = base_owned_finalization_live_report(action, write_set);
                report.final_chain_dispatched = true;
                report.final_chain_blocks_per_year = write_set.blocks_per_year;
                report.final_chain_last_block = last_block;
                report
            })
            .expect("FinalChain report validates");
        let drain = runtime
            .continue_finalization_executor_from_step(step)
            .expect("FinalChain result projects");
        let drain = runtime
            .finish_finalization_executor(Ok(drain))
            .expect("FinalChain boundary finishes");

        if accepted {
            assert_eq!(
                drain.next_step.action,
                Some(PbftFinalizationRuntimeAction::AdvancePeriod)
            );
            assert!(runtime.finalization_runtime_session.is_some());
        } else {
            assert_eq!(
                drain.next_step.runtime_status,
                PbftFinalizationRuntimeStatus::ActionFailed
            );
            assert_eq!(
                drain.next_step.error_code,
                "PBFT_FINALIZE_LIVE_MUTATION_FINAL_CHAIN_LAST_BLOCK_MISMATCH"
            );
            assert!(runtime.finalization_runtime_session.is_none());
        }

        drop(runtime);
        drop(manager);
        let _ = std::fs::remove_dir_all(path);
    }
}
