use super::*;

fn reset_cleanup_context() -> crate::native_projection_context::FinalChainNativeProjectionContext {
    use crate::native_projection_context::{
        FinalChainLifecycleEvent as E, FinalChainLifecycleReceipt,
        FinalChainNativeInvocationContext, FinalChainNativeProjectionContext,
        FinalChainNativeRawRead, FinalChainNativeRewardsContext,
    };
    use crate::native_session::{
        FinalChainNativeAccount, FinalChainNativeCallKind, FinalChainNativeInvocationId,
        FinalChainNativeRawMutation, FinalChainNativeRawOperation, FinalChainNativeRawValue,
        FinalChainNativeRequest, FinalChainNativeValue,
    };
    use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
    let address = super::super::SLASHING_CONTRACT_ADDRESS;
    let mut key = [0; 32];
    key[31] = 2;
    let key = ConcreteStorageKey(key);
    let events = vec![
        E::FrameOpened { parent: None },
        E::NativeStarted {
            transaction: 0,
            sequence: 0,
        },
        E::AccountCreated {
            address,
            frame: Some(0),
            saved_absent: true,
        },
        E::NativeObserved {
            transaction: 0,
            sequence: 0,
        },
        E::AccountReset {
            address,
            creation: 2,
            rollback_frame: 0,
        },
        E::TransactionEnd { observations: 1 },
    ];
    let receipt = FinalChainLifecycleReceipt {
        logical_state: None,
        transaction_position: 0,
        transaction_hash: [8; 32],
        token: 7,
        event_count: events.len(),
        events,
    };
    let read = FinalChainNativeRawRead {
        address,
        key,
        value: ConcreteRead::Absent,
    };
    FinalChainNativeProjectionContext {
        request_id: [1; 32],
        projection_hash: [2; 32],
        lifecycle: vec![receipt],
        invocations: vec![FinalChainNativeInvocationContext {
            request: FinalChainNativeRequest {
                id: FinalChainNativeInvocationId {
                    transaction: 0_u32.into(),
                    sequence: 0,
                },
                period: 5_u64.into(),
                depth: 1,
                kind: FinalChainNativeCallKind::Call,
                is_static: false,
                caller: [3; 20],
                contract: address,
                state_address: address,
                value: FinalChainNativeValue::new(0_u8.into()),
                input: Vec::new(),
                supplied_gas: 100_000_u64.into(),
            },
            accounts: Vec::new(),
            raw_reads: vec![read.clone()],
            ordinary_mutations: Vec::new(),
            raw_mutations: vec![FinalChainNativeRawMutation {
                address,
                key,
                expected: ConcreteRead::Absent,
                operation: FinalChainNativeRawOperation::Put(
                    FinalChainNativeRawValue::new(vec![9]).unwrap(),
                ),
            }],
        }],
        rewards: FinalChainNativeRewardsContext {
            accounts: vec![(
                address,
                FinalChainNativeAccount {
                    exists: false,
                    nonce: Default::default(),
                    balance: 0.into(),
                },
            )],
            raw_reads: vec![read],
            ..Default::default()
        },
    }
}

fn due_basis() -> FinalChainRewardSchedulerBasis {
    FinalChainRewardSchedulerBasis {
        source_instance_id: 1,
        state_api_epoch: 11,
        expected_runtime_generation: 2,
        expected_parent: 4.into(),
        period: 5.into(),
        request_id: [1; 32],
        next_cleanup_block: 3,
    }
}

fn binding(basis: FinalChainRewardSchedulerBasis) -> FinalChainRewardSchedulerPublicationBinding {
    FinalChainRewardSchedulerPublicationBinding {
        request_id: basis.request_id,
        expected_parent: basis.expected_parent,
        period: basis.period,
        state_api_epoch: basis.state_api_epoch,
        concrete_database_id: [3; 32],
        concrete_generation: 9,
        concrete_projection_hash: [4; 32],
        publication_plan_id: [5; 32],
    }
}

fn make_live(runtime: &mut FinalChainRewardSchedulerRuntime, epoch: u64) {
    runtime
        .authorize_joint_startup(epoch, runtime.published_head)
        .unwrap();
    runtime.complete_recovery(epoch).unwrap();
}

fn apply_verified_reopen(
    runtime: &mut FinalChainRewardSchedulerRuntime,
    old_epoch: u64,
    new_epoch: u64,
    head: FinalChainBlockNumber,
) -> anyhow::Result<()> {
    runtime.record_verified_discard(old_epoch, new_epoch, head)?;
    anyhow::ensure!(runtime.complete_verified_reopen(new_epoch, head)?);
    Ok(())
}

#[test]
fn instance_allocator_enters_permanent_zero_exhaustion_sentinel() {
    assert_eq!(scheduler_instance_successor(1), Some(2));
    assert_eq!(scheduler_instance_successor(u64::MAX), Some(0));
    assert_eq!(scheduler_instance_successor(0), None);
}

#[test]
fn joint_startup_is_consumed_once_per_runtime_instance() {
    let mut runtime = FinalChainRewardSchedulerRuntime::new(7.into());
    runtime.authorize_joint_startup(11, 7.into()).unwrap();
    runtime.complete_recovery(11).unwrap();
    assert!(runtime.authorize_joint_startup(11, 7.into()).is_err());
    assert!(runtime.authorize_joint_startup(12, 7.into()).is_err());
}

#[test]
fn unbound_runtime_rejects_ordinary_execution_recovery_and_discard() {
    let mut runtime = FinalChainRewardSchedulerRuntime::new(7.into());
    assert!(runtime.observe_live_epoch(11).is_err());
    assert!(runtime.validate_bound_recovery_epoch(11).is_err());
    assert!(apply_verified_reopen(&mut runtime, 11, 12, 7.into()).is_err());
}

#[test]
fn uncommitted_clear_requires_joint_startup_or_verified_epoch_replacement() {
    let mut runtime = FinalChainRewardSchedulerRuntime::new(7.into());
    runtime.authorize_joint_startup(11, 7.into()).unwrap();
    runtime.validate_uncommitted_clear(0, 11).unwrap();
    runtime.complete_recovery(11).unwrap();
    assert!(runtime.validate_uncommitted_clear(0, 11).is_err());
    apply_verified_reopen(&mut runtime, 11, 12, 7.into()).unwrap();
    runtime.validate_uncommitted_clear(0, 12).unwrap();
    runtime.complete_recovery(12).unwrap();
    assert!(runtime.validate_uncommitted_clear(0, 12).is_err());
}

#[test]
fn probe_basis_preserves_complete_runtime_on_success_and_failure() {
    let mut runtime = FinalChainRewardSchedulerRuntime::new(7.into());
    make_live(&mut runtime, 11);
    let before = runtime.clone();
    assert!(runtime.probe_basis(11, 7.into(), 8.into(), [1; 32]).is_ok());
    assert_eq!(runtime, before);
    assert!(
        runtime
            .probe_basis(12, 7.into(), 8.into(), [1; 32])
            .is_err()
    );
    assert!(
        runtime
            .probe_basis(11, 6.into(), 8.into(), [1; 32])
            .is_err()
    );
    assert!(
        runtime
            .probe_basis(11, 7.into(), 9.into(), [1; 32])
            .is_err()
    );
    assert_eq!(runtime, before);
    runtime.basis(11, 7.into(), 8.into(), [2; 32]).unwrap();
    let admitted = runtime.clone();
    assert!(
        runtime
            .probe_basis(11, 7.into(), 8.into(), [1; 32])
            .is_err()
    );
    assert_eq!(runtime, admitted);
}

#[test]
fn exact_successor_installs_once_after_arming() {
    let mut runtime = FinalChainRewardSchedulerRuntime::new(7.into());
    make_live(&mut runtime, 11);
    let basis = runtime.basis(11, 7.into(), 8.into(), [1; 32]).unwrap();
    let prepared = basis.successor(15);
    let binding = binding(basis);
    runtime.arm(prepared, binding).unwrap();
    runtime.arm(prepared, binding).unwrap();
    assert_eq!(
        runtime.install_applied(binding).unwrap(),
        FinalChainRewardSchedulerInstall::Installed
    );
    assert_eq!(runtime.published_head, FinalChainBlockNumber::new(8));
    assert_eq!(runtime.next_cleanup_block, 15);
    assert_eq!(
        runtime.install_applied(binding).unwrap(),
        FinalChainRewardSchedulerInstall::AlreadyInstalled
    );
}

#[test]
fn foreign_final_chain_instance_cannot_arm_coincident_generation() {
    let mut first = FinalChainRewardSchedulerRuntime::new(7.into());
    let mut second = FinalChainRewardSchedulerRuntime::new(7.into());
    make_live(&mut first, 11);
    make_live(&mut second, 11);
    let basis = first.basis(11, 7.into(), 8.into(), [1; 32]).unwrap();
    assert!(second.arm(basis.successor(15), binding(basis)).is_err());
}

#[test]
fn continuous_runtime_skips_until_cached_minimum_then_cleans() {
    let mut runtime = FinalChainRewardSchedulerRuntime::new(1.into());
    make_live(&mut runtime, 11);
    let jailed = [[7; 20]];
    let jail_blocks = BTreeMap::from([([7; 20], 5)]);

    for period in 2..=5 {
        let parent = FinalChainBlockNumber::new(period - 1);
        let basis = runtime
            .basis(11, parent, period.into(), [period as u8; 32])
            .unwrap();
        let plan = basis.plan_cleanup(&jailed, &jail_blocks);
        assert_eq!(plan.ran, period == 2 || period == 5);
        assert_eq!(plan.retained_validators.is_empty(), period == 5);
        let publication = binding(basis);
        runtime.arm(plan.successor, publication).unwrap();
        runtime.install_applied(publication).unwrap();
    }
    assert_eq!(runtime.published_head, FinalChainBlockNumber::new(5));
    assert_eq!(runtime.next_cleanup_block, 5);
}

mod cleanup;
mod reopen;
