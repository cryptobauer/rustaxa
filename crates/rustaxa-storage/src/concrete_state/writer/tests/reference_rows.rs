use super::*;

#[test]
fn stages_fresh_state_reopens_and_continues_with_go_roots() {
    let database = TestDb::new();
    let genesis = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: empty_trie_root(),
    };
    let address = {
        let mut address = [0_u8; 20];
        address[19] = 0xaa;
        address
    };
    let slot = ConcreteStorageKey({
        let mut slot = [0_u8; 32];
        slot[31] = 1;
        slot
    });
    let code = vec![0x60, 0, 0x60, 1, 1];
    let code_hash = keccak256(&code);
    // The pinned Go journal seed has no code reference. The independent
    // insertion still exercises immutable CF1 staging in the same batch.
    let account = account(1, 100, None, None, 0);
    let writer = ConcreteStateWriter::open(&database.path, genesis).unwrap();
    let prepared = writer
        .prepare(
            FinalChainBlockNumber::new(1),
            ConcreteStateMutationBatch {
                accounts: vec![ConcreteAccountMutation::Upsert {
                    address,
                    record: account,
                }],
                storage: vec![ConcreteStorageMutation {
                    address,
                    key: slot,
                    value: Some(vec![0x11]),
                }],
                code: vec![ConcreteCodeInsertion { code_hash, code }],
            },
        )
        .unwrap();
    assert_eq!(
        hex::encode(prepared.next_identity().state_root),
        "e8269fee2b975af999fca4ae0f98390c2b86a727e060065ecaf870aea2cf951b"
    );
    let prepared_account = match writer.prepared_account(&prepared, address).unwrap() {
        ConcreteRead::Present(record) => record,
        other => panic!("expected prepared account, got {other:?}"),
    };
    assert_eq!(
        prepared_account.account.storage_root,
        Some(decode_hash(
            "6dcc37243a77dfcb10bff800d0ae99a7f0717898504f684e0bedb8a5228c041c"
        ))
    );
    assert_eq!(
        writer.prepared_account(&prepared, [0x99; 20]).unwrap(),
        ConcreteRead::Absent
    );
    assert!(prepared.row_count() >= 5);
    writer.persist_contents(&prepared).unwrap();
    assert_hex_row(
        &writer,
        "2",
        "e8269fee2b975af999fca4ae0f98390c2b86a727e060065ecaf870aea2cf951b",
        "f843a120528b55564e8518548e42b534da3a526179b820f264ee7c6929d00b0b6a31cfc2a0e8269fee2b975af999fca4ae0f98390c2b86a727e060065ecaf870aea2cf951b",
    );
    assert_version_value(
        &writer,
        "3",
        account_version_prefix(address),
        FinalChainBlockNumber::new(1),
        "e50164a06dcc37243a77dfcb10bff800d0ae99a7f0717898504f684e0bedb8a5228c041c8080",
    );
    assert_hex_row(
        &writer,
        "4",
        "6dcc37243a77dfcb10bff800d0ae99a7f0717898504f684e0bedb8a5228c041c",
        "f843a120b10e2d527612073b26eecdfd717e6a320cf44b4afac2b0732d9fcbe2b7fa0cf6a06dcc37243a77dfcb10bff800d0ae99a7f0717898504f684e0bedb8a5228c041c",
    );
    assert_version_value(
        &writer,
        "5",
        storage_version_prefix(address, slot),
        FinalChainBlockNumber::new(1),
        "11",
    );
    assert_eq!(
        writer.get("1", &code_hash).unwrap(),
        Some(vec![0x60, 0, 0x60, 1, 1])
    );
    writer
        .publish_descriptor_for_reopen_test(&prepared)
        .unwrap();
    let first = prepared.next_identity();
    drop(writer);

    let reader = ConcreteStateReader::open_read_only(&database.path, first).unwrap();
    assert_eq!(
        reader.storage(address, slot).unwrap(),
        ConcreteRead::Present(vec![0x11])
    );
    let first_account = match reader.account(address).unwrap() {
        ConcreteRead::Present(record) => record,
        other => panic!("expected live account, got {other:?}"),
    };
    drop(reader);

    let writer = ConcreteStateWriter::open(&database.path, first).unwrap();
    let prepared = writer
        .prepare(
            FinalChainBlockNumber::new(2),
            ConcreteStateMutationBatch {
                accounts: vec![ConcreteAccountMutation::Upsert {
                    address,
                    record: first_account,
                }],
                storage: vec![ConcreteStorageMutation {
                    address,
                    key: slot,
                    value: Some(vec![0, 0x44]),
                }],
                code: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(
        hex::encode(prepared.next_identity().state_root),
        "b9d139c10bb0fe50e36d00dd6235a3b21b9c7ad871cee485b9af2efefffe10c9"
    );
    writer.persist_contents(&prepared).unwrap();
    assert_hex_row(
        &writer,
        "2",
        "b9d139c10bb0fe50e36d00dd6235a3b21b9c7ad871cee485b9af2efefffe10c9",
        "f843a120528b55564e8518548e42b534da3a526179b820f264ee7c6929d00b0b6a31cfc2a0b9d139c10bb0fe50e36d00dd6235a3b21b9c7ad871cee485b9af2efefffe10c9",
    );
    assert_version_value(
        &writer,
        "3",
        account_version_prefix(address),
        FinalChainBlockNumber::new(2),
        "e50164a0f13607ab7039ea1720d1f953244ff09f8f93d403c1711b54f7c20cd84501e0538080",
    );
    assert_hex_row(
        &writer,
        "4",
        "f13607ab7039ea1720d1f953244ff09f8f93d403c1711b54f7c20cd84501e053",
        "f843a120b10e2d527612073b26eecdfd717e6a320cf44b4afac2b0732d9fcbe2b7fa0cf6a0f13607ab7039ea1720d1f953244ff09f8f93d403c1711b54f7c20cd84501e053",
    );
    assert_version_value(
        &writer,
        "5",
        storage_version_prefix(address, slot),
        FinalChainBlockNumber::new(2),
        "0044",
    );
    writer
        .publish_descriptor_for_reopen_test(&prepared)
        .unwrap();
    let second = prepared.next_identity();
    drop(writer);

    let reader = ConcreteStateReader::open_read_only(&database.path, second).unwrap();
    assert_eq!(
        reader.storage(address, slot).unwrap(),
        ConcreteRead::Present(vec![0, 0x44])
    );
    assert_eq!(
        reader.code(code_hash).unwrap(),
        ConcreteRead::Present(vec![0x60, 0, 0x60, 1, 1])
    );
    assert_eq!(ConcreteStateRead::identity(&reader), second);
    drop(reader);

    let historical =
        ConcreteStateReader::open_historical_read_only(&database.path, second, first).unwrap();
    assert_eq!(
        historical.storage(address, slot).unwrap(),
        ConcreteRead::Present(vec![0x11])
    );
    assert!(matches!(
        historical.account(address).unwrap(),
        ConcreteRead::Present(_)
    ));
    drop(historical);

    let writer = ConcreteStateWriter::open(&database.path, second).unwrap();
    let prepared = writer
        .prepare(
            FinalChainBlockNumber::new(3),
            ConcreteStateMutationBatch {
                accounts: vec![ConcreteAccountMutation::Delete { address }],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(prepared.next_identity().state_root, empty_trie_root());
    assert_eq!(
        writer.prepared_account(&prepared, address).unwrap(),
        ConcreteRead::Tombstone
    );
    writer.persist_contents(&prepared).unwrap();
    assert_version_value(
        &writer,
        "3",
        account_version_prefix(address),
        FinalChainBlockNumber::new(3),
        "",
    );
    writer
        .publish_descriptor_for_reopen_test(&prepared)
        .unwrap();
    let third = prepared.next_identity();
    drop(writer);

    let reader = ConcreteStateReader::open_read_only(&database.path, third).unwrap();
    assert_eq!(reader.account(address).unwrap(), ConcreteRead::Tombstone);
    assert_eq!(
        reader.storage(address, slot).unwrap(),
        ConcreteRead::Present(vec![0, 0x44])
    );
}
