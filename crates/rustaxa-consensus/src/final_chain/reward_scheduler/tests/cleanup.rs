use super::*;

#[test]
fn absent_reset_cleanup_preserves_semantics_and_nonzero_due_timer() {
    use crate::native_projection_context::{
        FinalChainLifecycleAuthority, validate_lifecycle_authority,
    };
    let context = reset_cleanup_context();
    let authority = FinalChainLifecycleAuthority {
        request_id: [1; 32],
        state_api_epoch: 11,
        projection_hash: [2; 32],
        receipts: context.lifecycle.clone(),
    };
    validate_lifecycle_authority(&context, &authority, [1; 32], 11, [2; 32], &[(0, [8; 32])])
        .unwrap();
    let basis = due_basis();
    let validator = [4; 20];
    let jailed = vec![validator];
    let blocks = BTreeMap::from([(validator, 7)]);
    let ordinary = basis.plan_cleanup(&jailed, &blocks);
    assert!(ordinary.ran);
    let plan = super::super::super::plan_bound_cleanup(
        basis,
        &jailed,
        &blocks,
        None,
        &Default::default(),
        Some(&context),
    )
    .unwrap();
    assert!(!plan.ran);
    assert_eq!(plan.successor, basis.successor(3));
    assert_eq!(jailed, vec![validator]);
    assert_ne!(plan.successor, ordinary.successor);
    let mut forged = authority.clone();
    forged.receipts[0].token += 1;
    assert!(
        validate_lifecycle_authority(&context, &forged, [1; 32], 11, [2; 32], &[(0, [8; 32])])
            .is_err()
    );
    assert!(
        validate_lifecycle_authority(&context, &authority, [1; 32], 12, [2; 32], &[(0, [8; 32])])
            .is_err()
    );
    assert!(
        validate_lifecycle_authority(&context, &authority, [9; 32], 11, [2; 32], &[(0, [8; 32])])
            .is_err()
    );
    assert!(
        validate_lifecycle_authority(&context, &authority, [1; 32], 11, [9; 32], &[(0, [8; 32])])
            .is_err()
    );
}

#[test]
fn cleanup_requires_exact_absence_and_keeps_ordinary_branches() {
    use rustaxa_types::concrete_state::ConcreteRead;
    let context = reset_cleanup_context();
    let basis = due_basis();
    let validator = [4; 20];
    let jailed = vec![validator];
    let blocks = BTreeMap::from([(validator, 7)]);
    let ordinary = basis.plan_cleanup(&jailed, &blocks);
    let plan = |ctx: &crate::native_projection_context::FinalChainNativeProjectionContext| {
        super::super::super::plan_bound_cleanup(
            basis,
            &jailed,
            &blocks,
            None,
            &Default::default(),
            Some(ctx),
        )
    };
    for value in [ConcreteRead::Tombstone, ConcreteRead::Present(Vec::new())] {
        let mut bad = context.clone();
        bad.rewards.raw_reads[0].value = value;
        assert!(plan(&bad).is_err());
    }
    let mut missing = context.clone();
    missing.rewards.raw_reads.clear();
    assert_eq!(plan(&missing).unwrap(), ordinary);
    let mut wrong = context.clone();
    wrong.rewards.raw_reads[0].key.0[31] = 3;
    assert_eq!(plan(&wrong).unwrap(), ordinary);
    let mut wrong_address = context.clone();
    wrong_address.rewards.raw_reads[0].address = [9; 20];
    assert_eq!(plan(&wrong_address).unwrap(), ordinary);
    let mut missing_account = context.clone();
    missing_account.rewards.accounts.clear();
    assert_eq!(plan(&missing_account).unwrap(), ordinary);
    let mut invalid_expected = context.clone();
    invalid_expected.invocations[0].raw_mutations[0].expected = ConcreteRead::Present(vec![1]);
    assert!(plan(&invalid_expected).is_err());
    let mut reward_write = context.clone();
    let mut write = reward_write.invocations[0].raw_mutations[0].clone();
    write.expected = ConcreteRead::Absent;
    reward_write.rewards.raw_mutations.push(write);
    assert_eq!(plan(&reward_write).unwrap(), ordinary);
    let mut present = std::collections::HashMap::new();
    present.insert(
        super::super::super::SLASHING_CONTRACT_ADDRESS,
        super::super::super::empty_account(),
    );
    assert!(
        super::super::super::plan_bound_cleanup(
            basis,
            &jailed,
            &blocks,
            None,
            &present,
            Some(&context)
        )
        .is_err()
    );
    let mut recreated = context.clone();
    recreated.rewards.accounts[0].1.exists = true;
    assert_eq!(
        super::super::super::plan_bound_cleanup(
            basis,
            &jailed,
            &blocks,
            None,
            &present,
            Some(&recreated)
        )
        .unwrap(),
        ordinary
    );
    assert_eq!(
        super::super::super::plan_bound_cleanup(
            basis,
            &jailed,
            &blocks,
            Some((&jailed, &blocks)),
            &Default::default(),
            Some(&context)
        )
        .unwrap(),
        ordinary
    );
    let mut not_due = basis;
    not_due.next_cleanup_block = 9;
    let mut no_reads = context.clone();
    no_reads.rewards.accounts.clear();
    no_reads.rewards.raw_reads.clear();
    let plan = super::super::super::plan_bound_cleanup(
        not_due,
        &jailed,
        &blocks,
        None,
        &Default::default(),
        Some(&no_reads),
    )
    .unwrap();
    assert!(!plan.ran);
    assert_eq!(plan.successor, not_due.successor(9));
}

#[test]
fn no_read_cleanup_requires_strictly_future_authenticated_timer() {
    for timer in [3, 4, 5] {
        let mut runtime = FinalChainRewardSchedulerRuntime::new(3.into());
        make_live(&mut runtime, 11);
        runtime.next_cleanup_block = timer;
        let basis = runtime.basis(11, 3.into(), 4.into(), [6; 32]).unwrap();
        assert_eq!(basis.skips_before_current(), timer == 5);
        let changed = BTreeMap::from([([7; 20], 252_004)]);
        let plan = basis.plan_cleanup(&[[7; 20]], &changed);
        assert_eq!(plan.ran, timer != 5);
        if timer == 5 {
            assert_eq!(plan.successor.next_cleanup_block, timer);
            assert_eq!(plan.retained_validators, vec![[7; 20]]);
        }
    }
}
