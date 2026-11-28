//! Sets up App publications and checks scheduler, restart, and recovery state.

use super::*;

/// Creates a nonzero paired predecessor for the offline App test.
pub fn seed_app_predecessor(
    selected: rustaxa_native_config::SelectedProductionConfig,
    secret: [u8; 32],
    vrf: [u8; 64],
    deploy_bridge: bool,
) -> Result<()> {
    let selected = Arc::new(selected);
    let application = open(&selected, &vrf)?;
    let (block, _, _) = candidate(&application, &selected, secret, 0, vrf, deploy_bridge)?;
    let prepared = application.prepare_verified_certified_transition(&block, 1)?;
    ensure!(
        application
            .publish_verified_transition(prepared)?
            .period
            .as_u64()
            == 1
    );
    Ok(())
}

/// Captures both closed App stores and compares logical rows after restart.
pub fn check_app_restart_images(
    selected: &rustaxa_native_config::SelectedProductionConfig,
    after_restart: bool,
) -> Result<()> {
    let config =
        rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected(selected)?;
    let evidence = config.storage_path.join("app-restart-evidence");
    if !after_restart {
        std::fs::create_dir(&evidence)?;
    }
    let (primary, concrete) = raw_images(&config)?;
    let status = primary
        .columns
        .iter()
        .find(|(name, _)| name == rustaxa_storage::Column::Status.name())
        .context("APP_TEST_STATUS_COLUMN_MISSING")?;
    ensure!(
        !status.1.iter().any(|(key, _)| key.as_slice()
            == rustaxa_storage::application_control::PBFT_CERTIFIED_INTENT_KEY),
        "APP_TEST_PUBLICATION_INTENT_REMAINS"
    );
    for (name, image) in [("primary", primary), ("concrete", concrete)] {
        let before = evidence.join(format!("{name}-before-restart.rlp"));
        if after_restart {
            let after = evidence.join(format!("{name}-after-restart.rlp"));
            save_image(&image, &after)?;
            let old = std::fs::read(&before)?;
            let new = std::fs::read(&after)?;
            ensure!(
                rlp::Rlp::new(&old).at(0)?.as_raw() == rlp::Rlp::new(&new).at(0)?.as_raw(),
                "APP_TEST_RESTART_LOGICAL_CONTENT_CHANGED: {name}"
            );
        } else {
            save_image(&image, &before)?;
        }
    }
    Ok(())
}

/// Prepares three submitted transactions for the next App scheduler period.
/// Requires a published predecessor and a known transaction for each input.
/// Returns an error on invalid inputs, premature publication, or stale state changes.
pub fn retain_app_certificate(
    application: &ProductionApplication,
    selected: &rustaxa_native_config::SelectedProductionConfig,
    transactions: &[Vec<u8>],
    vrf: [u8; 64],
    next_round: bool,
    expect_system: bool,
) -> Result<()> {
    let query = application.query_client();
    let predecessor = query.final_chain_last_block_number()?;
    ensure!(predecessor > 0 && transactions.len() == 3);
    let next_period = predecessor.checked_add(1).context("test period")?;
    for transaction in transactions {
        let mut hash = Keccak::v256();
        let mut bytes = [0; 32];
        hash.update(transaction);
        hash.finalize(&mut bytes);
        ensure!(
            query.live_transaction_is_known(bytes)?,
            "APP_TEST_TRANSACTION_NOT_SUBMITTED"
        );
    }
    let config =
        rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected(selected)?;
    let block = application
        .inner
        .application
        .integration_scheduler_candidate(
            transactions,
            [0x66; 32],
            config
                .final_chain
                .genesis_timestamp
                .checked_add(next_period)
                .context("test timestamp")?,
        )?;
    application
        .inner
        .application
        .integration_retain_unqualified_proposal(&block)?;
    let validation = application.check_candidate_transactions(&block)?;
    ensure!(
        matches!(
            validation,
            rustaxa_consensus::pbft_execution_validation::PbftExecutionValidation::Valid {
                executed_transactions,
                ..
            } if executed_transactions == if expect_system {4} else {3}
        ),
        "APP_TEST_CANDIDATE_TRANSACTION_CHECK: {validation:?}"
    );
    if next_round {
        let votes = fixture_round_votes(application, selected, &block, vrf, PbftVoteType::Next, 4)?;
        return application
            .inner
            .application
            .integration_admit_next_votes(votes);
    }
    admit_certificate(application, selected, &block, vrf)?;
    let (period, round, owner_generation, votes) = application
        .inner
        .application
        .integration_scheduler_certificate(&block)?;
    let selection = rustaxa_consensus::consensus_application_runtime::ScheduledCertificate {
        period,
        round,
        block_rlp: &block,
        votes: &votes,
        owner_generation,
    };
    let prepared = application
        .inner
        .application
        .with_scheduled_certificate_preparation(&selection, |context, concrete, native| {
            crate::production_transition::execute(context, concrete, native)?.into_verified()
        })?
        .context("APP_TEST_SCHEDULER_SELECTION_NOT_CURRENT")?;
    let before = images(application)?;
    application.submit_public_transaction_from_native_state(
        PublicTransactionSubmissionRequest {
            transaction_rlp: transactions[0].clone(),
            expected_chain_id: config.consensus.pbft.network_identity.chain_id,
            maximum_gas_limit: selected.transaction_max_gas(),
            minimum_gas_price: ethereum_types::U256::from(selected.transaction_min_gas_price()),
            last_block_number: predecessor,
            cornus_active: predecessor >= config.consensus.pbft.cornus_activation_period,
        },
    )?;
    let error = application
        .publish_verified_transition(prepared)
        .expect_err("stale scheduler preparation must not publish");
    ensure!(
        error.is::<ScheduledCertificateStale>(),
        "APP_TEST_EXPECTED_TYPED_STALE: {error}"
    );
    ensure!(
        images(application)? == before,
        "APP_TEST_STALE_ATTEMPT_CHANGED_STORAGE"
    );
    Ok(())
}

/// Produces an interrupted period 2 publication on a new App fixture.
pub fn interrupt_app_publication(
    selected: rustaxa_native_config::SelectedProductionConfig,
    secret: [u8; 32],
    vrf: [u8; 64],
    stop: u8,
) -> Result<Vec<Vec<u8>>> {
    let selected = Arc::new(selected);
    let config =
        rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected(&selected)?;
    let evidence = config.storage_path.join("app-interruption-evidence");
    std::fs::create_dir(&evidence)?;
    let application = open(&selected, &vrf)?;
    ensure!(application.query_client().final_chain_last_block_number()? == 1);
    let (block, transactions, _) = candidate(&application, &selected, secret, 3, vrf, false)?;
    let before = images(&application)?;
    let prepared = application.prepare_verified_certified_transition(&block, 1)?;
    ensure!(
        prepared.next_identity().period.as_u64() == 2,
        "APP_INTERRUPT_NONZERO_PREDECESSOR"
    );
    let expected = match stop {
        1 => "CERTIFIED_TEST_AFTER_INTENT",
        3 => "CERTIFIED_TEST_AFTER_CONCRETE_COMMIT",
        _ => bail!("APP_INTERRUPT_STOP"),
    };
    let error = application
        .integration_publish_at(prepared, stop)
        .expect_err("the injected stop must interrupt the producer");
    ensure!(
        error.to_string().contains(expected),
        "APP_INTERRUPT_WRONG_BOUNDARY: {error:#}"
    );
    drop(application);
    let interrupted = raw_images(&config)?;
    save_image(&interrupted.0, &evidence.join("interrupted-primary.rlp"))?;
    save_image(&interrupted.1, &evidence.join("interrupted-concrete.rlp"))?;
    let storage = Storage::open_existing(Config::new(config.storage_path.clone()))?;
    let intent = storage
        .pending_certified_intent()?
        .context("APP_INTERRUPT_INTENT_MISSING")?;
    let expected = if stop == 1 {
        before
    } else {
        (
            intent.integration_expected_primary_image(interrupted.0)?,
            interrupted.1,
        )
    };
    save_image(&expected.0, &evidence.join("expected-primary.rlp"))?;
    save_image(&expected.1, &evidence.join("expected-concrete.rlp"))?;
    Ok(transactions
        .into_iter()
        .map(|request| request.transaction_rlp)
        .collect())
}

/// Checks the recovered App's complete logical stores under its actual owner.
pub fn check_app_interrupted_recovery(
    application: &ProductionApplication,
    selected: &rustaxa_native_config::SelectedProductionConfig,
    second_open: bool,
) -> Result<()> {
    let config =
        rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected(selected)?;
    let evidence = config.storage_path.join("app-interruption-evidence");
    let (primary, concrete) = images(application)?;
    for (name, image) in [("primary", primary), ("concrete", concrete)] {
        let suffix = if second_open { "reopened" } else { "recovered" };
        let observed = evidence.join(format!("{suffix}-{name}.rlp"));
        save_image(&image, &observed)?;
        let expected = std::fs::read(evidence.join(format!("expected-{name}.rlp")))?;
        let observed = std::fs::read(observed)?;
        ensure!(
            rlp::Rlp::new(&expected).at(0)?.as_raw() == rlp::Rlp::new(&observed).at(0)?.as_raw(),
            "APP_INTERRUPT_RECOVERY_CONTENT: {name}"
        );
    }
    Ok(())
}

pub fn check_app_reproposal(application: &ProductionApplication) -> Result<bool> {
    application.inner.application.integration_has_reproposal()
}

pub fn check_app_scheduled_pillar_vote(application: &ProductionApplication) -> Result<bool> {
    application
        .inner
        .application
        .integration_has_scheduled_pillar_vote()
}
