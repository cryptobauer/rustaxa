use super::*;

#[test]
fn captured_probe_rejects_checkpoint_mismatch() {
    with_fixture(2, 2, None, |fixture| {
        let current = fixture.reader().committed_identity();
        assert!(
            ConcreteCheckpointReaders::open_read_only(&fixture.concrete_path, current, []).is_err()
        );
        let no_delayed = Arc::new(
            ConcreteCheckpointReaders::open_read_only(&fixture.concrete_path, current, [current])
                .unwrap(),
        );
        assert!(
            matches!(fixture.capture().into_execution_probe(REQUEST, EPOCH, 1, no_delayed), Err(FinalChainNativeSessionError::Domain(message)) if message.contains("FINAL_CHAIN_DELAYED_IDENTITY_MISSING"))
        );
        for identity in [
            ConcreteStateIdentity {
                period: 1.into(),
                ..current
            },
            ConcreteStateIdentity {
                state_root: [0xee; 32],
                ..current
            },
        ] {
            assert!(
                ConcreteCheckpointReaders::open_read_only(
                    &fixture.concrete_path,
                    identity,
                    [identity]
                )
                .is_err()
            );
        }
        let chain = fixture.chain();
        let scheduler = chain.reward_scheduler_runtime.lock().unwrap().clone();
        put(
            fixture.app.as_ref().unwrap(),
            Column::FinalChainMeta,
            FinalChain::DB_META_LAST_NUMBER.to_le_bytes().to_vec(),
            1_u64.to_le_bytes().to_vec(),
        );
        *chain.reward_scheduler_runtime.lock().unwrap() =
            reward_scheduler::FinalChainRewardSchedulerRuntime::new(1.into());
        chain
            .authorize_reward_scheduler_joint_startup(EPOCH, 1.into())
            .unwrap();
        chain.complete_reward_scheduler_recovery(EPOCH).unwrap();
        assert!(
            matches!(fixture.capture().into_execution_probe(REQUEST, EPOCH, 1, fixture.reader()), Err(FinalChainNativeSessionError::Domain(message)) if message.contains("committed checkpoint mismatch"))
        );
        put(
            fixture.app.as_ref().unwrap(),
            Column::FinalChainMeta,
            FinalChain::DB_META_LAST_NUMBER.to_le_bytes().to_vec(),
            2_u64.to_le_bytes().to_vec(),
        );
        *chain.reward_scheduler_runtime.lock().unwrap() = scheduler;
        let mut header = stored_header(fixture.chain(), 2);
        header.state_root = H256::repeat_byte(0xef);
        put(
            fixture.app.as_ref().unwrap(),
            Column::FinalChainBlkByNumber,
            2_u64.to_le_bytes().to_vec(),
            StoredBlockHeaderRlpOwned::from(&header).into_vec(),
        );
        assert!(
            matches!(fixture.capture().into_execution_probe(REQUEST, EPOCH, 1, fixture.reader()), Err(FinalChainNativeSessionError::Domain(message)) if message.contains("committed checkpoint mismatch"))
        );
    });
}

#[test]
fn captured_probe_preserves_scheduler_refusals() {
    for mode in 0..8 {
        with_fixture(0, 1, None, |fixture| {
            let chain = fixture.chain();
            if mode < 3 {
                let parent = if mode == 2 { 2.into() } else { 1.into() };
                *chain.reward_scheduler_runtime.lock().unwrap() =
                    reward_scheduler::FinalChainRewardSchedulerRuntime::new(parent);
                if mode != 0 {
                    chain
                        .authorize_reward_scheduler_joint_startup(EPOCH, parent)
                        .unwrap();
                }
                if mode == 2 {
                    chain.complete_reward_scheduler_recovery(EPOCH).unwrap();
                }
            }
            if mode == 5 {
                let _session = chain
                    .begin_native_session_bound_at_state_api_epoch(
                        [0x77; 32],
                        EPOCH,
                        2.into(),
                        1.into(),
                    )
                    .unwrap();
            }
            if mode == 6 {
                let mut runtime = chain.reward_scheduler_runtime.lock().unwrap();
                let basis = runtime.basis(EPOCH, 1.into(), 2.into(), REQUEST).unwrap();
                runtime
                    .arm(
                        basis.successor(3),
                        reward_scheduler::FinalChainRewardSchedulerPublicationBinding {
                            request_id: REQUEST,
                            expected_parent: 1.into(),
                            period: 2.into(),
                            state_api_epoch: EPOCH,
                            concrete_database_id: fixture
                                .concrete
                                .as_ref()
                                .unwrap()
                                .observation()
                                .unwrap()
                                .identity
                                .database_id,
                            concrete_generation: 2,
                            concrete_projection_hash: [0x78; 32],
                            publication_plan_id: [0x79; 32],
                        },
                    )
                    .unwrap();
            }
            if mode == 7 {
                chain
                    .reward_scheduler_runtime
                    .lock()
                    .unwrap()
                    .record_verified_discard(EPOCH, EPOCH + 1, 1.into())
                    .unwrap();
            }
            let before = chain.reward_scheduler_runtime.lock().unwrap().clone();
            let epoch = if mode == 3 {
                0
            } else if mode == 4 {
                EPOCH + 1
            } else {
                EPOCH
            };
            assert!(
                fixture
                    .capture()
                    .into_execution_probe(REQUEST, epoch, 1, fixture.reader())
                    .is_err()
            );
            assert_eq!(*chain.reward_scheduler_runtime.lock().unwrap(), before);
        });
    }
}

#[test]
fn captured_probe_rejects_context_changes() {
    for scheduler in [false, true] {
        with_fixture(0, 1, None, |fixture| {
            let mut probe = fixture.probe();
            let mut before_invocation = fixture.probe();
            if scheduler {
                *fixture.chain().reward_scheduler_runtime.lock().unwrap() =
                    reward_scheduler::FinalChainRewardSchedulerRuntime::new(1.into());
            } else {
                let mut header = stored_header(fixture.chain(), 1);
                header.state_root = H256::repeat_byte(0xec);
                put(
                    fixture.app.as_ref().unwrap(),
                    Column::FinalChainBlkByNumber,
                    1_u64.to_le_bytes().to_vec(),
                    StoredBlockHeaderRlpOwned::from(&header).into_vec(),
                );
            }
            assert!(
                matches!(probe.validate_context(), Err(FinalChainNativeSessionError::Domain(message)) if message.contains("context changed"))
            );
            let raw = RawState::erroring();
            assert!(
                matches!(before_invocation.prepare(&fixture.request(0), &raw), Err(FinalChainNativeSessionError::Domain(message)) if message.contains("context changed"))
            );
            assert_eq!(raw.reads.get(), 0);
            assert_eq!(raw.account_reads.get(), 0);
            assert!(matches!(
                probe.prepare(&fixture.request(0), &fixture.raw()),
                Err(FinalChainNativeSessionError::Aborted)
            ));
        });
    }
    for fail in [false, true] {
        with_fixture(0, 1, None, |fixture| {
            let mut probe = fixture.probe();
            let raw = ChangedRead {
                owner: fixture.chain(),
                raw: fixture.raw(),
                armed: Cell::new(false),
                fail,
            };
            let mut request = request(0, OWNER, 200, 100_000);
            request.period = 2.into();
            let quote = probe.prepare(&request, &raw).unwrap();
            raw.armed.set(true);
            assert!(
                matches!(probe.invoke(&request, quote, &raw), Err(FinalChainNativeSessionError::Domain(message)) if message == "native probe committed context changed")
            );
            assert!(!raw.armed.get());
        });
    }
}
