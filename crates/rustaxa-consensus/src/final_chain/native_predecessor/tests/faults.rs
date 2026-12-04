use super::*;

#[test]
fn native_predecessor_missing_and_pending_are_unavailable() {
    for case in 0..9 {
        let fixture = Fixture::new(1, false);
        let seed = fixture.records(3, 1, 2);
        install(fixture.storage(), &seed);
        let (column, key, value, expected) = match case {
            0 => (
                Column::FinalChainMeta,
                FinalChain::DB_META_LAST_NUMBER.to_le_bytes().to_vec(),
                None,
                NativePredecessorUnavailable::MissingHead,
            ),
            1 => (
                Column::FinalChainMeta,
                FinalChain::DB_META_LAST_NUMBER.to_le_bytes().to_vec(),
                Some(9_u64.to_le_bytes().to_vec()),
                NativePredecessorUnavailable::HeadMismatch {
                    expected: 2.into(),
                    actual: 9.into(),
                },
            ),
            2 => (
                Column::FinalChainMeta,
                b"rustaxa:concrete_state_pairing:v1".to_vec(),
                None,
                NativePredecessorUnavailable::MissingPairing,
            ),
            3 => (
                Column::FinalChainBlkByNumber,
                2_u64.to_le_bytes().to_vec(),
                None,
                NativePredecessorUnavailable::MissingHeader(2.into()),
            ),
            4 => (
                Column::FinalChainMeta,
                dpos_key(2),
                None,
                NativePredecessorUnavailable::MissingNativeSnapshot(2.into()),
            ),
            5 => (
                Column::FinalChainBlkByNumber,
                1_u64.to_le_bytes().to_vec(),
                None,
                NativePredecessorUnavailable::MissingHeader(1.into()),
            ),
            6 => (
                Column::FinalChainMeta,
                dpos_key(1),
                None,
                NativePredecessorUnavailable::MissingNativeSnapshot(1.into()),
            ),
            7 => (
                Column::FinalChainMeta,
                b"rustaxa:external_evm_pending_publication".to_vec(),
                Some(vec![]),
                NativePredecessorUnavailable::PublicationPending,
            ),
            _ => (
                Column::FinalChainMeta,
                b"rustaxa:external_evm_pending_publication".to_vec(),
                Some(vec![1]),
                NativePredecessorUnavailable::PublicationPending,
            ),
        };
        write(fixture.storage(), vec![(column, key, value)]);
        let before = rows(fixture.storage());
        assert_eq!(unavailable(fixture.capture(3, MAX_SOURCE)), expected);
        assert_eq!(rows(fixture.storage()), before);
    }
    let fixture = Fixture::new(99, false);
    let seed = fixture.records(3, 1, 2);
    install(fixture.storage(), &seed);
    write(
        fixture.storage(),
        vec![(Column::FinalChainMeta, dpos_key(0), None)],
    );
    assert_eq!(
        unavailable(fixture.capture(3, MAX_SOURCE)),
        NativePredecessorUnavailable::MissingNativeSnapshot(FinalChainBlockNumber::GENESIS)
    );
}

#[test]
fn native_predecessor_malformed_sources_are_local_errors() {
    for case in 0..12 {
        let fixture = Fixture::new(1, false);
        let seed = fixture.records(3, 1, 2);
        install(fixture.storage(), &seed);
        let (column, key, bytes) = match case {
            0 => (
                Column::FinalChainMeta,
                FinalChain::DB_META_LAST_NUMBER.to_le_bytes().to_vec(),
                vec![],
            ),
            1 => (
                Column::FinalChainMeta,
                FinalChain::DB_META_LAST_NUMBER.to_le_bytes().to_vec(),
                vec![0; 7],
            ),
            2 => (
                Column::FinalChainMeta,
                FinalChain::DB_META_LAST_NUMBER.to_le_bytes().to_vec(),
                vec![0; 9],
            ),
            3 => (
                Column::FinalChainBlkByNumber,
                2_u64.to_le_bytes().to_vec(),
                vec![],
            ),
            4 => (
                Column::FinalChainBlkByNumber,
                1_u64.to_le_bytes().to_vec(),
                vec![0xc0],
            ),
            5 => (
                Column::FinalChainBlkByNumber,
                2_u64.to_le_bytes().to_vec(),
                [seed.current_header.as_slice(), &[0x80]].concat(),
            ),
            6 => {
                let list = Rlp::new(&seed.current_header);
                let mut out = RlpStream::new_list(8);
                for child in list.iter() {
                    out.append_raw(child.as_raw(), 1);
                }
                out.append(&0_u8);
                (
                    Column::FinalChainBlkByNumber,
                    2_u64.to_le_bytes().to_vec(),
                    out.out().to_vec(),
                )
            }
            7 => (Column::FinalChainMeta, dpos_key(2), vec![]),
            8 => (Column::FinalChainMeta, dpos_key(1), vec![0xc0]),
            9 => (
                Column::FinalChainMeta,
                dpos_key(2),
                [seed.current_native.as_slice(), &[0x80]].concat(),
            ),
            10 => (Column::FinalChainMeta, dpos_key(2), vec![0xc1, 0xb8]),
            _ => (
                Column::FinalChainMeta,
                b"rustaxa:concrete_state_pairing:v1".to_vec(),
                vec![],
            ),
        };
        write(fixture.storage(), vec![(column, key, Some(bytes))]);
        let before = rows(fixture.storage());
        assert!(
            fixture.capture(3, MAX_SOURCE).is_err(),
            "malformed source case {case}"
        );
        assert_eq!(rows(fixture.storage()), before);
    }
}

#[test]
fn native_predecessor_legacy_and_complete_layout() {
    for schema in [5, 6, 7, 9, 11, 14, 15, 17, 20, 21, 22, 23, 24, 25, 26] {
        let fixture = Fixture::new(0, false);
        let mut seed = fixture.records(3, 1, 1);
        let raw = if schema == 5 {
            legacy_five(&seed.current_native)
        } else if schema == 25 {
            let mut native = fixture.snapshot(1);
            native.validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
            native
                .retained_undelegation_counts
                .insert(VALIDATOR, StoredUndelegationCounter(1));
            encode_dpos_snapshot_rlp(&native).unwrap()
        } else {
            replace_fields(&seed.current_native, schema, &[])
        };
        seed.current_native = raw.clone();
        seed.delayed_native = raw.clone();
        install(fixture.storage(), &seed);
        let value = ready(fixture.capture(3, MAX_SOURCE));
        assert_eq!(value.current.native_raw, raw);
        assert_eq!(
            matches!(
                value.current.checkpoint().unwrap().validator_row_authority,
                ValidatorRowAuthority::Complete(_)
            ),
            schema == 26
        );
        if schema <= 6 {
            assert!(
                !value
                    .current
                    .checkpoint()
                    .unwrap()
                    .delegation_ledger_history_complete
            );
        }
        if schema < 22 {
            assert!(
                !value
                    .current
                    .checkpoint()
                    .unwrap()
                    .redelegate_same_validator_history_complete
            );
        }
        if schema < 24 {
            assert_ne!(
                encode_dpos_snapshot_rlp(value.current.checkpoint().unwrap()).unwrap(),
                raw
            );
        }
    }
    let fixture = Fixture::new(0, true);
    let mut seed = fixture.records(3, 1, 1);
    seed.current_native = legacy_five(&seed.current_native);
    seed.delayed_native = seed.current_native.clone();
    install(fixture.storage(), &seed);
    assert_eq!(
        unavailable(fixture.capture(3, MAX_SOURCE)),
        NativePredecessorUnavailable::UnsupportedNativeLayout(2.into())
    );

    for scalar in [vec![], vec![0; 32]] {
        let fixture = Fixture::new(0, false);
        let mut seed = fixture.records(3, 1, 1);
        let mut rewards = RlpStream::new_list(1);
        rewards
            .begin_list(2)
            .append(&VALIDATOR.as_slice())
            .append(&scalar);
        let raw = legacy_five(&replace_fields(
            &seed.current_native,
            26,
            &[(1, rewards.out().to_vec())],
        ));
        seed.current_native = raw.clone();
        seed.delayed_native = raw.clone();
        install(fixture.storage(), &seed);
        let value = ready(fixture.capture(3, MAX_SOURCE));
        assert_eq!(value.current.native_raw, raw);
        assert_eq!(
            value.current.checkpoint().unwrap().commission_rewards[&VALIDATOR].to_snapshot_bytes(),
            scalar
        );
    }
}

#[test]
fn native_predecessor_validation_errors_precede_layout_refusal() {
    for case in 0..5 {
        let fixture = Fixture::new(1, true);
        let mut seed = fixture.records(3, 1, 2);
        let mut authority = RlpStream::new_list(3);
        authority.append(&1_u8).append(&true);
        authority.begin_list(if case == 0 || case == 4 { 0 } else { 1 });
        if case != 0 && case != 4 {
            authority
                .begin_list(2)
                .append(&VALIDATOR.as_slice())
                .append(&0_u8);
        }
        let mut counts = RlpStream::new_list(1);
        counts
            .begin_list(2)
            .append(&(if case == 2 { [0x99; 20] } else { VALIDATOR }).as_slice())
            .append(&(if case == 1 { 0_u16 } else { 1_u16 }));
        let replacements = if case == 0 || case == 4 {
            vec![(25, authority.out().to_vec())]
        } else if case == 3 {
            vec![(24, counts.out().to_vec()), (25, authority.out().to_vec())]
        } else {
            vec![(24, counts.out().to_vec())]
        };
        if case == 4 {
            seed.current_native = legacy_five(&seed.current_native);
            seed.delayed_native = replace_fields(&seed.delayed_native, 26, &replacements);
        } else {
            seed.current_native = replace_fields(&seed.current_native, 26, &replacements);
        }
        install(fixture.storage(), &seed);
        let before = rows(fixture.storage());
        assert!(
            fixture.capture(3, MAX_SOURCE).is_err(),
            "invalid authority case {case}"
        );
        assert_eq!(rows(fixture.storage()), before);
    }

    let fixture = Fixture::new(0, false);
    let mut seed = fixture.records(3, 1, 1);
    let marker = rlp::encode(&vec![0_u8; 32]).to_vec();
    seed.current_native = replace_fields(
        &seed.current_native,
        26,
        &[
            (8, rlp::encode(&Vec::<u8>::new()).to_vec()),
            (9, marker),
            (10, rlp::encode(&0_u64).to_vec()),
        ],
    );
    seed.delayed_native = seed.current_native.clone();
    install(fixture.storage(), &seed);
    let value = ready(fixture.capture(3, MAX_SOURCE));
    assert_seed(&value, &seed);
    match &value.current.checkpoint().unwrap().aspen_supply_state {
        super::super::super::AspenSupplyState::Migrated {
            total_supply,
            current_yield,
        } => {
            assert!(total_supply.to_snapshot_bytes().is_empty());
            assert_eq!(current_yield.as_u64(), 0);
        }
        _ => panic!("explicit schema26 zero migration was lost"),
    }
    drop(value);
    seed.current_native = replace_fields(
        &seed.current_native,
        26,
        &[(8, rlp::encode(&vec![1_u8]).to_vec())],
    );
    install(fixture.storage(), &seed);
    assert!(fixture.capture(3, MAX_SOURCE).is_err());
}

#[test]
fn native_predecessor_pairing_record_is_read_only_and_structural() {
    let fixture = Fixture::new(0, false);
    let seed = fixture.records(3, 9, 9);
    install(fixture.storage(), &seed);
    let before = rows(fixture.storage());
    let value = ready(fixture.capture(3, MAX_SOURCE));
    assert_eq!(
        value.pairing,
        RecordedPairing {
            policy_version: 1,
            storage_genesis: [9; 32],
            database_id: [0x33; 32],
            chain_id: [0x44; 32],
        }
    );
    assert_eq!(value.pairing_raw, seed.pairing);
    assert_eq!(rows(fixture.storage()), before);
    drop(value);

    for case in 0..8 {
        let fixture = Fixture::new(0, false);
        let mut seed = fixture.records(3, 1, 1);
        let count = match case {
            0 => 3,
            1 => 5,
            _ => 4,
        };
        let mut out = RlpStream::new_list(count);
        if case == 6 {
            out.append_raw(&[0x81, 0x01], 1);
        } else {
            out.append(&(if case == 2 { 2_u32 } else { 1_u32 }));
        }
        out.append(&vec![1_u8; if case == 3 { 31 } else { 32 }]);
        out.append(&vec![if case == 5 { 0_u8 } else { 3_u8 }; 32]);
        if count >= 4 {
            out.append(&vec![4_u8; if case == 4 { 33 } else { 32 }]);
        }
        if count == 5 {
            out.append(&0_u8);
        }
        seed.pairing = out.out().to_vec();
        if case == 7 {
            seed.pairing.push(0x80);
        }
        install(fixture.storage(), &seed);
        let before = rows(fixture.storage());
        assert!(
            fixture.capture(3, MAX_SOURCE).is_err(),
            "pairing case {case}"
        );
        assert_eq!(rows(fixture.storage()), before);
    }
}
