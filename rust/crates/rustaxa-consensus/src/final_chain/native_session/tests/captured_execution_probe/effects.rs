use super::*;

#[test]
fn captured_probe_preserves_ordered_native_effects() {
    with_fixture(0, 1, None, |fixture| {
        let app_before = contents(&fixture.config.db_path);
        let cache_before = fixture.chain().dpos_snapshots.lock().unwrap().clone();
        let mut probe = fixture.probe();
        let raw = fixture.raw();
        let initial_row = vec![0xc8, 0xc6, 0x82, 0x27, 0x10, 0x64, 0x80, 0x80, 0x80];
        assert_eq!(
            raw.raw_storage(DPOS_CONTRACT_ADDRESS, &ConcreteStorageKey(VALIDATOR_KEY))
                .unwrap(),
            ConcreteRead::Present(initial_row.clone()),
        );
        let mut expected_row = EXTENDED_VALIDATOR_200.to_vec();
        expected_row[7] = 2;
        for sequence in 0..2 {
            let mut request = request(sequence, OWNER, 200, 100_000);
            request.period = 2.into();
            let outcome = completed(run(&mut probe, &request, &raw));
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            assert_eq!(outcome.gas_used.as_u64(), 20_000);
            assert!(outcome.output.is_empty());
            assert!(outcome.account_mutations.is_empty());
            assert_eq!(
                outcome.raw_mutations,
                vec![FinalChainNativeRawMutation {
                    address: DPOS_CONTRACT_ADDRESS,
                    key: ConcreteStorageKey(VALIDATOR_KEY),
                    expected: ConcreteRead::Present(if sequence == 0 {
                        initial_row.clone()
                    } else {
                        expected_row.clone()
                    }),
                    operation: FinalChainNativeRawOperation::Put(
                        FinalChainNativeRawValue::new(expected_row.clone()).unwrap()
                    ),
                }]
            );
            assert_eq!(
                outcome.logs,
                vec![FinalChainCallLog {
                    address: DPOS_CONTRACT_ADDRESS,
                    topics: vec![DPOS_COMMISSION_SET_TOPIC, address_topic(VALIDATOR)],
                    data: abi_word_from_u64(200).to_vec(),
                }]
            );
            assert!(probe.input_aliases(request.id).unwrap().is_empty());
            assert!(probe.input_mutations(request.id).unwrap().is_empty());
            apply_raw_mutations(&raw, &outcome);
        }
        let completed_id = FinalChainNativeInvocationId {
            transaction: FinalChainTransactionPosition::new(0),
            sequence: 1,
        };
        assert!(probe.input_mutations(completed_id).is_err());
        assert!(matches!(
            probe.validate_context(),
            Err(FinalChainNativeSessionError::Aborted)
        ));
        assert_eq!(
            *fixture.chain().dpos_snapshots.lock().unwrap(),
            cache_before
        );
        assert_eq!(contents(&fixture.config.db_path), app_before);
    });
}

#[test]
fn captured_probe_leaves_stores_unchanged() {
    for mode in 0..4 {
        with_fixture(0, 1, Some(2), |fixture| {
            let app_sst = sst_files(&fixture.config.db_path);
            let concrete_sst = sst_files(&fixture.concrete_path);
            let before_sentinel = contents(&fixture.config.db_path);
            assert!(
                !before_sentinel
                    .iter()
                    .flat_map(|(_, rows)| rows)
                    .any(|(key, _)| key == b"captured_probe_wal_sentinel")
            );
            put(
                fixture.app.as_ref().unwrap(),
                Column::FinalChainMeta,
                b"captured_probe_wal_sentinel".to_vec(),
                vec![0xa1],
            );
            let marker =
                encode_concrete_execution_marker(&marker(fixture.concrete.as_ref().unwrap()));
            fixture
                .concrete
                .as_mut()
                .unwrap()
                .stage_execution(&marker)
                .unwrap();
            assert_eq!(sst_files(&fixture.config.db_path), app_sst);
            assert_eq!(sst_files(&fixture.concrete_path), concrete_sst);
            let before_app = contents(&fixture.config.db_path);
            let before_concrete = contents(&fixture.concrete_path);
            assert!(
                before_app
                    .iter()
                    .flat_map(|(_, rows)| rows)
                    .any(|(key, value)| key == b"captured_probe_wal_sentinel" && value == &[0xa1])
            );
            assert!(
                before_concrete
                    .iter()
                    .flat_map(|(_, rows)| rows)
                    .any(
                        |(key, value)| key == b"rustaxa_concrete_execution_pending_v1"
                            && value == &marker
                    )
            );
            assert!(before_app.iter().any(|(_, rows)| rows.is_empty()));
            assert!(before_concrete.iter().any(|(_, rows)| rows.is_empty()));
            {
                let mut probe = fixture.probe();
                match mode {
                    0 => assert_eq!(
                        completed(run(&mut probe, &fixture.request(0), &fixture.raw())).status,
                        FinalChainNativeStatus::Success
                    ),
                    1 => {
                        let request = fixture.malformed(20_000);
                        let raw = RawState::erroring();
                        let quote = probe.prepare(&request, &raw).unwrap();
                        assert!(matches!(
                            probe.invoke(&request, quote, &raw),
                            Err(FinalChainNativeSessionError::MalformedNestedSlashingProof(
                                _
                            ))
                        ));
                    }
                    2 => {
                        let mut request = fixture.request(0);
                        request.period = 3.into();
                        assert!(matches!(
                            probe.prepare(&request, &fixture.raw()),
                            Err(FinalChainNativeSessionError::PeriodMismatch)
                        ));
                    }
                    _ => assert!(matches!(
                        run(&mut probe, &fixture.malformed(0), &RawState::erroring()),
                        FinalChainNativeInvocationResult::InsufficientGas { .. }
                    )),
                }
            }
            assert_eq!(contents(&fixture.config.db_path), before_app);
            assert_eq!(contents(&fixture.concrete_path), before_concrete);
            let committed = fixture.reader().committed_identity();
            fixture.reader.take();
            fixture.chain.take();
            fixture.concrete.take();
            fixture.app.take();
            let mut config = fixture.config.clone();
            config.create_if_missing = false;
            config.create_missing_column_families = false;
            let app = Storage::new(config).unwrap();
            let concrete =
                ConcreteStateLifecycle::open(&fixture.concrete_path, fixture.chain_id, committed)
                    .unwrap();
            assert_eq!(contents(&fixture.config.db_path), before_app);
            assert_eq!(contents(&fixture.concrete_path), before_concrete);
            drop(concrete);
            drop(app);
            assert_eq!(contents(&fixture.config.db_path), before_app);
            assert_eq!(contents(&fixture.concrete_path), before_concrete);
        });
    }
}

#[test]
fn captured_probe_preserves_registration_alias_order() {
    let input = "d6fdc12700000000000000000000000058da990a8f4a3a6ca7cb6315d68a14010591735200000000000000000000000000000000000000000000000000000000000000c000000000000000000000000000000000000000000000000000000000000001400000000000000000000000000000000000000000000000000000000000000064000000000000000000000000000000000000000000000000000000000000018000000000000000000000000000000000000000000000000000000000000001c00000000000000000000000000000000000000000000000000000000000000041453b4f2f4620000c250e185c6e035f9326c4eeba287dfa7ac87cddef4ac7486677ee4603f5b09aac162103465e46ff0a980a6149db1782c9577f61cc92711e3d1b0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000204444444444444444444444444444444444444444444444444444444444444444000000000000000000000000000000000000000000000000000000000000000976616c696461746f7200000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000008656e64706f696e74000000000000000000000000000000000000000000000000";
    let input = input
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(input.len(), 516);
    assert_eq!(input[292], 27);
    assert_eq!(&input[356..388], &[0x44; 32]);
    let validator = [
        0x58, 0xda, 0x99, 0x0a, 0x8f, 0x4a, 0x3a, 0x6c, 0xa7, 0xcb, 0x63, 0x15, 0xd6, 0x8a, 0x14,
        0x01, 0x05, 0x91, 0x73, 0x52,
    ];
    let expected_alias = FinalChainNativeInputAlias {
        scope: FinalChainNativeInputAliasScope::OwnedInputOnly,
        address: DPOS_CONTRACT_ADDRESS,
        key: ConcreteStorageKey(concrete_storage_key(&[&[0, 4], &validator])),
        offset: 356,
        length: 32,
    };
    let expected_mutation = FinalChainNativeInputMutation {
        offset: 292,
        expected: 27,
        replacement: 0,
    };
    with_fixture(0, 1, Some(2), |fixture| {
        let initial = fixture
            .chain()
            .dpos_snapshot_at_finalized_block(1.into())
            .unwrap();
        let raw = RawState::from_snapshot(&initial, BTreeMap::new());
        let cache_before = fixture.chain().dpos_snapshots.lock().unwrap().clone();
        let app_before = contents(&fixture.config.db_path);
        let concrete_before = contents(&fixture.concrete_path);
        let mut probe = fixture.probe();
        let mut request = fixture.request(0);
        request.caller = OWNER;
        request.value = FinalChainNativeValue::new(BigUint::from(1000_u64));
        request.input = input.clone();
        request.supplied_gas = 1_000_000.into();
        let quote = probe.prepare(&request, &raw).unwrap();
        assert!(quote.required_gas.as_u64() > 0);
        assert!(quote.required_gas <= request.supplied_gas);
        let result = completed(probe.invoke(&request, quote, &raw).unwrap());
        assert_eq!(result.status, FinalChainNativeStatus::Success);
        assert_eq!(result.gas_used, quote.required_gas);
        assert!(result.account_mutations.is_empty());
        assert_eq!(
            probe.input_aliases(request.id).unwrap(),
            vec![expected_alias.clone()]
        );
        assert_eq!(
            probe.input_mutations(request.id).unwrap(),
            vec![expected_mutation]
        );
        assert_eq!(request.input, input);
        apply_raw_mutations(&raw, &result);
        let vrf = raw
            .raw_storage(DPOS_CONTRACT_ADDRESS, &expected_alias.key)
            .unwrap();
        assert_eq!(vrf, ConcreteRead::Present(vec![0x44; 32]));
        request.id.sequence = 1;
        let quote = probe.prepare(&request, &raw).unwrap();
        let duplicate = completed(probe.invoke(&request, quote, &raw).unwrap());
        assert!(matches!(
            duplicate.status,
            FinalChainNativeStatus::ContractFailure { .. }
        ));
        assert!(duplicate.account_mutations.is_empty());
        assert!(duplicate.raw_mutations.is_empty());
        assert!(duplicate.logs.is_empty());
        assert!(probe.input_aliases(request.id).unwrap().is_empty());
        assert_eq!(
            probe.input_mutations(request.id).unwrap(),
            vec![expected_mutation]
        );
        assert!(probe.input_mutations(request.id).is_err());
        drop(probe);
        request.id.sequence = 0;
        let mut fresh = fixture.probe();
        let fresh_raw = RawState::from_snapshot(&initial, BTreeMap::new());
        assert_eq!(completed(run(&mut fresh, &request, &fresh_raw)), result);
        assert_eq!(
            fresh.input_aliases(request.id).unwrap(),
            vec![expected_alias.clone()]
        );
        assert_eq!(
            fresh.input_mutations(request.id).unwrap(),
            vec![expected_mutation]
        );
        assert_eq!(
            *fixture.chain().dpos_snapshots.lock().unwrap(),
            cache_before
        );
        assert_eq!(contents(&fixture.config.db_path), app_before);
        assert_eq!(contents(&fixture.concrete_path), concrete_before);
    });
}
