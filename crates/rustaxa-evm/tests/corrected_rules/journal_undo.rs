//! Corrected checkpoint undo and transaction-local lifetimes.

use super::*;

#[test]
fn corrected_undo_restores_presence_values_and_nested_commits() {
    let mut journal = ExecutionJournal::new_with_correction_stage(
        Reader::funded(),
        CorrectionStage::TransientRollback,
    );
    journal.set_transient_storage(PARENT, KEY, [1; 32]);
    let outer = journal.checkpoint();
    journal.set_transient_storage(PARENT, KEY, ZERO);
    let inner = journal.checkpoint();
    journal.set_transient_storage(PARENT, KEY, [2; 32]);
    journal.set_transient_storage(CHILD, KEY, ZERO);
    journal.set_transient_storage(CHILD, KEY, [3; 32]);
    journal.set_transient_storage(CHILD, KEY, [4; 32]);
    journal.commit_checkpoint(inner).unwrap();
    assert_eq!(journal.transient_storage(CHILD, KEY), [4; 32]);
    journal.revert_checkpoint(outer).unwrap();
    assert_eq!(journal.transient_storage(PARENT, KEY), [1; 32]);
    assert_eq!(journal.transient_storage(CHILD, KEY), ZERO);

    let outer = journal.checkpoint();
    journal.set_transient_storage(PARENT, KEY, [5; 32]);
    let inner = journal.checkpoint();
    journal.set_transient_storage(PARENT, KEY, ZERO);
    journal.revert_checkpoint(inner).unwrap();
    assert_eq!(journal.transient_storage(PARENT, KEY), [5; 32]);
    let sibling = journal.checkpoint();
    journal.set_transient_storage(CHILD, KEY, [6; 32]);
    journal.commit_checkpoint(sibling).unwrap();
    journal.commit_checkpoint(outer).unwrap();
    assert_eq!(journal.transient_storage(CHILD, KEY), [6; 32]);
    let settled = journal.settle_transaction().unwrap();
    assert!(settled.writes.accounts.is_empty());
    assert!(settled.writes.ordinary_storage.is_empty());
    assert!(settled.writes.raw_storage.is_empty());
    assert_eq!(journal.transient_storage(PARENT, KEY), ZERO);
    assert_eq!(journal.transient_storage(CHILD, KEY), ZERO);
    assert_eq!(
        journal.correction_stage(),
        CorrectionStage::TransientRollback
    );
}

#[test]
fn corrected_undo_keeps_raw_storage_and_log_refund_lifetimes_separate() {
    let mut journal = ExecutionJournal::new_with_correction_stage(
        Reader::funded(),
        CorrectionStage::TransientRollback,
    );
    let outer = journal.checkpoint();
    journal
        .set_ordinary_storage(SENDER, KEY, BigUint::from(7_u8))
        .unwrap();
    journal
        .set_raw_storage(
            SENDER,
            KEY,
            NativeRawOperation::Put(NativeRawValue::new(vec![8]).unwrap()),
        )
        .unwrap();
    journal.set_transient_storage(SENDER, KEY, [9; 32]);
    journal.push_log(ExecutionLog {
        address: SENDER,
        topics: vec![],
        data: vec![1],
    });
    journal.add_refund(12).unwrap();
    journal.revert_checkpoint(outer).unwrap();
    assert_eq!(journal.transient_storage(SENDER, KEY), ZERO);
    assert_eq!(
        journal.raw_storage(SENDER, KEY).unwrap(),
        ConcreteRead::Present(vec![8])
    );
    assert!(journal.logs().is_empty());
    assert_eq!(journal.refund(), 0);
    let writes = journal.settle_transaction().unwrap().writes;
    assert_eq!(writes.ordinary_storage.len(), 1);
    assert_eq!(writes.ordinary_storage[0].value, BigUint::default());
    assert_eq!(writes.raw_storage.len(), 1);
}
