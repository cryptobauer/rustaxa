use super::*;
use crate::test_backend::MemoryStore;

#[test]
fn test_genesis_hash_bytes() {
    let db = Arc::new(MemoryStore::default());
    let repo = MetadataRepository::new(db.clone());
    let genesis = vec![0xAB; 32];

    assert_eq!(repo.genesis_hash().unwrap(), None);
    db.seed(Column::Genesis, &SINGLE_VALUE_KEY, &genesis);
    assert_eq!(repo.genesis_hash().unwrap(), Some(genesis));
}

#[test]
fn test_last_sortition_params_changes_rlp_order_and_limit() {
    let db = Arc::new(MemoryStore::default());
    let repo = MetadataRepository::new(db.clone());

    db.seed(Column::SortitionParamsChange, &1u64.to_le_bytes(), &[0xA1]);
    db.seed(Column::SortitionParamsChange, &3u64.to_le_bytes(), &[0xA3]);
    db.seed(Column::SortitionParamsChange, &5u64.to_le_bytes(), &[0xA5]);

    assert_eq!(
        repo.last_sortition_params_changes_rlp(2).unwrap(),
        vec![vec![0xA3], vec![0xA5]]
    );
    assert!(
        repo.last_sortition_params_changes_rlp(0)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn test_params_change_for_period_rlp() {
    let db = Arc::new(MemoryStore::default());
    let repo = MetadataRepository::new(db.clone());

    db.seed(Column::SortitionParamsChange, &2u64.to_le_bytes(), &[0xB2]);
    db.seed(Column::SortitionParamsChange, &4u64.to_le_bytes(), &[0xB4]);

    assert_eq!(repo.params_change_for_period_rlp(1).unwrap(), None);
    assert_eq!(
        repo.params_change_for_period_rlp(2).unwrap(),
        Some(vec![0xB2])
    );
    assert_eq!(
        repo.params_change_for_period_rlp(3).unwrap(),
        Some(vec![0xB2])
    );
    assert_eq!(
        repo.params_change_for_period_rlp(4).unwrap(),
        Some(vec![0xB4])
    );
    assert_eq!(
        repo.params_change_for_period_rlp(7).unwrap(),
        Some(vec![0xB4])
    );
}

#[test]
fn test_status_field() {
    let db = Arc::new(MemoryStore::default());
    let repo = MetadataRepository::new(db.clone());

    assert_eq!(repo.status_field(1).unwrap(), 0);
    db.seed(Column::Status, &[1], &42u64.to_le_bytes());
    assert_eq!(repo.status_field(1).unwrap(), 42);
}

#[test]
fn test_period_lambda() {
    let db = Arc::new(MemoryStore::default());
    let repo = MetadataRepository::new(db.clone());

    db.seed(
        Column::PeriodLambda,
        &2u64.to_le_bytes(),
        &11u32.to_le_bytes(),
    );
    db.seed(
        Column::PeriodLambda,
        &5u64.to_le_bytes(),
        &22u32.to_le_bytes(),
    );

    assert_eq!(repo.period_lambda(2, false).unwrap(), Some(11));
    assert_eq!(repo.period_lambda(3, false).unwrap(), None);

    assert_eq!(repo.period_lambda(1, true).unwrap(), None);
    assert_eq!(repo.period_lambda(2, true).unwrap(), Some(11));
    assert_eq!(repo.period_lambda(4, true).unwrap(), Some(11));
    assert_eq!(repo.period_lambda(5, true).unwrap(), Some(22));
    assert_eq!(repo.period_lambda(9, true).unwrap(), Some(22));
}

#[test]
fn test_rounds_count_dynamic_lambda() {
    let db = Arc::new(MemoryStore::default());
    let repo = MetadataRepository::new(db.clone());

    assert_eq!(repo.rounds_count_dynamic_lambda().unwrap(), 0);
    db.seed(
        Column::RoundsCountDynamicLambda,
        &SINGLE_VALUE_KEY,
        &9u32.to_le_bytes(),
    );
    assert_eq!(repo.rounds_count_dynamic_lambda().unwrap(), 9);
}

#[test]
fn test_block_rewards_stats_rlp() {
    let db = Arc::new(MemoryStore::default());
    let repo = MetadataRepository::new(db.clone());

    db.seed(Column::BlockRewardsStats, &3u64.to_le_bytes(), &[0xC3]);
    db.seed(Column::BlockRewardsStats, &7u64.to_le_bytes(), &[0xC7]);

    assert_eq!(
        repo.block_rewards_stats_rlp().unwrap(),
        vec![(3u64, vec![0xC3]), (7u64, vec![0xC7])]
    );
}

#[test]
fn test_metadata_batch_writers_commit_legacy_rows() {
    let db = Arc::new(MemoryStore::default());
    let repo = MetadataRepository::new(db.clone());
    let mut batch = db.create_batch();

    repo.write_status_field_in_batch(&mut batch, 2, 11).unwrap();
    repo.write_sortition_params_change_in_batch(&mut batch, 3, &[0xA3])
        .unwrap();
    repo.write_period_lambda_in_batch(&mut batch, 5, 42)
        .unwrap();
    repo.write_rounds_count_dynamic_lambda_in_batch(&mut batch, 9)
        .unwrap();
    repo.write_block_rewards_stats_in_batch(&mut batch, 7, &[0xC7])
        .unwrap();

    db.commit_batch(batch).unwrap();

    assert_eq!(repo.status_field(2).unwrap(), 11);
    assert_eq!(
        repo.params_change_for_period_rlp(3).unwrap(),
        Some(vec![0xA3])
    );
    assert_eq!(repo.period_lambda(5, false).unwrap(), Some(42));
    assert_eq!(repo.rounds_count_dynamic_lambda().unwrap(), 9);
    assert_eq!(
        repo.block_rewards_stats_rlp().unwrap(),
        vec![(7u64, vec![0xC7])]
    );
}
