//! Verifies execution accounting across the production publication and recovery paths.

use super::*;
use crate::production_owner::fixture_tests::fixture;
use rustaxa_types::transaction::{LegacyTransactionInput, LegacyTransactionSigner};
use rustaxa_types::validator_signals::execution::{
    FINALIZED_OUTCOMES, FINALIZED_OUTCOMES_PERIOD, Outcome,
};

#[test]
fn only_newly_durable_publications_score_user_execution() -> Result<()> {
    // Isolates assertions on process-wide counters from other publication tests.
    const CHILD_STOP: &str = "RUSTAXA_TEST_EXECUTION_OUTCOME_STOP";
    if let Ok(stop) = std::env::var(CHILD_STOP) {
        return check_publication(stop.parse()?);
    }
    for stop in [0, 3, 4] {
        let result = std::process::Command::new(std::env::current_exe()?)
            .arg("--exact")
            .arg(std::thread::current().name().unwrap())
            .env(CHILD_STOP, stop.to_string())
            .output()?;
        assert!(result.status.success(), "{result:?}");
    }
    Ok(())
}

fn check_publication(stop: u8) -> Result<()> {
    let root = tempfile::tempdir()?;
    let (selected, vrf) = fixture(root.path(), true)?;
    let selected = Arc::new(selected);
    let application = open(&selected, &vrf)?;
    let secret = [0x55; 32];
    let transfer =
        rustaxa_consensus::production_bootstrap::signed_fixture_transaction(&selected, secret, 0)?;
    let revert = LegacyTransactionSigner::new(&secret)?.sign(&LegacyTransactionInput {
        nonce: 1.into(),
        value: Default::default(),
        gas_price: selected.transaction_min_gas_price().max(1).into(),
        gas: 120_000,
        // PUSH1 0, PUSH1 0, REVERT.
        data: vec![0x60, 0, 0x60, 0, 0xfd],
        receiver: None,
        chain_id: selected.bootstrap().pbft_config.chain_id,
    })?;
    let candidate = candidate::candidate_with_transactions(
        &application,
        &selected,
        vrf,
        vec![transfer.clone(), revert],
    )?;

    let stale = application.prepare_verified_certified_transition(&candidate.block, 1)?;
    let _ = application
        .network_client()
        .submit_transaction_from_native_state(transfer)?;
    assert!(application.publish_verified_transition(stale).is_err());
    let count = |outcome| FINALIZED_OUTCOMES.get(outcome as usize);
    assert_eq!(count(Outcome::Success), 0);
    assert_eq!(count(Outcome::Revert), 0);
    assert_eq!(FINALIZED_OUTCOMES_PERIOD.get(0), None);

    let prepared = application.prepare_verified_certified_transition(&candidate.block, 1)?;
    assert_eq!(
        application.publish_transition_at(prepared, stop).is_ok(),
        stop == 0
    );
    let locally_durable = u64::from(stop != 3);
    assert_eq!(count(Outcome::Success), locally_durable);
    assert_eq!(count(Outcome::Revert), locally_durable);
    assert_eq!(count(Outcome::Unknown), 0);
    drop(application);

    let application = open(&selected, &vrf)?;
    let query = application.query_client();
    assert_eq!(query.final_chain_last_block_number()?, 1);
    let receipts = query.transaction_receipts_by_block_number(1)?;
    let statuses = receipts
        .iter()
        .filter(|receipt| !receipt.is_system)
        .map(|receipt| rlp::Rlp::new(&receipt.receipt_rlp).val_at::<u8>(0))
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(statuses, [1, 0]);
    assert_eq!(count(Outcome::Success), 1);
    assert_eq!(count(Outcome::Revert), locally_durable);
    assert_eq!(count(Outcome::Unknown), 1 - locally_durable);
    assert_eq!(FINALIZED_OUTCOMES_PERIOD.get(0), Some(1));
    drop(query);
    drop(application);

    let reopened = open(&selected, &vrf)?;
    assert_eq!(reopened.query_client().final_chain_last_block_number()?, 1);
    assert_eq!(count(Outcome::Success), 1);
    assert_eq!(count(Outcome::Revert), locally_durable);
    assert_eq!(count(Outcome::Unknown), 1 - locally_durable);
    Ok(())
}
