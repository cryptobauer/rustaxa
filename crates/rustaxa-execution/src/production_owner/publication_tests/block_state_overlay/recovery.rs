//! Restart must bind pending publication intents to the same inputs.

use super::*;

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
