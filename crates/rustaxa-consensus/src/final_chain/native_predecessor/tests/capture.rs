use super::*;

#[test]
fn native_predecessor_selects_current_delayed_and_period_rules() {
    for (pending, delay, boundary) in [(2, 0, 3), (3, 1, 3), (3, 99, 3), (u64::MAX, 1, u64::MAX)] {
        let mut fixture = Fixture::new(delay, false);
        fixture.owner = Some(
            fixture
                .owner
                .take()
                .unwrap()
                .with_correction_activation(Some(FinalChainBlockNumber::new(boundary))),
        );
        let seed = fixture.records(pending, 4, 5);
        install(fixture.storage(), &seed);
        let before = rows(fixture.storage());
        let value = ready(fixture.capture(pending, MAX_SOURCE));
        assert_seed(&value, &seed);
        assert!(std::ptr::eq(value.owner, fixture.owner()));
        assert_eq!(value.pending_period.as_u64(), pending);
        assert_eq!(
            value.correction_stage,
            if pending >= boundary {
                CorrectionStage::SlashingHardError
            } else {
                CorrectionStage::Historical
            }
        );
        assert_eq!(Arc::ptr_eq(&value.current, &value.delayed), delay == 0);
        assert_eq!(value.current.state_root, [5; 32]);
        assert_eq!(rows(fixture.storage()), before);
    }
    let fixture = Fixture::new(1, false);
    write(
        fixture.storage(),
        vec![(
            Column::FinalChainMeta,
            FinalChain::DB_META_LAST_NUMBER.to_le_bytes().to_vec(),
            Some(vec![1]),
        )],
    );
    assert_eq!(
        unavailable(fixture.capture(0, MAX_SOURCE)),
        NativePredecessorUnavailable::PendingGenesis
    );
}

#[test]
fn native_predecessor_snapshot_is_one_sequence() {
    let fixture = Fixture::new(1, false);
    let old = fixture.records(3, 7, 8);
    install(fixture.storage(), &old);
    let reader = NativeSourceReader::new(
        fixture.owner(),
        NativePredecessorLimits {
            max_retained_source_bytes: MAX_SOURCE,
        },
    );
    assert_eq!(
        reader
            .snapshot
            .get(
                Column::FinalChainMeta,
                &FinalChain::DB_META_LAST_NUMBER.to_le_bytes()
            )
            .unwrap(),
        Some(2_u64.to_le_bytes().to_vec())
    );
    let new = fixture.records(4, 9, 10);
    let storage = Arc::clone(fixture.storage.as_ref().unwrap());
    let writer_values = new.clone();
    std::thread::spawn(move || install(&storage, &writer_values))
        .join()
        .unwrap();
    let committed = rows(fixture.storage());
    let captured = ready(reader.capture(FinalChainBlockNumber::new(3)));
    assert_seed(&captured, &old);
    let fresh = ready(fixture.capture(4, MAX_SOURCE));
    assert_seed(&fresh, &new);
    assert_seed(&captured, &old);
    assert_eq!(rows(fixture.storage()), committed);
}

#[test]
fn native_predecessor_retained_source_limits_are_exact() {
    for delay in [0, 1] {
        let fixture = Fixture::new(delay, false);
        let seed = fixture.records(3, 1, 2);
        install(fixture.storage(), &seed);
        let before = rows(fixture.storage());
        let value = ready(fixture.capture(3, seed.bytes()));
        assert_seed(&value, &seed);
        assert_eq!(Arc::ptr_eq(&value.current, &value.delayed), delay == 0);
        drop(value);
        assert_eq!(
            unavailable(fixture.capture(3, seed.bytes() - 1)),
            NativePredecessorUnavailable::RetainedSourceLimit
        );
        assert_eq!(
            unavailable(fixture.capture(3, 0)),
            NativePredecessorUnavailable::RetainedSourceLimit
        );
        assert_eq!(rows(fixture.storage()), before);
    }
    let mut budget = RetainedSourceBudget {
        used: usize::MAX - 1,
        limit: usize::MAX,
    };
    assert!(!budget.add(2));
    assert_eq!(budget.used, usize::MAX - 1);
    assert!(budget.add(1));
    assert!(!budget.add(1));
    assert_eq!(budget.used, usize::MAX);
}

#[test]
fn native_predecessor_capture_preserves_complete_database_and_reopen() {
    let mut fixture = Fixture::new(1, false);
    let seed = fixture.records(3, 1, 2);
    install(fixture.storage(), &seed);
    write(
        fixture.storage(),
        vec![(
            Column::DefaultColumn,
            b"unrelated".to_vec(),
            Some(vec![9, 8, 7]),
        )],
    );
    let before = rows(fixture.storage());
    assert_eq!(before.len(), Column::all().len());
    assert!(before.iter().any(|(_, values)| values.is_empty()));
    let value = ready(fixture.capture(3, MAX_SOURCE));
    assert_seed(&value, &seed);
    assert_eq!(rows(fixture.storage()), before);
    drop(value);
    drop(fixture.owner.take());
    drop(fixture.storage.take());
    let mut config = fixture.config.clone();
    config.create_if_missing = false;
    config.create_missing_column_families = false;
    let reopened = Storage::new(config).unwrap();
    assert_eq!(rows(&reopened), before);
    assert_eq!(
        reopened
            .read_snapshot()
            .dpos_snapshot_raw(seed.parent)
            .unwrap(),
        Some(seed.current_native)
    );
    assert!(fixture.root.exists());
    drop(reopened);
}

#[test]
fn native_predecessor_cannot_use_cache_or_advance_rewards() {
    let fixture = Fixture::new(1, false);
    let seed = fixture.records(3, 1, 2);
    install(fixture.storage(), &seed);
    {
        let different = fixture.snapshot(99);
        let mut cache = fixture.owner().dpos_snapshots.lock().unwrap();
        cache.insert(2.into(), different);
        cache.remove(&FinalChainBlockNumber::new(1));
    }
    let cache = fixture.owner().dpos_snapshots.lock().unwrap().clone();
    let config = fixture
        .owner()
        .native_execution_configuration()
        .canonical_bytes()
        .to_vec();
    let before = rows(fixture.storage());
    let value = ready(fixture.capture(3, MAX_SOURCE));
    assert_seed(&value, &seed);
    assert_ne!(
        *value.current.checkpoint().unwrap(),
        cache[&FinalChainBlockNumber::new(2)]
    );
    assert_eq!(
        fixture.owner().dpos_snapshots.lock().unwrap().clone(),
        cache
    );
    assert_eq!(
        fixture
            .owner()
            .native_execution_configuration()
            .canonical_bytes(),
        config
    );
    assert_eq!(rows(fixture.storage()), before);
}

#[test]
fn imported_predecessor_authenticates_both_roots_using_retained_delay() -> Result<()> {
    use rustaxa_storage::ConcreteStateLifecycle;
    let mut fixture = Fixture::new(0, false);
    let path = fixture.root.join("state_db");
    let chain = [0x44; 32];
    use crate::final_chain::{DPOS_CONTRACT_ADDRESS, concrete_storage_key};
    use rustaxa_storage::{
        ConcreteAccountMutation, ConcreteStateMutationBatch, ConcreteStorageMutation,
    };
    use rustaxa_types::concrete_lifecycle::ConcreteStorageSlot;
    use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
    let key = |prefix| ConcreteStorageKey(concrete_storage_key(&[&[0, prefix], &VALIDATOR]));
    let validator_key = key(0);
    let before = vec![0xc6, 0xc4, 0x0a, 0x64, 0x80, 0x07, 0x03];
    let membership = ConcreteStorageKey(concrete_storage_key(&[&[0, 5, 2], &VALIDATOR]));
    let offender_key = ConcreteStorageKey(concrete_storage_key(&[
        &[0, 0],
        &imported_slashing::OFFENDER,
    ]));
    let storage = [
        (validator_key, before.clone()),
        (key(3), vec![9; 20]),
        (membership, 1_u32.to_le_bytes().to_vec()),
        (offender_key, before.clone()),
    ]
    .into_iter()
    .map(|(key, value)| ConcreteStorageMutation {
        address: DPOS_CONTRACT_ADDRESS,
        key,
        value: Some(value),
    })
    .collect::<Vec<_>>();
    let mut catalog = storage
        .iter()
        .map(|row| ConcreteStorageSlot {
            address: row.address,
            key: row.key.0,
        })
        .collect::<Vec<_>>();
    catalog.sort_unstable();
    let initial = ConcreteStateLifecycle::create_fresh_exclusive(
        &path,
        chain,
        ConcreteStateMutationBatch {
            accounts: vec![ConcreteAccountMutation::Upsert {
                address: DPOS_CONTRACT_ADDRESS,
                record: rustaxa_storage::decode_physical_account(&[
                    0xc5, 0x80, 1, 0x80, 0x80, 0x80,
                ])?,
            }],
            storage,
            code: Vec::new(),
        },
        catalog,
    )?;
    let mut committed = initial.observation()?.committed;
    drop(initial);
    committed.period = 9_u64.into();
    {
        let options = rocksdb::Options::default();
        let columns = rocksdb::DB::list_cf(&options, &path)?;
        let db = rocksdb::DB::open_cf(&options, &path, columns)?;
        let mut descriptor = RlpStream::new_list(2);
        descriptor
            .append(&9_u64)
            .append(&committed.state_root.as_slice());
        db.put(b"last_committed_descriptor", descriptor.out())?;
        db.delete(b"rustaxa_concrete_state_provenance_v1")?;
        db.delete(b"rustaxa_concrete_storage_catalog_v1")?;
        let mut config = RlpStream::new_list(13);
        for i in 0..12 {
            config.append(&(if i == 8 { 2_u64 } else { 1_u64 }));
        }
        config.begin_list(0);
        db.put_cf(&db.cf_handle("8").unwrap(), [], config.out())?;
    }
    let lifecycle = ConcreteStateLifecycle::adopt_taraxa(&path, chain, committed)?;
    let mut header = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&header(1)))?;
    header.state_root = H256(committed.state_root);
    let raw = StoredBlockHeaderRlpOwned::from(&header).into_vec();
    let mut pair = RlpStream::new_list(4);
    let identity = lifecycle.observation()?.identity;
    pair.append(&1_u64)
        .append(&[1_u8; 32].as_slice())
        .append(&identity.database_id.as_slice())
        .append(&chain.as_slice());
    write(
        fixture.storage(),
        vec![
            (
                Column::FinalChainMeta,
                FinalChain::DB_META_LAST_NUMBER.to_le_bytes().to_vec(),
                Some(9_u64.to_le_bytes().to_vec()),
            ),
            (
                Column::FinalChainMeta,
                b"rustaxa:concrete_state_pairing:v1".to_vec(),
                Some(pair.out().to_vec()),
            ),
            (
                Column::FinalChainBlkByNumber,
                9_u64.to_le_bytes().to_vec(),
                Some(raw.clone()),
            ),
            (
                Column::FinalChainBlkByNumber,
                7_u64.to_le_bytes().to_vec(),
                Some(raw),
            ),
        ],
    );
    fixture.owner = Some(
        fixture
            .owner
            .take()
            .unwrap()
            .with_imported_state(lifecycle.reader_source())?,
    );
    let owner = Arc::new(fixture.owner.take().unwrap());
    *owner.reward_scheduler_runtime.lock().unwrap() =
        crate::final_chain::FinalChainRewardSchedulerRuntime::new(committed.period);
    owner.authorize_reward_scheduler_joint_startup(1, committed.period)?;
    owner.complete_reward_scheduler_recovery(1)?;
    let value = ready(owner.capture_native_predecessor(
        10_u64.into(),
        NativePredecessorLimits {
            max_retained_source_bytes: MAX_SOURCE,
        },
    ));
    assert_eq!(value.committed_identity(), committed);
    assert_eq!(value.delayed_identity().period.as_u64(), 7);
    assert_eq!(
        owner.pending_delayed_identity(10_u64.into(), 9_u64.into())?,
        value.delayed_identity()
    );
    assert_eq!(value.delayed_identity().state_root, committed.state_root);
    assert!(matches!(value.current.native, NativePredecessorState::Trie));
    assert!(value.current.checkpoint().is_err());
    assert_eq!(value.pairing_identity(), identity);
    let checkpoints = Arc::new(lifecycle.open_retained_checkpoint(value.delayed_identity())?);
    let mut session =
        value.into_owned_transition(&owner, [0x37; 32], 1, 1, Arc::clone(&checkpoints))?;
    session.validate_context()?;
    use crate::native_session::{
        ConcreteCheckpointNativeStateRead, FinalChainNativeCallKind, FinalChainNativeInvocationId,
        FinalChainNativeInvocationResult, FinalChainNativeRequest, FinalChainNativeStatus,
    };
    let read = ConcreteCheckpointNativeStateRead::new(&checkpoints, committed)?;
    let mut request = FinalChainNativeRequest {
        id: FinalChainNativeInvocationId {
            transaction: 0_u32.into(),
            sequence: 0,
        },
        caller: [9; 20],
        period: 10_u64.into(),
        depth: 0,
        kind: FinalChainNativeCallKind::Call,
        is_static: false,
        contract: crate::final_chain::DPOS_CONTRACT_ADDRESS,
        state_address: crate::final_chain::DPOS_CONTRACT_ADDRESS,
        value: Default::default(),
        input: vec![],
        supplied_gas: 100_000.into(),
    };
    let quote = session.prepare(&request, &read)?;
    let FinalChainNativeInvocationResult::Completed(result) =
        session.invoke(&request, quote, &read)?
    else {
        panic!("Expected short-input failure")
    };
    assert_eq!(
        result.status,
        FinalChainNativeStatus::ContractFailure {
            error: "data too short ( 0ytes) for abi method lookup".into()
        }
    );
    assert!(result.raw_mutations.is_empty());
    request.id.sequence += 1;
    request.input = crate::final_chain::DPOS_GET_TOTAL_ELIGIBLE_VOTES_SELECTOR.to_vec();
    let quote = session.prepare(&request, &read)?;
    let FinalChainNativeInvocationResult::Completed(result) =
        session.invoke(&request, quote, &read)?
    else {
        panic!("Expected a successful vote query")
    };
    assert_eq!(result.status, FinalChainNativeStatus::Success);
    assert_eq!(result.output, vec![0; 32]);

    request.id.sequence += 1;
    request.input = crate::final_chain::DPOS_SET_COMMISSION_SELECTOR.to_vec();
    request.input.extend_from_slice(&[0; 12]);
    request.input.extend_from_slice(&VALIDATOR);
    request.input.extend_from_slice(&[0; 31]);
    request.input.push(101);
    let quote = session.prepare(&request, &read)?;
    let FinalChainNativeInvocationResult::Completed(result) =
        session.invoke(&request, quote, &read)?
    else {
        panic!("Expected a commission update");
    };
    assert_eq!(result.status, FinalChainNativeStatus::Success);
    assert_eq!(result.raw_mutations.len(), 1);
    let mutation = &result.raw_mutations[0];
    assert_eq!(mutation.address, DPOS_CONTRACT_ADDRESS);
    assert_eq!(mutation.key, validator_key);
    assert_eq!(mutation.expected, ConcreteRead::Present(before));
    let crate::native_session::FinalChainNativeRawOperation::Put(value) = &mutation.operation
    else {
        panic!("Expected an updated validator row");
    };
    assert_eq!(value.as_bytes(), [0xc6, 0xc4, 0x0a, 0x65, 0x0a, 0x07, 0x03]);

    let updated = value.as_bytes().to_vec();
    use crate::native_projection_context::FinalChainNativeRawRead;
    use crate::native_session::context_replay::ContextRead;
    let rows = [
        FinalChainNativeRawRead {
            address: DPOS_CONTRACT_ADDRESS,
            key: key(3),
            value: ConcreteRead::Present(request.caller.to_vec()),
        },
        FinalChainNativeRawRead {
            address: DPOS_CONTRACT_ADDRESS,
            key: validator_key,
            value: ConcreteRead::Present(updated),
        },
    ];
    let staged = ContextRead::new(&[], &rows)?;
    request.id.sequence += 1;
    let quote = session.prepare(&request, &staged)?;
    let FinalChainNativeInvocationResult::Completed(result) =
        session.invoke(&request, quote, &staged)?
    else {
        panic!("Expected a commission frequency failure");
    };
    staged.validate_consumed()?;
    assert!(matches!(
        result.status,
        FinalChainNativeStatus::ContractFailure { .. }
    ));
    assert!(result.raw_mutations.is_empty());
    request.id.sequence += 1;
    request.caller = [0x13; 20];
    let owner_only = ContextRead::new(&[], &rows[..1])?;
    let quote = session.prepare(&request, &owner_only)?;
    let FinalChainNativeInvocationResult::Completed(result) =
        session.invoke(&request, quote, &owner_only)?
    else {
        panic!("Expected an ownership failure");
    };
    owner_only.validate_consumed()?;
    assert_eq!(
        result.status,
        FinalChainNativeStatus::ContractFailure {
            error: "This account is not owner of specified validator".into()
        }
    );
    assert!(result.raw_mutations.is_empty());

    imported_slashing::check(&owner, &mut session, &mut request, &checkpoints)?;

    header.state_root = H256::repeat_byte(0xf3);
    write(
        fixture.storage(),
        vec![(
            Column::FinalChainBlkByNumber,
            7_u64.to_le_bytes().to_vec(),
            Some(StoredBlockHeaderRlpOwned::from(&header).into_vec()),
        )],
    );
    assert!(session.validate_context().is_err());
    Ok(())
}

mod imported_slashing;
