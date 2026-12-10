//! Byte vectors from the signed parent revert in the StateAPI mixed workload.

use super::*;
use rustaxa_evm::input::decode_legacy_input;

#[test]
fn parent_revert_matches_go_projection_and_receipt_bytes() {
    let signed = hex::decode(concat!(
        "f86207018307a12094f660e5ab1cf0ec7fb0b4cc1eace444a78f7d70f480808206b6",
        "a056d7eeebc16a1abf20808f4a6611d039bb487f88055007396c1b6caf77d78081",
        "a03fc5960f767e15ca4aa997143789a17fd9c9600f7d2ecd278f1a7f22932f75fc",
    ))
    .unwrap();
    let transaction = decode_legacy_input(7.into(), &signed, LegacyInputKind::Signed).unwrap();
    let transaction_rlp = projection_transaction(&transaction).unwrap();
    assert_eq!(
        hex::encode(transaction_rlp),
        "f2941a642f0e3c3af545e7acbd38b07251b3990914f10194f660e5ab1cf0ec7fb0b4cc1eace444a78f7d70f407808307a12080"
    );
    let output = TransactionExecutionResult::Executed(ExecutedTransactionResult {
        status: CodeExecutionStatus::Failure(CodeExecutionError::Revert),
        gas_used: 51_732.into(),
        refund_applied: 0.into(),
        output: Vec::new(),
        attempted_contract_address: None,
        logs: Vec::new(),
    });
    let result = prepared::publication_result(&transaction, &output, 436_176);
    assert_eq!(hex::encode(&result.receipt_rlp), "ca8082ca148306a7d0c080");
    assert_eq!(
        hex::encode(encode_concrete_execution_result(&result)),
        "ee80940000000000000000000000000000000000000000c082ca1492657865637574696f6e20726576657274656480"
    );
}

#[cfg(feature = "production_integration_test")]
mod dpos_oracle;
mod retained_mainnet;

#[cfg(feature = "production_integration_test")]
mod dpos_replay;

#[test]
fn missing_native_storage_slot_projects_as_empty() -> Result<()> {
    use rustaxa_storage::{
        ConcreteStateLifecycle, ConcreteStateMutationBatch, ConcreteStorageMutation,
        decode_physical_account,
    };
    use rustaxa_types::concrete_state::ConcreteReadError;

    let directory = tempfile::tempdir()?;
    let address = ethereum_types::H160::from_low_u64_be(0xfe).0;
    let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        directory.path().join("state"),
        [1; 32],
        ConcreteStateMutationBatch {
            accounts: vec![ConcreteAccountMutation::Upsert {
                address,
                record: decode_physical_account(&[0xc5, 0x80, 1, 0x80, 0x80, 0x80])?,
            }],
            ..Default::default()
        },
        Vec::new(),
    )?;
    let builder = lifecycle.begin_transition(1.into())?;
    let logical_identity = builder.current_view()?.identity();
    let mut state = ProductionState {
        dirty: BTreeSet::new(),
        overlay: None,
        version: FinalChainConcreteProjectionVersion::TrieRoots,
        logical_identity,
        concrete_checkpoints: 0,
        reverts: 0,
        builder,
        touched: BTreeSet::new(),
        catalog: BTreeSet::new(),
        effects: Vec::new(),
        transaction_effects: TransactionEffects::Collect,
        projection_work: None,
    };
    let present = ConcreteStorageSlot {
        address,
        key: [1; 32],
    };
    let missing = ConcreteStorageSlot {
        address,
        key: [2; 32],
    };
    state.apply_phase(ConcreteObserverPhaseDelta {
        storage: vec![ConcreteStorageMutation {
            address,
            key: ConcreteStorageKey(present.key),
            value: Some(vec![7]),
        }],
        ..Default::default()
    })?;
    let view = state.view()?;
    assert_eq!(
        view.storage(address, ConcreteStorageKey(missing.key)),
        Err(ConcreteReadError::HistoryUnavailable(view.identity())),
    );
    assert_eq!(
        state.projection_storage([&present, &missing].into_iter())?,
        [
            FinalChainConcreteStorageProjection {
                contract: address,
                key: present.key,
                value: vec![7]
            },
            FinalChainConcreteStorageProjection {
                contract: address,
                key: missing.key,
                value: Vec::new()
            },
        ]
    );
    Ok(())
}
