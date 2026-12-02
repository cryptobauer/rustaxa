use super::*;

#[test]
fn verified_reopen_replaces_epoch_resets_timer_and_invalidates_pending() {
    let mut runtime = FinalChainRewardSchedulerRuntime::new(7.into());
    make_live(&mut runtime, 11);
    let basis = runtime.basis(11, 7.into(), 8.into(), [1; 32]).unwrap();
    let publication = binding(basis);
    runtime.arm(basis.successor(15), publication).unwrap();
    apply_verified_reopen(&mut runtime, 11, 12, 7.into()).unwrap();
    assert_eq!(runtime.next_cleanup_block, 0);
    assert!(runtime.install_applied(publication).is_err());
    assert!(runtime.basis(11, 7.into(), 8.into(), [2; 32]).is_err());
    runtime.complete_recovery(12).unwrap();
    assert!(runtime.basis(12, 7.into(), 8.into(), [2; 32]).is_ok());
}

#[test]
fn verified_discard_is_retained_across_reopen_load_failure() {
    let mut runtime = FinalChainRewardSchedulerRuntime::new(7.into());
    make_live(&mut runtime, 11);
    runtime.record_verified_discard(11, 12, 7.into()).unwrap();
    assert!(runtime.basis(11, 7.into(), 8.into(), [1; 32]).is_err());
    runtime.validate_bound_recovery_epoch(12).unwrap();
    assert!(runtime.validate_bound_recovery_epoch(13).is_err());
    assert!(runtime.complete_verified_reopen(12, 8.into()).is_err());
    assert!(runtime.complete_verified_reopen(12, 7.into()).unwrap());
    runtime.complete_verified_discard_recovery(12).unwrap();
    assert!(runtime.basis(12, 7.into(), 8.into(), [2; 32]).is_ok());
}

#[test]
fn joint_startup_recovery_advances_with_zero_timer_and_retries_exact_binding() {
    let mut runtime = FinalChainRewardSchedulerRuntime::new(7.into());
    runtime.authorize_joint_startup(11, 7.into()).unwrap();
    let publication = FinalChainRewardSchedulerPublicationBinding {
        request_id: [1; 32],
        expected_parent: 7.into(),
        period: 8.into(),
        state_api_epoch: 11,
        concrete_database_id: [3; 32],
        concrete_generation: 10,
        concrete_projection_hash: [4; 32],
        publication_plan_id: [5; 32],
    };
    runtime
        .install_recovered_publication(11, publication)
        .unwrap();
    assert_eq!(runtime.next_cleanup_block, 0);
    assert_eq!(
        runtime
            .install_recovered_publication(11, publication)
            .unwrap(),
        FinalChainRewardSchedulerInstall::AlreadyInstalled
    );
    assert!(
        runtime
            .install_applied(FinalChainRewardSchedulerPublicationBinding {
                request_id: [1; 32],
                expected_parent: 8.into(),
                period: 9.into(),
                state_api_epoch: 11,
                concrete_database_id: [3; 32],
                concrete_generation: 10,
                concrete_projection_hash: [4; 32],
                publication_plan_id: [5; 32],
            })
            .is_err()
    );
}

#[test]
fn verified_reopen_resets_cached_skip_without_persisting_timer() {
    let mut runtime = FinalChainRewardSchedulerRuntime::new(3.into());
    make_live(&mut runtime, 11);
    runtime.next_cleanup_block = 101;
    let basis = runtime.basis(11, 3.into(), 4.into(), [4; 32]).unwrap();
    let jail_blocks = BTreeMap::from([([7; 20], 4)]);
    assert!(!basis.plan_cleanup(&[[7; 20]], &jail_blocks).ran);

    apply_verified_reopen(&mut runtime, 11, 12, 3.into()).unwrap();
    runtime.complete_recovery(12).unwrap();
    let reopened = runtime.basis(12, 3.into(), 4.into(), [5; 32]).unwrap();
    let plan = reopened.plan_cleanup(&[[7; 20]], &jail_blocks);
    assert!(plan.ran);
    assert!(plan.retained_validators.is_empty());
}

#[test]
fn live_recovery_requires_retained_exact_candidate() {
    let mut runtime = FinalChainRewardSchedulerRuntime::new(7.into());
    make_live(&mut runtime, 11);
    let basis = runtime.basis(11, 7.into(), 8.into(), [1; 32]).unwrap();
    let publication = binding(basis);
    assert!(
        runtime
            .validate_recovery_publication(11, publication)
            .is_err()
    );
    runtime.arm(basis.successor(15), publication).unwrap();
    runtime
        .validate_recovery_publication(11, publication)
        .unwrap();
}

#[test]
fn commit_epoch_restoration_requires_exact_pending_candidate() {
    let mut runtime = FinalChainRewardSchedulerRuntime::new(7.into());
    make_live(&mut runtime, 11);
    let basis = runtime.basis(11, 7.into(), 8.into(), [1; 32]).unwrap();
    let publication = binding(basis);
    assert!(runtime.validate_pending_publication(publication).is_err());
    runtime.arm(basis.successor(15), publication).unwrap();
    runtime.validate_pending_publication(publication).unwrap();
    assert!(
        runtime
            .validate_pending_publication(FinalChainRewardSchedulerPublicationBinding {
                state_api_epoch: 12,
                ..publication
            })
            .is_err()
    );
}
