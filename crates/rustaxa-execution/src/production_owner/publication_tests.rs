//! Exercises certified publication and recovery in the production owner.

mod candidate;
mod database_images;
#[cfg(test)]
mod execution_outcomes;
mod imported;
mod projection;
mod transaction_packet;

use candidate::{PublicationCandidate, admit_certificate, candidate, prepare_scheduled};

pub(super) use database_images::save_image;
use database_images::{images, raw_images};

use super::*;
use anyhow::Context;
use rustaxa_storage::{Config, Storage};

fn open(
    selected: &Arc<rustaxa_config::SelectedProductionConfig>,
    vrf: &[u8; 64],
) -> Result<ProductionApplication> {
    let config =
        rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected(selected)?;
    ProductionApplication::open_selected(
        ProductionBootstrapConfig {
            selected: Arc::clone(selected),
            concrete_path: config.storage_path.join("state_db"),
        },
        std::iter::once(vrf.as_slice()),
        false,
        true,
    )
}

fn corrupt_recovery_record(
    config: &rustaxa_consensus::ConsensusApplicationBootstrap,
    kind: u8,
    evidence: &std::path::Path,
) -> Result<()> {
    let storage = Storage::open_existing(Config::new(config.storage_path.clone()))?;
    let original = storage
        .get_raw(
            rustaxa_storage::Column::Status,
            rustaxa_storage::application_control::PBFT_CERTIFIED_INTENT_KEY,
        )?
        .context("PUBLICATION_TEST_PENDING_INTENT_MISSING")?;
    std::fs::write(evidence.join("original-intent.rlp"), &original)?;
    match kind {
        5 => {
            let intent = rlp::Rlp::new(&original);
            let binding: Vec<u8> = intent.val_at(1)?;
            let binding = rlp::Rlp::new(&binding);
            let binding_fields = binding.item_count()?;
            let mut changed = rlp::RlpStream::new_list(binding_fields);
            for index in 0..binding_fields {
                if index == 7 {
                    changed.append(&vec![0x91_u8; 32]);
                } else {
                    changed.append_raw(binding.at(index)?.as_raw(), 1);
                }
            }
            let changed = changed.out();
            let fields = intent.item_count()?;
            let mut out = rlp::RlpStream::new_list(fields);
            for index in 0..fields {
                if index == 1 {
                    out.append(&changed.as_ref());
                } else {
                    out.append_raw(intent.at(index)?.as_raw(), 1);
                }
            }
            let mut batch = storage.create_write_batch();
            storage.batch_put_raw(
                &mut batch,
                rustaxa_storage::Column::Status,
                rustaxa_storage::application_control::PBFT_CERTIFIED_INTENT_KEY,
                &out.out(),
            )?;
            storage.commit_write_batch_with_sync(batch, true)?;
        }
        6 => storage
            .final_chain()
            .write_external_evm_pending_publication(
                rustaxa_storage::FinalChainExternalEvmPendingPublication {
                    payload: b"test-local-legacy-conflict",
                },
            )?,
        7 => storage
            .metadata()
            .write_status_field(rustaxa_storage::StatusField::FinalChainRootPolicy as u8, 2)?,
        _ => bail!("PUBLICATION_TEST_CORRUPTION_KIND"),
    }
    Ok(())
}

fn check_committed(
    application: &ProductionApplication,
    transactions: &[Vec<u8>],
    period: u64,
) -> Result<()> {
    let query = application.query_client();
    ensure!(
        query.final_chain_last_block_number()? == period,
        "PUBLICATION_TEST_HEAD"
    );
    ensure!(
        query.transaction_count_by_block_number(period)? == 3,
        "PUBLICATION_TEST_TRANSACTION_COUNT"
    );
    for historical_period in 1..=period {
        let recipient = query
            .finalized_account(Some(historical_period), [0x79; 20])?
            .context("PUBLICATION_TEST_RECIPIENT_MISSING")?;
        ensure!(
            recipient.balance.value() == &num_bigint::BigUint::from(3 * historical_period),
            "PUBLICATION_TEST_RECIPIENT_BALANCE"
        );
    }
    let receipts = query.transaction_receipts_by_block_number(period)?;
    ensure!(
        receipts.len() == transactions.len(),
        "PUBLICATION_TEST_RECEIPT_COUNT"
    );
    for (index, transaction) in transactions.iter().enumerate() {
        let mut hash = Keccak::v256();
        let mut bytes = [0; 32];
        hash.update(transaction);
        hash.finalize(&mut bytes);
        let receipt = query.transaction_receipt_by_hash(bytes)?;
        ensure!(
            receipt.found
                && receipt == receipts[index]
                && receipt.block_number == period
                && receipt.transaction_index == index as u32
                && !receipt.is_system
                && receipt.block_hash_found,
            "PUBLICATION_TEST_RECEIPT_INDEX"
        );
        let raw = rlp::Rlp::new(&receipt.receipt_rlp);
        ensure!(
            raw.val_at::<u8>(0)? == 1
                && raw.val_at::<u64>(1)? == 21000
                && raw.val_at::<u64>(2)? == (index as u64 + 1) * 21000,
            "PUBLICATION_TEST_RECEIPT_GAS"
        );
        let tx = query.transaction_by_hash(bytes)?;
        ensure!(
            tx.found
                && tx.location_found
                && tx.block_number == period
                && tx.transaction_rlp == *transaction,
            "PUBLICATION_TEST_TRANSACTION_LOOKUP"
        );
    }
    ensure!(
        query.final_chain_block_by_number(0)?.found,
        "PUBLICATION_TEST_GENESIS_HISTORY_LOST"
    );
    Ok(())
}

/// Use a fresh fixture. The test creates `publication-evidence` in the store directory.
pub fn run_publication_fixture_checks(
    selected: rustaxa_config::SelectedProductionConfig,
    foreign: Option<rustaxa_config::SelectedProductionConfig>,
    secret: [u8; 32],
    vrf: [u8; 64],
    stop: u8,
) -> Result<String> {
    ensure!(stop <= 7, "PUBLICATION_TEST_STOP");
    let selected = Arc::new(selected);
    let config =
        rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected(&selected)?;
    let evidence = config.storage_path.join("publication-evidence");
    std::fs::create_dir(&evidence)?;
    let application = open(&selected, &vrf)?;
    let query = application.query_client();
    let PublicationCandidate {
        block,
        transactions,
        bad_order,
    } = candidate(&application, &selected, secret, 0, vrf, false)?;
    if stop == 0 {
        application
            .inner
            .application
            .integration_retain_finalization_candidate(&block)?;
    }
    let before = images(&application)?;
    save_image(&before.0, &evidence.join("before-primary.rlp"))?;
    save_image(&before.1, &evidence.join("before-concrete.rlp"))?;
    ensure!(
        application
            .prepare_verified_certified_transition(&bad_order, 1)
            .is_err(),
        "PUBLICATION_TEST_BAD_ORDER_ACCEPTED"
    );
    ensure!(
        images(&application)? == before,
        "PUBLICATION_TEST_REJECTED_ATTEMPT_WROTE"
    );
    assert_eq!(
        query.execution_metrics().unwrap().period_execution.count(),
        0
    );
    let stale = application.prepare_verified_certified_transition(&block, 1)?;
    let _ = application
        .network_client()
        .submit_transaction_from_native_state(transactions[0].clone())?;
    ensure!(
        application.publish_verified_transition(stale).is_err(),
        "PUBLICATION_TEST_STALE_ACCEPTED"
    );
    ensure!(
        images(&application)? == before,
        "PUBLICATION_TEST_STALE_ATTEMPT_WROTE"
    );
    if let Some(foreign) = foreign {
        let foreign = Arc::new(foreign);
        let other = open(&foreign, &vrf)?;
        let other_block = candidate(&other, &foreign, secret, 0, vrf, false)?.block;
        let other_before = images(&other)?;
        let misplaced = application.prepare_verified_certified_transition(&block, 1)?;
        ensure!(
            other.publish_verified_transition(misplaced).is_err(),
            "PUBLICATION_TEST_FOREIGN_ACCEPTED"
        );
        ensure!(
            images(&application)? == before && images(&other)? == other_before,
            "PUBLICATION_TEST_FOREIGN_ATTEMPT_WROTE"
        );
        let valid = other.prepare_verified_certified_transition(&other_block, 1)?;
        other.publish_verified_transition(valid)?;
        drop(other);
        let other = open(&foreign, &vrf)?;
        ensure!(
            other.query_client().final_chain_last_block_number()? == 1,
            "PUBLICATION_TEST_FOREIGN_CAP_CONSUMED_ON_REFUSAL"
        );
        drop(other);
    }
    let prepared = application.prepare_verified_certified_transition(&block, 1)?;
    let next = prepared.next_identity();
    let retained = application.network_client();
    let metrics = query.execution_metrics().unwrap();
    assert_eq!(
        metrics.period_execution.count(),
        if stop == 0 { 3 } else { 2 }
    );
    assert!(metrics.period_execution.sum_seconds() > 0.0);
    assert_eq!(metrics.storage_commit.count(), 1);
    assert_eq!(metrics.storage_failed, 1);
    let result = if stop == 0 {
        application.publish_verified_transition(prepared)
    } else {
        application.publish_transition_at(prepared, if stop >= 5 { 3 } else { stop })
    };
    if stop == 0 {
        ensure!(result? == next, "PUBLICATION_TEST_COMMIT_IDENTITY");
    } else {
        ensure!(result.is_err(), "PUBLICATION_TEST_FAULT_DID_NOT_STOP");
    }
    let published = query.execution_metrics().unwrap();
    assert_eq!(published.storage_commit.count(), 2);
    assert!(published.storage_commit.sum_seconds() > metrics.storage_commit.sum_seconds());
    assert_eq!(published.storage_committed, u64::from(stop == 0));
    assert_eq!(published.storage_failed, 1 + u64::from(stop != 0));
    assert_eq!(published.storage_stale, 0);
    drop(query);
    ensure!(
        retained
            .submit_transaction_from_native_state(transactions[0].clone())
            .is_err(),
        "PUBLICATION_TEST_RETIRED_CLIENT_WROTE"
    );
    ensure!(
        application
            .prepare_verified_certified_transition(&block, 1)
            .is_err(),
        "PUBLICATION_TEST_RETIRED_OWNER_EXECUTED"
    );
    drop(retained);
    drop(application);
    if stop >= 5 {
        corrupt_recovery_record(&config, stop, &evidence)?;
        let before = raw_images(&config)?;
        save_image(&before.0, &evidence.join("conflict-before-primary.rlp"))?;
        save_image(&before.1, &evidence.join("conflict-before-concrete.rlp"))?;
        let error = open(&selected, &vrf)
            .err()
            .context("PUBLICATION_TEST_CONFLICT_ACCEPTED")?;
        let expected = match stop {
            5 => "PRODUCTION_RECOVERY_REQUEST_PLAN_MISMATCH",
            6 => "PRODUCTION_RECOVERY_LEGACY_PUBLICATION_CONFLICT",
            _ => "PRODUCTION_STATUS_MISMATCH",
        };
        ensure!(
            error.to_string().contains(expected),
            "PUBLICATION_TEST_WRONG_LOCAL_FAILURE:{error:#}"
        );
        ensure!(
            error
                .downcast_ref::<ProductionCertificateProofError>()
                .is_none(),
            "PUBLICATION_TEST_LOCAL_FAILURE_CLASSIFIED_AS_INVALID_CERTIFICATE"
        );
        let after = raw_images(&config)?;
        ensure!(
            before.0.columns == after.0.columns && before.1.columns == after.1.columns,
            "PUBLICATION_TEST_CONFLICT_RECOVERY_WROTE"
        );
        save_image(&after.0, &evidence.join("conflict-after-primary.rlp"))?;
        save_image(&after.1, &evidence.join("conflict-after-concrete.rlp"))?;
        return Ok(format!(
            "CERTIFIED_PUBLICATION_RECOVERY_PASSED: stop={stop} local_conflict_refused_before_writes=true both_intents_and_committed_history_preserved=true no_Go_execution=true"
        ));
    }
    let expected_rollforward = if stop == 3 {
        let (primary, concrete) = raw_images(&config)?;
        let storage = Storage::open_existing(Config::new(config.storage_path.clone()))?;
        let intent = storage
            .pending_certified_intent()?
            .context("PUBLICATION_TEST_INTENT_MISSING")?;
        let expected = intent.integration_expected_primary_image(primary)?;
        save_image(&expected, &evidence.join("expected-primary.rlp"))?;
        save_image(&concrete, &evidence.join("expected-concrete.rlp"))?;
        Some((expected, concrete))
    } else {
        None
    };
    let application = open(&selected, &vrf)?;
    let recovered = images(&application)?;
    if let Some((primary, concrete)) = expected_rollforward {
        ensure!(
            recovered.0.columns == primary.columns && recovered.1.columns == concrete.columns,
            "PUBLICATION_TEST_ROLLFORWARD_NOT_COMPLETE_INTENDED_STATE"
        );
    }
    save_image(&recovered.0, &evidence.join("recovered-primary.rlp"))?;
    save_image(&recovered.1, &evidence.join("recovered-concrete.rlp"))?;
    let head = if matches!(stop, 1 | 2) { 0 } else { 1 };
    let metrics = application.query_client().execution_metrics().unwrap();
    assert_eq!(metrics.storage_recovery_restored_period, head);
    assert!(!metrics.storage_recovery_duration.is_zero());
    assert_eq!(metrics.period_execution.count(), 0);
    assert_eq!(metrics.storage_commit.count(), 0);
    assert_eq!(metrics.storage_committed, 0);
    assert_eq!(metrics.storage_failed, 0);
    assert_eq!(metrics.storage_stale, 0);
    ensure!(
        application.query_client().final_chain_last_block_number()? == head,
        "PUBLICATION_TEST_RECOVERY_HEAD"
    );
    if head == 0 {
        ensure!(
            recovered.0.columns == before.0.columns && recovered.1.columns == before.1.columns,
            "PUBLICATION_TEST_ABORT_CHANGED_COMMITTED_ROWS"
        );
        admit_certificate(&application, &selected, &block, vrf)?;
        let fresh = application.prepare_verified_certified_transition(&block, 1)?;
        application.publish_verified_transition(fresh)?;
        drop(application);
    } else {
        check_committed(&application, &transactions, 1)?;
        drop(application);
    }
    let application = open(&selected, &vrf)?;
    check_committed(&application, &transactions, 1)?;
    let stable = images(&application)?;
    drop(application);
    let application = open(&selected, &vrf)?;
    let reopened = images(&application)?;
    ensure!(
        reopened.0.columns == stable.0.columns && reopened.1.columns == stable.1.columns,
        "PUBLICATION_TEST_REOPEN_CHANGED_LOGICAL_STATE"
    );
    let history = application.query_client().final_chain_block_by_number(1)?;
    let second = candidate(&application, &selected, secret, 3, vrf, false)?;
    let bound = &application.inner.application;
    let (prepared, proof) = if stop == 0 {
        bound.integration_retain_finalization_candidate(&second.block)?;
        let generation = bound.with_transition_preparation(&second.block, |context, _, _| {
            Ok(context.request().context().facts().owner_generation)
        })?;
        let execute = || -> Result<_> {
            let Some(rustaxa_consensus::ProposalExecutionCheck::Checked(proof)) =
                ProductionExecutionState::Scheduler(&application)
                    .check_proposal_transactions(&second.block, generation)?
            else {
                bail!("PUBLICATION_TEST_PROPOSAL_EXECUTION_NOT_CHECKED");
            };
            Ok(proof)
        };
        use rustaxa_consensus::verified_votes::PbftVoteType::{Cert, Next, Propose, Soft};
        for (previous, vote, period, round, bytes) in [
            (Propose, Cert, 2, 1, second.block.as_slice()),
            (Propose, Soft, 2, 1, block.as_slice()),
            (Propose, Soft, 2, 2, second.block.as_slice()),
            (Propose, Next, 2, 1, second.block.as_slice()),
            (Cert, Next, 2, 1, second.block.as_slice()),
            (Soft, Next, 3, 1, second.block.as_slice()),
            (Soft, Next, 2, 2, second.block.as_slice()),
            (Soft, Next, 2, 1, block.as_slice()),
            (Soft, Cert, 3, 1, second.block.as_slice()),
            (Soft, Cert, 2, 2, second.block.as_slice()),
            (Soft, Cert, 2, 1, block.as_slice()),
        ] {
            let (proof, calls) =
                execute()?.integration_reuse_vote(previous, 1, vote, period, round, bytes)?;
            assert!(proof.is_none());
            assert_eq!(calls, 2);
        }
        let (next, calls) =
            execute()?.integration_reuse_vote(Soft, 1, Next, 2, 1, &second.block)?;
        assert_eq!(calls, 1);
        assert!(next.is_some());
        let (proposal, calls) =
            execute()?.integration_reuse_vote(Propose, 1, Soft, 2, 1, &second.block)?;
        assert_eq!(calls, 1);
        let proposal = proposal.context("matching soft vote must reuse proposal execution")?;
        let (proof, calls) = proposal.integration_reuse_vote(Soft, 1, Cert, 2, 1, &second.block)?;
        assert_eq!(calls, 1);
        let proof = proof.context("matching cert must reuse the soft vote execution")?;
        let prepared = prepare_scheduled(&application, &second.block)?;
        let unrelated = rustaxa_consensus::production_bootstrap::signed_fixture_transaction(
            &selected, secret, 6,
        )?;
        let admission = application
            .network_client()
            .submit_transaction_from_native_state(unrelated)?;
        ensure!(
            admission.accepted,
            "PUBLICATION_TEST_UNRELATED_TRANSACTION_REJECTED"
        );
        assert_eq!(
            bound.integration_check_proposal_vote(&proof, &second.block, 2)?,
            (true, true)
        );
        (prepared, Some(proof))
    } else {
        (
            application.prepare_verified_certified_transition(&second.block, 1)?,
            None,
        )
    };
    ensure!(
        prepared.next_identity().period.as_u64() == 2,
        "PUBLICATION_TEST_NONZERO_PREDECESSOR"
    );
    application.publish_verified_transition(prepared)?;
    if let Some(proof) = proof {
        assert_eq!(
            bound.integration_check_proposal_vote(&proof, &second.block, 2)?,
            (false, false)
        );
    }
    drop(application);
    let application = open(&selected, &vrf)?;
    check_committed(&application, &second.transactions, 2)?;
    ensure!(
        application.query_client().final_chain_block_by_number(1)? == history,
        "PUBLICATION_TEST_FINALIZED_HISTORY_CHANGED"
    );
    let final_images = images(&application)?;
    save_image(&final_images.0, &evidence.join("final-primary.rlp"))?;
    save_image(&final_images.1, &evidence.join("final-concrete.rlp"))?;
    Ok(format!(
        "CERTIFIED_PUBLICATION_RECOVERY_PASSED: stop={stop} normal_ingress=true rejected_and_stale_no_writes=true retired_clients_refused=true nonzero_existing_continuation=true height=2 prior_history_preserved=true complete_primary_columns={} complete_concrete_columns={} no_Go_execution=true",
        final_images.0.columns.len(),
        final_images.1.columns.len()
    ))
}

mod block_state_overlay;
