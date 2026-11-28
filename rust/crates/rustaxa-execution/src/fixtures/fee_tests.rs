//! Tests fee settlement in a detached execution probe.

use super::*;
use crate::period_kernel::settlement_delta;
use rustaxa_evm::{contracts::ExecutionBalance, journal::ExecutionJournal};
use rustaxa_types::concrete_state::ConcreteStorageKey;

#[allow(dead_code)]
#[path = "../../../rustaxa-evm/tests/support/mixed_genesis.rs"]
mod mixed_genesis;
#[path = "../../../rustaxa-storage/src/test_paths.rs"]
mod test_paths;

fn with_probe(test: impl FnOnce(&mut ConcreteExecutionProbe, [u8; 20])) {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/mixed_workload_local_observer.json"
    ))
    .unwrap();
    let directory = test_paths::new_path("probe-fee");
    std::fs::create_dir_all(&directory).unwrap();
    let (application, chain) =
        mixed_genesis::open_chain(&directory.join("application"), &fixture).unwrap();
    let owner =
        mixed_genesis::fresh_concrete(&directory.join("concrete"), &chain, &fixture).unwrap();
    let prior = owner.observation().unwrap().committed;
    let author: [u8; 20] = hex::decode(fixture["inputs"]["sender"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    drop(owner);
    drop(chain);
    drop(application);
    let mut probe =
        ConcreteExecutionProbe::open_read_only(directory.join("concrete"), prior, prior).unwrap();
    test(&mut probe, author);
    drop(probe);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn deleted_code_author_is_recreated_after_checkpoint_before_fee() {
    with_probe(|probe, author| {
        let key = ConcreteStorageKey([1; 32]);
        let mut journal = ExecutionJournal::new(probe.current_view().unwrap());
        journal.set_code(author, vec![0x60, 0, 0x50, 0]).unwrap();
        journal
            .set_ordinary_storage(author, key, BigUint::from(7_u8))
            .unwrap();
        let settled = journal.settle_transaction().unwrap();
        drop(journal);
        probe
            .prepare_observer_phase(settlement_delta(settled.writes))
            .unwrap();
        let mut journal = ExecutionJournal::new(probe.current_view().unwrap());
        journal.selfdestruct(author, [0x45; 20]).unwrap();
        let settled = journal.settle_transaction().unwrap();
        drop(journal);
        probe
            .prepare_observer_phase(settlement_delta(settled.writes))
            .unwrap();
        assert!(matches!(
            probe.current_view().unwrap().account(author).unwrap(),
            ConcreteRead::Tombstone | ConcreteRead::Absent
        ));
        apply_probe_transaction_fee(
            probe,
            author,
            &BigUint::from(3_u8),
            7,
            rustaxa_evm::profile::CorrectionStage::Historical,
        )
        .unwrap();
        let ConcreteRead::Present(account) = probe.current_view().unwrap().account(author).unwrap()
        else {
            panic!("fee must recreate author")
        };
        assert_eq!(account.account.balance.value(), &BigUint::from(21_u8));
        assert_eq!(account.account.nonce, FinalChainNonce::zero());
        assert_eq!(account.account.code_hash, None);
        assert_eq!(account.account.code_size, 0);
        assert_eq!(account.account.storage_root, None);
        let journal = ExecutionJournal::new(probe.current_view().unwrap());
        assert_eq!(
            journal.ordinary_storage(author, key).unwrap(),
            (BigUint::default(), BigUint::default())
        );
        drop(journal);
        apply_probe_transaction_fee(
            probe,
            author,
            &BigUint::from(3_u8),
            7,
            rustaxa_evm::profile::CorrectionStage::Historical,
        )
        .unwrap();
        let ConcreteRead::Present(account) = probe.current_view().unwrap().account(author).unwrap()
        else {
            panic!("second fee must retain author")
        };
        assert_eq!(account.account.balance.value(), &BigUint::from(42_u8));
    });
}

#[test]
fn empty_author_zero_fee_is_pruned_after_both_checkpoints() {
    with_probe(|probe, author| {
        let mut journal = ExecutionJournal::new(probe.current_view().unwrap());
        journal
            .set_balance(author, ExecutionBalance::default())
            .unwrap();
        journal.set_nonce(author, FinalChainNonce::zero()).unwrap();
        let settled = journal.settle_transaction().unwrap();
        drop(journal);
        probe
            .prepare_observer_phase(settlement_delta(settled.writes))
            .unwrap();
        apply_probe_transaction_fee(
            probe,
            author,
            &BigUint::default(),
            21_000,
            rustaxa_evm::profile::CorrectionStage::Historical,
        )
        .unwrap();
        assert!(matches!(
            probe.current_view().unwrap().account(author).unwrap(),
            ConcreteRead::Absent | ConcreteRead::Tombstone
        ));
    });
}
