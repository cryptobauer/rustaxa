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
    assert_eq!(
        plan.validate_predecessors(&storage)
            .unwrap_err()
            .to_string(),
        "CERTIFIED_PRIMARY_PREDECESSOR_CHANGED"
    );
    assert_eq!(
        plan.batch(&storage).err().unwrap().to_string(),
        "CERTIFIED_PRIMARY_PREDECESSOR_CHANGED"
    );
    assert_eq!(all_rows(&storage), before);
}

#[test]
fn later_primary_predecessor_is_checked_without_writes() {
    let storage = store();
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(&mut batch, Column::Status, b"a", b"first")
        .unwrap();
    storage
        .batch_put_raw(&mut batch, Column::Status, b"b", b"second")
        .unwrap();
    let plan = storage.prepare_certified_primary(&batch).unwrap();
    assert!(plan.validate_predecessors(&storage).is_ok());
    let mut changed = storage.create_write_batch();
    storage
        .batch_put_raw(&mut changed, Column::Status, b"b", b"other")
        .unwrap();
    storage.commit_write_batch_with_sync(changed, true).unwrap();
    let before = all_rows(&storage);
    assert_eq!(
        plan.validate_predecessors(&storage)
            .unwrap_err()
            .to_string(),
        "CERTIFIED_PRIMARY_PREDECESSOR_CHANGED"
    );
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

#[test]
fn primary_plan_charges_exact_encoded_size_before_copying_prior() {
    let storage = store();
    let key = b"edge";
    let column = Column::DefaultColumn;
    let mut deletion = storage.create_write_batch();
    storage
        .batch_delete_raw(&mut deletion, column, key)
        .unwrap();
    storage
        .batch_delete_raw(&mut deletion, column, b"before")
        .unwrap();
    let plan = CertifiedPrimaryPlan {
        rows: vec![
            Row {
                column,
                key: b"before".to_vec(),
                prior: Some(vec![0x01]),
                next: None,
            },
            Row {
                column,
                key: key.to_vec(),
                prior: Some(vec![0x42; MAX_BYTES / 2]),
                next: None,
            },
        ],
        reward_reset: None,
    };
    // Both lengths use the same RLP prefix widths at this boundary.
    let length = MAX_BYTES - (plan.encode().len() - MAX_BYTES / 2);
    drop(plan);
    for extra in [0, 1] {
        let mut batch = storage.create_write_batch();
        storage
            .batch_put_raw(&mut batch, column, b"before", &[0x01])
            .unwrap();
        storage
            .batch_put_raw(&mut batch, column, key, &vec![0x42; length + extra])
            .unwrap();
        storage.commit_write_batch_with_sync(batch, true).unwrap();
        let result = storage.prepare_certified_primary(&deletion);
        if extra == 0 {
            assert_eq!(result.unwrap().encode().len(), MAX_BYTES);
        } else {
            assert_eq!(
                result.err().unwrap().to_string(),
                "CERTIFIED_PRIMARY_PRIOR_VALUE_LIMIT"
            );
        }
        assert_eq!(
            storage.get_raw(column, key).unwrap().unwrap().len(),
            length + extra
        );
    }
}

#[test]
fn primary_size_matches_canonical_rows_at_prefix_boundaries() {
    let column = Column::DefaultColumn;
    assert_eq!(
        list(0),
        CertifiedPrimaryPlan {
            rows: Vec::new(),
            reward_reset: None,
        }
        .encode()
        .len()
    );
    for byte in [0x7f, 0x80] {
        let row = Row {
            column,
            key: vec![byte],
            prior: Some(vec![byte]),
            next: Some(vec![byte]),
        };
        let size = encoded_row_size(
            column.name(),
            &row.key,
            row.prior.as_deref(),
            row.next.as_deref(),
        );
        assert_eq!(
            list(size),
            CertifiedPrimaryPlan {
                rows: vec![row],
                reward_reset: None,
            }
            .encode()
            .len()
        );
    }
    let mut rows = Vec::new();
    let mut payload = 0;
    for size in [0, 1, 2, 54, 55, 56, 255, 256, 65535, 65536] {
        for (prior, next) in [
            (None, Some(vec![0x7f; size])),
            (Some(vec![0x80; size]), None),
            (Some(vec![0; size]), Some(vec![0xff; size])),
        ] {
            let key = vec![0x41; size];
            payload += encoded_row_size(column.name(), &key, prior.as_deref(), next.as_deref());
            rows.push(Row {
                column,
                key,
                prior,
                next,
            });
            let plan = CertifiedPrimaryPlan {
                rows,
                reward_reset: None,
            };
            assert_eq!(list(payload), plan.encode().len());
            rows = plan.rows;
        }
    }
}

#[test]
fn primary_codec_orders_by_column_name_then_exact_key() {
    let encode = |keys: &[(&str, &[u8])]| {
        let mut out = RlpStream::new_list(keys.len());
        for (name, key) in keys {
            out.begin_list(4)
                .append(name)
                .append(key)
                .begin_list(0)
                .begin_list(0);
        }
        out.out().to_vec()
    };
    let a = ("status", b"a".as_slice());
    let b = ("status", b"aa".as_slice());
    let c = ("transactions", b"a".as_slice());
    let ordered = encode(&[a, b, c]);
    assert_eq!(
        CertifiedPrimaryPlan::decode(&ordered).unwrap().encode(),
        ordered
    );
    for rows in [[a, a], [b, a], [c, b]] {
        assert!(
            matches!(CertifiedPrimaryPlan::decode(&encode(&rows)), Err(err) if err.to_string()=="CERTIFIED_PRIMARY_ORDER")
        );
    }
}
