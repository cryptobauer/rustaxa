//! Checks dynamic lambda and finalization planning from native facts.

use super::*;

#[test]
fn dynamic_lambda_planning_and_storage_lookup_are_owned_by_native_service() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_dynamic_lambda");
    storage
        .metadata()
        .write_period_lambda(19, 1_234)
        .expect("period lambda persists");
    storage
        .metadata()
        .write_period_lambda(0, 999)
        .expect("period-zero lambda persists for lower-bound regression");
    let service = PbftService::restore(storage, config(1)).unwrap();

    let decision = service
        .plan_finalization_dynamic_lambda(dynamic_lambda_fact(20))
        .expect("dynamic-lambda decision succeeds");
    assert_eq!(decision.plan.status, PbftFinalizationStatus::Accepted);
    assert!(decision.plan.apply_dynamic_lambda_update);
    assert_eq!(decision.plan.period_lambda, 1_500);
    assert_eq!(decision.plan.blocks_per_year, 9_275_294);
    assert_eq!(decision.plan.rounds_count_dynamic_lambda, 0);
    assert_eq!(decision.plan.dynamic_lambda, 1_490);
    assert_eq!(
        decision.last_saved_period_lambda,
        PbftFinalizationPeriodLambdaLookup {
            found: true,
            value: 1_234,
        }
    );

    let missing = service
        .plan_finalization_dynamic_lambda(dynamic_lambda_fact(0))
        .expect("period zero has no prior lambda");
    assert_eq!(
        missing.last_saved_period_lambda,
        PbftFinalizationPeriodLambdaLookup {
            found: false,
            value: 0,
        }
    );

    let mut inactive_fact = dynamic_lambda_fact(20);
    inactive_fact.dynamic_lambda_active = false;
    let inactive = service
        .plan_finalization_dynamic_lambda(inactive_fact)
        .expect("inactive dynamic-lambda decision succeeds");
    assert!(!inactive.plan.apply_dynamic_lambda_update);
    assert!(!inactive.last_saved_period_lambda.found);

    let mut rejected_fact = dynamic_lambda_fact(20);
    rejected_fact.config.lambda_change_interval = 0;
    let rejected = service
        .plan_finalization_dynamic_lambda(rejected_fact)
        .expect("rejected policy does not read prior lambda");
    assert_eq!(rejected.plan.status, PbftFinalizationStatus::ContractError);
    assert!(!rejected.last_saved_period_lambda.found);

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn plan_finalization_intent_derives_live_chain_state_and_head_payload() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_finalize_intent");
    let service = PbftService::restore(storage, config(1)).unwrap();

    let block_hash = H256::repeat_byte(0x11);
    let block_period = 1;
    let block_prev_hash = H256::zero();
    let anchor_hash = H256::repeat_byte(0x22);

    let plan = service
        .plan_finalization_intent(service_finalization_intent(
            block_hash,
            block_period,
            block_prev_hash,
            anchor_hash,
        ))
        .unwrap();
    assert_eq!(plan.status, PbftFinalizationStatus::Accepted);
    assert_eq!(
        plan.storage_write_intent.pbft_head_hash,
        service.pbft_chain_head().head_hash
    );
    assert_eq!(plan.storage_write_intent.pbft_block_hash, block_hash);

    let expected_payload = service
        .chain()
        .finalization_snapshot(block_hash, Some(true))
        .unwrap()
        .1;
    assert_eq!(
        plan.storage_write_intent.pbft_head_payload,
        expected_payload
    );

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn plan_finalization_intent_rejects_stale_previous_hash_mismatch_for_non_advance() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_finalize_intent_stale");
    let service = PbftService::restore(storage, config(1)).unwrap();
    service
        .pbft_chain_update(H256::repeat_byte(0x12), H256::zero())
        .unwrap();
    service
        .pbft_chain_update(H256::repeat_byte(0x13), H256::zero())
        .unwrap();

    let plan = service
        .plan_finalization_intent(service_finalization_intent(
            H256::repeat_byte(0x14),
            2,
            H256::repeat_byte(0x55),
            H256::repeat_byte(0x33),
        ))
        .unwrap();
    assert_eq!(plan.status, PbftFinalizationStatus::StalePeriod);

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn plan_finalization_intent_rejects_previous_hash_mismatch_on_advance() {
    let (path, storage) =
        temp_storage("rustaxa_consensus_pbft_service_finalize_intent_prev_mismatch");
    let service = PbftService::restore(storage, config(1)).unwrap();
    service
        .pbft_chain_update(H256::repeat_byte(0x12), H256::zero())
        .unwrap();
    service
        .pbft_chain_update(H256::repeat_byte(0x13), H256::zero())
        .unwrap();

    let plan = service
        .plan_finalization_intent(service_finalization_intent(
            H256::repeat_byte(0x14),
            3,
            H256::repeat_byte(0x55),
            H256::repeat_byte(0x33),
        ))
        .unwrap();
    assert_eq!(plan.status, PbftFinalizationStatus::PreviousHashMismatch);

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn plan_finalization_intent_reports_poisoned_chain_lock() {
    let (path, storage) =
        temp_storage("rustaxa_consensus_pbft_service_finalize_intent_poisoned_chain");
    let service = PbftService::restore(storage, config(1)).unwrap();
    let chain = service.chain().clone();
    let poison = thread::spawn(move || {
        let _guard = chain.write().unwrap();
        panic!("poison PBFT chain lock");
    });
    assert!(poison.join().is_err());

    let error = service
        .plan_finalization_intent(service_finalization_intent(
            H256::repeat_byte(0x11),
            1,
            H256::zero(),
            H256::repeat_byte(0x22),
        ))
        .expect_err("poisoned chain lock should fail chain-derived planning");
    assert_eq!(error.to_string(), "PBFT_CHAIN_SERVICE_LOCK_POISONED");

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}
