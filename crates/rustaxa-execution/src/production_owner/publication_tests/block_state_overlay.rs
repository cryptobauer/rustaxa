//! Checks contract state across certified publication and restart.

mod signed_capabilities;

use super::*;
use crate::production_owner::fixture_tests::fixture;
use crate::production_transition::with_test_execution;
use ethereum_types::H160;
use rustaxa_types::transaction::{LegacyTransactionInput, LegacyTransactionSigner};

// Store 42 in slot 1 and add calldata word 0 to slot 0.
// Revert both writes if calldata word 1 is nonzero.
const STORAGE_RUNTIME: [u8; 28] = [
    0x60, 0x2a, 0x60, 0x01, 0x55, 0x60, 0x00, 0x54, 0x60, 0x00, 0x35, 0x01, 0x60, 0x00, 0x55, 0x60,
    0x20, 0x35, 0x60, 0x16, 0x57, 0x00, 0x5b, 0x60, 0x00, 0x60, 0x00, 0xfd,
];

#[derive(Debug, PartialEq, Eq)]
struct PublishedPeriod {
    header: Vec<u8>,
    receipts: Vec<Vec<u8>>,
}

#[test]
fn block_state_preserves_contract_storage_and_revert_across_restart() -> Result<()> {
    let baseline = with_test_execution("v1", check_contract_publication)?;
    assert_eq!(check_contract_publication()?, baseline);
    Ok(())
}

fn check_contract_publication() -> Result<Vec<PublishedPeriod>> {
    let root = tempfile::tempdir()?;
    let (selected, vrf) = fixture(root.path(), true)?;
    let selected = Arc::new(selected);
    let signer = LegacyTransactionSigner::new(&[0x55; 32])?;
    let address = creation_address(signer.address());

    let sign = |nonce: u64, receiver, data| {
        signer.sign(&LegacyTransactionInput {
            nonce: nonce.into(),
            receiver,
            data,
            gas_price: selected.transaction_min_gas_price().max(1).into(),
            gas: 180_000,
            value: Default::default(),
            chain_id: selected.bootstrap().pbft_config.chain_id,
        })
    };
    let signed_call = |nonce, increment: [u8; 32], revert| {
        let mut data = vec![0; 64];
        data[..32].copy_from_slice(&increment);
        data[63] = u8::from(revert);
        sign(nonce, Some(H160(address)), data)
    };
    let call = |nonce, increment, revert| signed_call(nonce, word(increment), revert);

    let application = open(&selected, &vrf)?;
    // Copy and return the runtime after the 12-byte constructor.
    let length = STORAGE_RUNTIME.len() as u8;
    let mut creation = vec![
        0x60, length, 0x60, 0x0c, 0x60, 0x00, 0x39, 0x60, length, 0x60, 0x00, 0xf3,
    ];
    creation.extend_from_slice(&STORAGE_RUNTIME);
    let first = publish_contract_period(
        &application,
        &selected,
        vrf,
        vec![sign(0, None, creation)?, call(1, 7, false)?],
        1,
        &[1, 1],
    )?;
    check_storage(&application, address, 1, 7)?;

    let second = publish_contract_period(
        &application,
        &selected,
        vrf,
        vec![call(2, 4, false)?, call(3, 99, true)?, call(4, 2, false)?],
        2,
        &[1, 0, 1],
    )?;
    check_storage(&application, address, 1, 7)?;
    check_storage(&application, address, 2, 13)?;
    drop(application);

    let application = open(&selected, &vrf)?;
    check_storage(&application, address, 1, 7)?;
    check_storage(&application, address, 2, 13)?;
    assert_eq!(read_period(&application, 1, &[1, 1])?, first);
    assert_eq!(read_period(&application, 2, &[1, 0, 1])?, second);
    // EVM word addition wraps at 2^256. The second call clears slot 0.
    let mut subtract_sixteen = [0xff; 32];
    subtract_sixteen[31] = 0xf0;
    let third = publish_contract_period(
        &application,
        &selected,
        vrf,
        vec![call(5, 3, false)?, signed_call(6, subtract_sixteen, false)?],
        3,
        &[1, 1],
    )?;
    check_storage(&application, address, 3, 0)?;
    drop(application);

    let application = open(&selected, &vrf)?;
    assert_eq!(
        application.query_client().final_chain_last_block_number()?,
        3
    );
    check_storage(&application, address, 3, 0)?;
    assert_eq!(read_period(&application, 3, &[1, 1])?, third);
    Ok(vec![first, second, third])
}

fn word(value: u8) -> [u8; 32] {
    let mut word = [0; 32];
    word[31] = value;
    word
}

fn creation_address(sender: H160) -> [u8; 20] {
    let mut input = rlp::RlpStream::new_list(2);
    input.append(&sender.as_bytes());
    input.append(&0u64);
    let hash = rustaxa_types::keccak256(&input.out());
    let mut address = [0; 20];
    address.copy_from_slice(&hash.as_bytes()[12..]);
    address
}

fn check_storage(
    application: &ProductionApplication,
    address: [u8; 20],
    period: u64,
    value: u8,
) -> Result<()> {
    let query = application.query_client();
    assert_eq!(
        query.finalized_code(Some(period), address)?,
        STORAGE_RUNTIME
    );
    assert_eq!(
        query.finalized_storage(Some(period), address, [0; 32])?,
        word(value)
    );
    assert_eq!(
        query.finalized_storage(Some(period), address, word(1))?,
        word(42)
    );
    Ok(())
}

fn publish_contract_period(
    application: &ProductionApplication,
    selected: &rustaxa_config::SelectedProductionConfig,
    vrf: [u8; 64],
    transactions: Vec<Vec<u8>>,
    period: u64,
    statuses: &[u8],
) -> Result<PublishedPeriod> {
    let candidate =
        candidate::candidate_with_transactions(application, selected, vrf, transactions)?;
    application
        .inner
        .application
        .integration_retain_finalization_candidate(&candidate.block)?;
    application.publish_verified_transition(prepare_scheduled(application, &candidate.block)?)?;
    assert_eq!(
        application.query_client().final_chain_last_block_number()?,
        period
    );
    read_period(application, period, statuses)
}

fn read_period(
    application: &ProductionApplication,
    period: u64,
    statuses: &[u8],
) -> Result<PublishedPeriod> {
    let query = application.query_client();
    let block = query.final_chain_block_by_number(period)?;
    assert!(block.found);
    let receipts: Vec<_> = query
        .transaction_receipts_by_block_number(period)?
        .into_iter()
        .filter(|receipt| !receipt.is_system)
        .map(|receipt| receipt.receipt_rlp)
        .collect();
    let actual = receipts
        .iter()
        .map(|bytes| rlp::Rlp::new(bytes).val_at::<u8>(0))
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(actual, statuses, "period {period}");
    Ok(PublishedPeriod {
        header: block.header_rlp,
        receipts,
    })
}

fn sparse_transfers(
    selected: &rustaxa_config::SelectedProductionConfig,
    nonces: std::ops::Range<u64>,
) -> Result<Vec<Vec<u8>>> {
    let signer = LegacyTransactionSigner::new(&[0x55; 32])?;
    nonces
        .map(|nonce| {
            signer.sign(&LegacyTransactionInput {
                nonce: nonce.into(),
                receiver: Some(H160([0x40 + (nonce % 16) as u8; 20])),
                data: Vec::new(),
                gas_price: selected.transaction_min_gas_price().max(1).into(),
                gas: 21_000,
                value: 1u64.into(),
                chain_id: selected.bootstrap().pbft_config.chain_id,
            })
        })
        .collect()
}

#[test]
fn block_state_sparse_transfers_preserve_publication() -> Result<()> {
    let mut expected = None;
    for mode in ["v1", "overlay"] {
        let result = with_test_execution(mode, || {
            let root = tempfile::tempdir()?;
            let (selected, vrf) = fixture(root.path(), true)?;
            let selected = Arc::new(selected);
            let application = open(&selected, &vrf)?;
            let transactions = sparse_transfers(&selected, 0..64)?;
            let expected =
                publish_contract_period(&application, &selected, vrf, transactions, 1, &[1; 64])?;
            drop(application);
            let application = open(&selected, &vrf)?;
            assert_eq!(read_period(&application, 1, &[1; 64])?, expected);
            Ok(expected)
        })?;
        if let Some(expected) = &expected {
            assert_eq!(&result, expected, "{mode}");
        } else {
            expected = Some(result);
        }
    }
    Ok(())
}

#[test]
fn block_state_recovers_v1_and_v2_intents_before_successor() -> Result<()> {
    for (first_mode, successor_mode, stop) in [
        ("v1", "overlay", 1),
        ("v1", "overlay", 2),
        ("v1", "overlay", 3),
        ("v1", "overlay", 4),
        ("overlay", "v1", 1),
        ("overlay", "v1", 2),
        ("overlay", "v1", 3),
        ("overlay", "v1", 4),
        ("overlay", "overlay", 3),
    ] {
        let root = tempfile::tempdir()?;
        let (selected, vrf) = fixture(root.path(), true)?;
        let selected = Arc::new(selected);
        let application = open(&selected, &vrf)?;
        let (interrupted_root, block_rlp) = with_test_execution(first_mode, || {
            let candidate = candidate::candidate_with_transactions(
                &application,
                &selected,
                vrf,
                sparse_transfers(&selected, 0..3)?,
            )?;
            application
                .inner
                .application
                .integration_retain_finalization_candidate(&candidate.block)?;
            let prepared = prepare_scheduled(&application, &candidate.block)?;
            let expected = prepared.next_identity().state_root;
            let error = application
                .publish_transition_at(prepared, stop)
                .expect_err("expected durable-boundary interruption");
            let checkpoint = [
                "",
                "CERTIFIED_TEST_AFTER_INTENT",
                "CERTIFIED_TEST_AFTER_CONCRETE_MARKER",
                "CERTIFIED_TEST_AFTER_CONCRETE_COMMIT",
                "CERTIFIED_TEST_AFTER_PRIMARY_COMMIT",
            ][stop as usize];
            assert!(
                format!("{error:#}").contains(checkpoint),
                "{first_mode} {error:#}"
            );
            Ok((expected, candidate.block))
        })?;
        drop(application);
        let storage = open_primary(&selected)?;
        let pending = storage.pending_certified_intent()?;
        assert_eq!(pending.is_some(), stop < 4);
        if let Some(intent) = pending {
            let raw = intent.encode();
            let envelope = rlp::Rlp::new(&raw);
            let envelope_version: u8 = envelope.val_at(0)?;
            let binding = rlp::Rlp::new(intent.binding());
            let version: u8 = binding.val_at(0)?;
            let field_count = binding.item_count()?;
            assert_eq!(
                (version, field_count),
                if first_mode == "v1" { (1, 8) } else { (2, 9) }
            );
            // The reader in 200d6cf91 checks this before changing either store.
            assert_eq!(
                matches!((envelope_version, envelope.item_count()?), (1, 8) | (2, 6)),
                first_mode == "v1"
            );
            assert_eq!(intent.next_identity()?.state_root, interrupted_root);
        }
        drop(storage);
        with_test_execution(successor_mode, || {
            let head = u64::from(stop >= 3);
            for _ in 0..2 {
                let reopened = open(&selected, &vrf)?;
                assert_eq!(
                    reopened.query_client().final_chain_last_block_number()?,
                    head
                );
                if head == 1 {
                    let block = read_period(&reopened, 1, &[1; 3])?;
                    let root: ethereum_types::H256 = rlp::Rlp::new(&block.header).val_at(3)?;
                    assert_eq!(root.0, interrupted_root);
                }
                drop(reopened);
                assert!(
                    open_primary(&selected)?
                        .pending_certified_intent()?
                        .is_none()
                );
            }
            let application = open(&selected, &vrf)?;
            let application = if head == 0 {
                admit_certificate(&application, &selected, &block_rlp, vrf)?;
                let prepared = application.prepare_verified_certified_transition(&block_rlp, 1)?;
                application.publish_verified_transition(prepared)?;
                drop(application);
                open(&selected, &vrf)?
            } else {
                application
            };
            let next = publish_contract_period(
                &application,
                &selected,
                vrf,
                sparse_transfers(&selected, 3..6)?,
                2,
                &[1; 3],
            )?;
            drop(application);
            let application = open(&selected, &vrf)?;
            assert_eq!(read_period(&application, 2, &[1; 3])?, next);
            Ok(())
        })?;
    }
    Ok(())
}

fn open_primary(selected: &rustaxa_config::SelectedProductionConfig) -> Result<Storage> {
    let configuration =
        rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected(selected)?;
    Storage::open_existing(Config::new(configuration.storage_path))
}

#[test]
fn block_state_refuses_changed_v2_recovery_binding_before_writes() -> Result<()> {
    check_changed_v2_binding(1, "CERTIFIED_TEST_AFTER_INTENT")?;
    check_changed_v2_binding(3, "CERTIFIED_TEST_AFTER_CONCRETE_COMMIT")
}

fn check_changed_v2_binding(stop: u8, checkpoint: &str) -> Result<()> {
    use rustaxa_storage::Column;
    use rustaxa_storage::application_control::PBFT_CERTIFIED_INTENT_KEY;

    let root = tempfile::tempdir()?;
    let (selected, vrf) = fixture(root.path(), true)?;
    let selected = Arc::new(selected);
    let config =
        rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected(&selected)?;
    let application = open(&selected, &vrf)?;
    with_test_execution("overlay", || {
        let candidate = candidate::candidate_with_transactions(
            &application,
            &selected,
            vrf,
            sparse_transfers(&selected, 0..3)?,
        )?;
        application
            .inner
            .application
            .integration_retain_finalization_candidate(&candidate.block)?;
        let prepared = prepare_scheduled(&application, &candidate.block)?;
        let failure = application
            .publish_transition_at(prepared, stop)
            .expect_err("expected publication interruption");
        assert!(format!("{failure:#}").contains(checkpoint));
        Ok(())
    })?;
    drop(application);
    let original = open_primary(&selected)?
        .get_raw(Column::Status, PBFT_CERTIFIED_INTENT_KEY)?
        .context("missing interrupted v2 intent")?;
    let intent = rlp::Rlp::new(&original);
    let binding: Vec<u8> = intent.val_at(1)?;
    let binding = rlp::Rlp::new(&binding);
    let evidence = binding.at(8)?;
    assert_eq!(evidence.item_count()?, 3);
    assert_eq!(intent.val_at::<u8>(0)?, 3);
    let write_intent = |raw: &[u8]| -> Result<()> {
        let storage = open_primary(&selected)?;
        let mut batch = storage.create_write_batch();
        storage.batch_put_raw(&mut batch, Column::Status, PBFT_CERTIFIED_INTENT_KEY, raw)?;
        storage.commit_write_batch_with_sync(batch, true)?;
        Ok(())
    };
    let check_rejected = |version: u8, binding: &[u8], expected: &str| -> Result<()> {
        let mut changed_intent = rlp::RlpStream::new_list(intent.item_count()?);
        changed_intent.append(&version).append(&binding);
        for index in 2..intent.item_count()? {
            changed_intent.append_raw(intent.at(index)?.as_raw(), 1);
        }
        write_intent(&changed_intent.out())?;
        let before = raw_images(&config)?;
        let error = open(&selected, &vrf)
            .err()
            .context("startup accepted changed v2 binding")?;
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        let after = raw_images(&config)?;
        assert!(before.0.columns == after.0.columns);
        assert!(before.1.columns == after.1.columns);
        Ok(())
    };
    check_rejected(4, binding.as_raw(), "CERTIFIED_INTENT_VERSION")?;
    check_rejected(2, binding.as_raw(), "PRODUCTION_RECOVERY_BINDING_VERSION")?;
    let mut legacy = rlp::RlpStream::new_list(8);
    legacy.append(&1_u8);
    for index in 1..8 {
        legacy.append_raw(binding.at(index)?.as_raw(), 1);
    }
    let legacy = legacy.out();
    check_rejected(3, &legacy, "PRODUCTION_RECOVERY_BINDING_VERSION")?;
    check_rejected(2, &legacy, "PRODUCTION_RECOVERY_REQUEST_PLAN_MISMATCH")?;
    let mut wrong_request = rlp::RlpStream::new_list(9);
    for index in 0..7 {
        wrong_request.append_raw(binding.at(index)?.as_raw(), 1);
    }
    let mut request_digest: Vec<u8> = binding.val_at(7)?;
    request_digest[0] ^= 1;
    wrong_request.append(&request_digest);
    wrong_request.append_raw(evidence.as_raw(), 1);
    check_rejected(
        3,
        &wrong_request.out(),
        "PRODUCTION_RECOVERY_REQUEST_PLAN_MISMATCH",
    )?;
    for (field, expected) in [
        (0, "PRODUCTION_RECOVERY_PROJECTION_HASH_MISMATCH"),
        (1, "PRODUCTION_RECOVERY_PROVENANCE_HASH_MISMATCH"),
        (2, "PRODUCTION_RECOVERY_PROVENANCE_HASH_MISMATCH"),
    ] {
        let mut altered = rlp::RlpStream::new_list(9);
        for index in 0..8 {
            altered.append_raw(binding.at(index)?.as_raw(), 1);
        }
        altered.begin_list(3);
        for index in 0..3 {
            if index == field {
                let mut hash: Vec<u8> = evidence.val_at(index)?;
                hash[0] ^= 1;
                altered.append(&hash);
            } else {
                altered.append_raw(evidence.at(index)?.as_raw(), 1);
            }
        }
        check_rejected(3, &altered.out(), expected)?;
    }
    write_intent(&original)?;
    let application = open(&selected, &vrf)?;
    let head = u64::from(stop == 3);
    assert_eq!(
        application.query_client().final_chain_last_block_number()?,
        head
    );
    if head == 1 {
        read_period(&application, 1, &[1; 3])?;
    }
    Ok(())
}

#[test]
fn block_state_does_not_create_intermediate_concrete_versions() -> Result<()> {
    use crate::production_transition::projection_test::with_intermediate_fault;

    for mode in ["v1", "overlay"] {
        for overwrite in [false, true] {
            for substitute in [false, true] {
                with_test_execution(mode, || {
                    let root = tempfile::tempdir()?;
                    let (selected, vrf) = fixture(root.path(), true)?;
                    let selected = Arc::new(selected);
                    let application = open(&selected, &vrf)?;
                    let signer = LegacyTransactionSigner::new(&[0x55; 32])?;
                    let author = LegacyTransactionSigner::new(&[0x66; 32])?.address();
                    let nibble = |addr: H160| rustaxa_types::keccak256(addr.as_bytes()).0[0] >> 4;
                    let recipients: Vec<_> = (0x40..0x60).map(|byte| H160([byte; 20])).collect();
                    let x = *recipients
                        .iter()
                        .find(|value| {
                            ![nibble(signer.address()), nibble(author)].contains(&nibble(**value))
                        })
                        .unwrap();
                    let y = *recipients
                        .iter()
                        .find(|value| nibble(**value) != nibble(x))
                        .unwrap();
                    let sign = |nonce: u64, receiver| {
                        signer.sign(&LegacyTransactionInput {
                            nonce: nonce.into(),
                            receiver: Some(receiver),
                            value: 1u64.into(),
                            data: Vec::new(),
                            gas: 21000,
                            gas_price: selected.transaction_min_gas_price().max(1).into(),
                            chain_id: selected.bootstrap().pbft_config.chain_id,
                        })
                    };
                    let funding = recipients
                        .into_iter()
                        .enumerate()
                        .map(|(index, addr)| sign(index as u64, addr))
                        .collect::<Result<Vec<_>, _>>()?;
                    publish_contract_period(&application, &selected, vrf, funding, 1, &[1; 32])?;
                    let b = sign(33, y)?;
                    let hash = rustaxa_types::keccak256(&b).0;
                    let mut input = vec![sign(32, x)?, b];
                    if overwrite {
                        input.push(sign(34, x)?);
                    }
                    let candidate = candidate::candidate_with_transactions(
                        &application,
                        &selected,
                        vrf,
                        input,
                    )?;
                    application
                        .inner
                        .application
                        .integration_retain_finalization_candidate(&candidate.block)?;
                    let healthy = prepare_scheduled(&application, &candidate.block)?;
                    let (faulted, trace) = with_intermediate_fault(hash, x.0, substitute, || {
                        prepare_scheduled(&application, &candidate.block)
                    });
                    assert!(trace.reached, "fault hook did not execute");
                    eprintln!(
                        "fault mode={mode} overwrite={overwrite} substitute={substitute} stage_absent={} completed={} result={}",
                        trace.stage_absent,
                        trace.rows.len(),
                        faulted
                            .as_ref()
                            .err()
                            .map_or_else(|| "prepared".into(), |e| format!("{e:#}"))
                    );
                    if mode == "overlay" {
                        assert!(trace.stage_absent);
                        assert_eq!(faulted?.next_identity(), healthy.next_identity());
                        assert!(trace.rows[1].iter().all(|row| row.address != x.0));
                    } else if substitute {
                        assert_eq!(faulted?.next_identity(), healthy.next_identity());
                        let row = trace.rows[1].iter().find(|row| row.address == x.0);
                        assert_eq!(
                            rlp::Rlp::new(&row.unwrap().raw_account_rlp).at(3)?.data()?,
                            rustaxa_types::keccak256(&[]).as_bytes()
                        );
                    } else {
                        assert!(
                            faulted.is_err(),
                            "lost staged account must fail before intent"
                        );
                        assert_eq!(trace.rows.len(), 1);
                    }
                    assert_eq!(
                        application.query_client().final_chain_last_block_number()?,
                        1
                    );
                    Ok(())
                })?;
            }
        }
    }
    Ok(())
}
