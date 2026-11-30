use super::*;
use crate::Config;
fn store() -> Storage {
    let path = crate::test_paths::new_path("certified-primary");
    let mut config = Config::new(path);
    config.db_write_buffer_size = 2 * 1024 * 1024;
    config.max_total_wal_size = 64 * 1024 * 1024;
    Storage::new(config).unwrap()
}
type Rows = Vec<(Vec<u8>, Vec<u8>)>;
fn all_rows(storage: &Storage) -> Vec<(&'static str, Rows)> {
    Column::all()
        .iter()
        .map(|c| {
            (
                c.name(),
                storage
                    .iter(*c)
                    .map(|r| r.map(|(k, v)| (k.into_vec(), v.into_vec())))
                    .collect::<Result<Vec<_>>>()
                    .unwrap(),
            )
        })
        .collect()
}

#[test]
fn certified_reward_reset_requires_exact_cursor_bundle_and_deletions() {
    let storage = Arc::new(store());
    let owner = storage.claim_application_owner().unwrap();
    let hash = ethereum_types::H256::repeat_byte(7);
    storage
        .pbft()
        .write_extra_reward_vote(hash, b"vote")
        .unwrap();
    let before = all_rows(&storage);
    let scope = owner.try_read(std::time::Duration::from_secs(1)).unwrap();
    let cursor = StoredFinalizedRewardVoteCursor {
        period: 3,
        round: 1,
        step: 3,
        block_hash: ethereum_types::H256::repeat_byte(9),
        votes_bundle_rlp: vec![0xc1, 0x07],
    };
    let mut batch = storage.create_write_batch();
    storage
        .pbft()
        .write_finalized_reward_vote_cursor_in_batch(&mut batch, cursor.clone())
        .unwrap();
    storage
        .pbft()
        .replace_cert_votes_in_batch(&mut batch, &cursor.votes_bundle_rlp)
        .unwrap();
    assert!(
        owner
            .prepare_certified_primary_with_reward_reset(&scope, &batch, cursor.clone())
            .is_err()
    );
    storage
        .batch_delete_raw(&mut batch, Column::ExtraRewardVotes, hash.as_bytes())
        .unwrap();
    assert!(
        owner
            .prepare_certified_primary_with_reward_reset(&scope, &batch, cursor.clone())
            .unwrap()
            .reward_reset
            .is_some()
    );
    let mut wrong = cursor;
    wrong.round += 1;
    assert!(
        owner
            .prepare_certified_primary_with_reward_reset(&scope, &batch, wrong)
            .is_err()
    );
    assert_eq!(all_rows(&storage), before);
    assert_eq!(storage.extra_reward_votes_reset_generation(), 0);
}

#[test]
fn primary_recovery_preserves_last_write_and_empty_values() {
    let storage = store();
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(&mut batch, Column::Status, b"a", b"first")
        .unwrap();
    storage
        .batch_delete_raw(&mut batch, Column::Status, b"a")
        .unwrap();
    storage
        .batch_put_raw(&mut batch, Column::Status, b"a", b"")
        .unwrap();
    storage
        .batch_put_raw(&mut batch, Column::Status, b"b", b"removed")
        .unwrap();
    storage
        .batch_delete_raw(&mut batch, Column::Status, b"b")
        .unwrap();
    let before = all_rows(&storage);
    let original = storage.prepare_certified_primary(&batch).unwrap();
    let recovered = CertifiedPrimaryPlan::decode(&original.encode()).unwrap();
    assert_eq!(all_rows(&storage), before);
    storage
        .commit_write_batch_with_sync(recovered.batch(&storage).unwrap(), true)
        .unwrap();
    assert_eq!(
        storage.get_raw(Column::Status, b"a").unwrap(),
        Some(Vec::new())
    );
    assert_eq!(storage.get_raw(Column::Status, b"b").unwrap(), None);
}
#[test]
fn changed_primary_predecessor_refuses_without_writes() {
    let storage = store();
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(&mut batch, Column::Status, b"key", b"next")
        .unwrap();
    let plan = storage.prepare_certified_primary(&batch).unwrap();
    let mut changed = storage.create_write_batch();
    storage
        .batch_put_raw(&mut changed, Column::Status, b"key", b"other")
        .unwrap();
    storage.commit_write_batch_with_sync(changed, true).unwrap();
    let before = all_rows(&storage);
    assert!(plan.batch(&storage).is_err());
    assert_eq!(all_rows(&storage), before);
}
#[test]
fn reserved_intent_is_not_an_ordinary_primary_row() {
    let storage = store();
    let before = all_rows(&storage);
    let mut batch = storage.create_write_batch();
    storage
        .batch_delete_raw(&mut batch, Column::Status, PBFT_CERTIFIED_INTENT_KEY)
        .unwrap();
    assert!(storage.prepare_certified_primary(&batch).is_err());
    assert_eq!(all_rows(&storage), before);
}
#[test]
fn range_deletion_cannot_enter_the_recovery_codec() {
    let storage = store();
    let before = all_rows(&storage);
    let mut batch = storage.create_write_batch();
    storage
        .batch_delete_range_raw(&mut batch, Column::Transactions, b"a", b"z")
        .unwrap();
    assert!(storage.prepare_certified_primary(&batch).is_err());
    assert_eq!(all_rows(&storage), before);
}
#[test]
fn oversized_prior_value_is_refused_before_retention() {
    let storage = store();
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut batch,
            Column::DefaultColumn,
            b"large",
            &vec![0x42; MAX_BYTES + 1],
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, true).unwrap();
    let mut next = storage.create_write_batch();
    storage
        .batch_delete_raw(&mut next, Column::DefaultColumn, b"large")
        .unwrap();
    let error = storage
        .prepare_certified_primary(&next)
        .err()
        .expect("oversized prior must fail");
    assert!(
        error
            .to_string()
            .contains("CERTIFIED_PRIMARY_PRIOR_VALUE_LIMIT")
    );
    let prior = crate::db::DbReader::get(&storage, Column::DefaultColumn, b"large")
        .unwrap()
        .unwrap();
    assert_eq!(prior.as_ref().len(), MAX_BYTES + 1);
}

#[test]
fn decoded_numeric_primary_keys_require_eight_bytes() {
    let mut encoded = RlpStream::new_list(1);
    encoded
        .begin_list(4)
        .append(&Column::PeriodData.name())
        .append(&[1u8].as_slice())
        .begin_list(0)
        .begin_list(0);
    assert!(CertifiedPrimaryPlan::decode(&encoded.out()).is_err());
}
