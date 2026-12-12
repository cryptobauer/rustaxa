//! Checks that duplicate proposals keep their original bytes and validity.

use super::*;
use rustaxa_storage::{Config, Storage};
use std::sync::Arc;

fn hash(v: u64) -> H256 {
    H256::from_low_u64_be(v)
}

fn rlp(bytes: &[u8]) -> Vec<u8> {
    bytes.to_vec()
}

fn push(blocks: &mut ProposedBlocks, period: u64, block_hash: H256, payload: Vec<u8>) -> bool {
    blocks.push(period, block_hash, hash(period + 100), payload)
}

fn temp_storage(name: &str) -> Storage {
    let dir = crate::test_paths::new_path(name);
    Storage::new(Config::new(dir)).unwrap()
}

fn build_signed_pbft_block_rlp(period: u64, timestamp: u64) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(8);
    stream.append(&H256::from_low_u64_be(period));
    stream.append(&H256::from_low_u64_be(period + 1));
    stream.append(&H256::from_low_u64_be(period + 2));
    stream.append(&H256::from_low_u64_be(period + 3));
    stream.append(&period);
    stream.append(&timestamp);
    stream.append(&H256::from_low_u64_be(period + 4));
    stream.append(&vec![0u8; 65]);
    stream.out().to_vec()
}

fn proposed_link_and_hash(period: u64, timestamp: u64) -> (Vec<u8>, PbftBlockLink) {
    let rlp = build_signed_pbft_block_rlp(period, timestamp);
    let link =
        PbftBlockLink::try_from(SignedPbftBlockRlp::new(&rlp)).expect("decode should succeed");
    (rlp, link)
}

#[test]
fn push_tracks_membership_and_payload_without_overwriting_existing_entry() {
    let mut blocks = ProposedBlocks::new();

    assert!(push(&mut blocks, 2, hash(10), rlp(&[0xAA])));
    assert!(!push(&mut blocks, 2, hash(10), rlp(&[0xBB])));
    assert!(blocks.contains(2, hash(10)));
    assert!(!blocks.contains(2, hash(11)));

    let entry = blocks.get(2, hash(10)).unwrap();
    assert_eq!(entry.period, 2);
    assert_eq!(entry.block_hash, hash(10));
    assert_eq!(entry.pivot_hash, hash(102));
    assert_eq!(entry.block_rlp, rlp(&[0xAA]));
    assert!(!entry.is_valid);

    let metadata = blocks.metadata(2, hash(10)).unwrap();
    assert_eq!(metadata.period, 2);
    assert_eq!(metadata.block_hash, hash(10));
    assert_eq!(metadata.pivot_hash, hash(102));
    assert!(!metadata.is_valid);
}

#[test]
fn mark_valid_updates_existing_entry_and_rejects_missing_entry() {
    let mut blocks = ProposedBlocks::new();

    assert!(push(&mut blocks, 3, hash(30), rlp(&[0xC0])));
    blocks.mark_valid(3, hash(30)).unwrap();
    assert!(blocks.get(3, hash(30)).unwrap().is_valid);
    assert!(blocks.metadata(3, hash(30)).unwrap().is_valid);

    let err = blocks.mark_valid(3, hash(31)).unwrap_err().to_string();
    assert!(err.contains("missing proposed PBFT block"));
}

#[test]
fn cleanup_removes_only_periods_lower_than_current_period() {
    let mut blocks = ProposedBlocks::new();
    push(&mut blocks, 1, hash(11), rlp(&[0x11]));
    push(&mut blocks, 2, hash(22), rlp(&[0x22]));
    push(&mut blocks, 3, hash(33), rlp(&[0x33]));

    let removed = blocks.cleanup_before(3);
    assert_eq!(removed.len(), 2);
    assert_eq!(removed[0].period, 1);
    assert_eq!(removed[0].block_hashes, vec![hash(11)]);
    assert_eq!(removed[1].period, 2);
    assert_eq!(removed[1].block_hashes, vec![hash(22)]);
    assert!(!blocks.contains(1, hash(11)));
    assert!(blocks.contains(3, hash(33)));
}

#[test]
fn snapshot_and_entries_preserve_payload_and_validation_state() {
    let mut blocks = ProposedBlocks::new();
    push(&mut blocks, 1, hash(1), rlp(&[0xA1]));
    push(&mut blocks, 1, hash(2), rlp(&[0xA2]));
    push(&mut blocks, 2, hash(3), rlp(&[0xB3]));
    blocks.mark_valid(1, hash(2)).unwrap();

    let periods = blocks.snapshot();
    assert_eq!(periods.len(), 2);
    assert_eq!(periods[0].period, 1);
    assert_eq!(periods[0].blocks.len(), 2);
    assert_eq!(periods[1].period, 2);
    assert_eq!(periods[1].blocks.len(), 1);

    let entries = blocks.snapshot_entries();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].block_hash, hash(1));
    assert!(!entries[0].is_valid);
    assert_eq!(entries[1].block_hash, hash(2));
    assert!(entries[1].is_valid);
    assert_eq!(entries[2].block_hash, hash(3));
    assert_eq!(entries[2].pivot_hash, hash(102));
    assert_eq!(entries[2].block_rlp, rlp(&[0xB3]));
}

#[test]
fn restore_proposed_blocks_from_storage_decodes_and_validates_keys() {
    let storage = temp_storage("rustaxa_consensus_proposed_blocks_restore");
    let (rlp_0, link_0) = proposed_link_and_hash(9, 12_345);
    let (rlp_1, link_1) = proposed_link_and_hash(10, 12_346);

    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut batch,
            Column::ProposedPbftBlocks,
            link_0.block_hash.as_bytes(),
            &rlp_0,
        )
        .unwrap();
    storage
        .batch_put_raw(
            &mut batch,
            Column::ProposedPbftBlocks,
            link_1.block_hash.as_bytes(),
            &rlp_1,
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();

    let restored = restore_proposed_blocks_from_storage(&storage).unwrap();

    assert_eq!(
        restored,
        vec![
            ProposedBlockStorageEntry {
                period: link_0.period,
                block_hash: link_0.block_hash,
                pivot_hash: link_0.pivot_dag_block_hash,
                block_rlp: rlp_0,
            },
            ProposedBlockStorageEntry {
                period: link_1.period,
                block_hash: link_1.block_hash,
                pivot_hash: link_1.pivot_dag_block_hash,
                block_rlp: rlp_1,
            },
        ]
    );
}

#[test]
fn restore_proposed_blocks_from_storage_rejects_hash_mismatched_key() {
    let storage = temp_storage("rustaxa_consensus_proposed_blocks_restore_bad_key");
    let (rlp, link) = proposed_link_and_hash(11, 43_001);
    let wrong_hash = H256::from_low_u64_be(999);
    assert_ne!(wrong_hash, link.block_hash);

    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut batch,
            Column::ProposedPbftBlocks,
            wrong_hash.as_bytes(),
            &rlp,
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();

    let err = restore_proposed_blocks_from_storage(&storage)
        .unwrap_err()
        .to_string();

    assert!(err.contains("PROPOSED_BLOCKS_RESTORE_HASH_MISMATCH"));
}

#[test]
fn save_proposed_block_storage_validates_sidecar_facts_before_write() {
    let storage = temp_storage("rustaxa_consensus_proposed_blocks_save");
    let (rlp, link) = proposed_link_and_hash(9, 12_345);

    let saved = save_proposed_block_storage(
        &storage,
        link.period,
        link.block_hash,
        link.pivot_dag_block_hash,
        &rlp,
    )
    .unwrap();
    let period_mismatch = save_proposed_block_storage(
        &storage,
        link.period + 1,
        link.block_hash,
        link.pivot_dag_block_hash,
        &rlp,
    )
    .unwrap_err()
    .to_string();
    let hash_mismatch = save_proposed_block_storage(
        &storage,
        link.period,
        hash(999),
        link.pivot_dag_block_hash,
        &rlp,
    )
    .unwrap_err()
    .to_string();
    let pivot_mismatch =
        save_proposed_block_storage(&storage, link.period, link.block_hash, hash(998), &rlp)
            .unwrap_err()
            .to_string();

    assert_eq!(saved.period, link.period);
    assert_eq!(saved.block_hash, link.block_hash);
    assert_eq!(saved.pivot_hash, link.pivot_dag_block_hash);
    assert_eq!(saved.block_rlp, rlp);
    assert_eq!(
        storage
            .pbft()
            .proposed_rlp()
            .unwrap()
            .into_iter()
            .next()
            .unwrap(),
        rlp
    );
    assert!(period_mismatch.contains("PROPOSED_BLOCKS_SAVE_PERIOD_MISMATCH"));
    assert!(hash_mismatch.contains("PROPOSED_BLOCKS_SAVE_HASH_MISMATCH"));
    assert!(pivot_mismatch.contains("PROPOSED_BLOCKS_SAVE_PIVOT_MISMATCH"));
}

#[test]
fn cleanup_proposed_blocks_storage_deletes_candidates_only_after_commit() {
    let storage = temp_storage("rustaxa_consensus_proposed_blocks_cleanup");
    let (old_rlp, old_link) = proposed_link_and_hash(1, 42_001);
    let (new_rlp, new_link) = proposed_link_and_hash(3, 42_002);

    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut batch,
            Column::ProposedPbftBlocks,
            old_link.block_hash.as_bytes(),
            &old_rlp,
        )
        .unwrap();
    storage
        .batch_put_raw(
            &mut batch,
            Column::ProposedPbftBlocks,
            new_link.block_hash.as_bytes(),
            &new_rlp,
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();

    cleanup_proposed_blocks_storage(
        &storage,
        &[ProposedBlockPeriodHashes {
            period: old_link.period,
            block_hashes: vec![old_link.block_hash],
        }],
    )
    .unwrap();

    assert!(
        storage
            .get_raw(Column::ProposedPbftBlocks, old_link.block_hash.as_bytes())
            .unwrap()
            .is_none()
    );
    assert_eq!(
        storage
            .get_raw(Column::ProposedPbftBlocks, new_link.block_hash.as_bytes())
            .unwrap(),
        Some(new_rlp)
    );
    cleanup_proposed_blocks_storage(&storage, &[]).unwrap();
}

#[test]
fn service_restores_and_publishes_storage_backed_state_without_cxx() {
    let storage = Arc::new(temp_storage(
        "rustaxa_consensus_proposed_blocks_service_restore",
    ));
    let (restored_rlp, restored_link) = proposed_link_and_hash(8, 51_001);
    save_proposed_block_storage(
        storage.as_ref(),
        restored_link.period,
        restored_link.block_hash,
        restored_link.pivot_dag_block_hash,
        &restored_rlp,
    )
    .unwrap();

    let service = ProposedBlocksService::restore(storage.clone()).unwrap();
    assert!(service.contains(restored_link.period, restored_link.block_hash));

    let (live_rlp, live_link) = proposed_link_and_hash(9, 51_002);
    assert!(
        service
            .push_with_storage(
                live_link.period,
                live_link.block_hash,
                live_link.pivot_dag_block_hash,
                live_rlp.clone(),
            )
            .unwrap()
    );
    storage
        .pbft()
        .remove_proposed(live_link.block_hash)
        .unwrap();
    assert!(
        storage
            .get_raw(Column::ProposedPbftBlocks, live_link.block_hash.as_bytes())
            .unwrap()
            .is_none()
    );
    assert!(
        !service
            .push_with_storage(
                live_link.period,
                live_link.block_hash,
                live_link.pivot_dag_block_hash,
                live_rlp.clone(),
            )
            .unwrap()
    );
    assert_eq!(
        storage
            .get_raw(Column::ProposedPbftBlocks, live_link.block_hash.as_bytes())
            .unwrap(),
        Some(live_rlp.clone())
    );
    service
        .mark_valid(live_link.period, live_link.block_hash)
        .unwrap();

    let entry = service.get(live_link.period, live_link.block_hash).unwrap();
    assert_eq!(entry.block_rlp, live_rlp);
    assert!(entry.is_valid);
    assert_eq!(service.snapshot_entries().len(), 2);
}

#[test]
fn service_rejects_invalid_input_and_cleans_storage_before_memory() {
    let storage = Arc::new(temp_storage(
        "rustaxa_consensus_proposed_blocks_service_cleanup",
    ));
    let service = ProposedBlocksService::restore(storage.clone()).unwrap();
    let (old_rlp, old_link) = proposed_link_and_hash(2, 52_001);
    let (kept_rlp, kept_link) = proposed_link_and_hash(4, 52_002);

    let error = service
        .push_with_storage(
            old_link.period,
            old_link.block_hash,
            hash(999),
            old_rlp.clone(),
        )
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("PROPOSED_BLOCKS_SAVE_PIVOT_MISMATCH")
    );
    assert!(!service.contains(old_link.period, old_link.block_hash));
    assert!(storage.pbft().proposed_rlp().unwrap().is_empty());

    service
        .push_with_storage(
            old_link.period,
            old_link.block_hash,
            old_link.pivot_dag_block_hash,
            old_rlp,
        )
        .unwrap();
    service
        .push_with_storage(
            kept_link.period,
            kept_link.block_hash,
            kept_link.pivot_dag_block_hash,
            kept_rlp,
        )
        .unwrap();

    let removed = service.cleanup_with_storage(4).unwrap();
    assert_eq!(
        removed,
        vec![ProposedBlockPeriodHashes {
            period: old_link.period,
            block_hashes: vec![old_link.block_hash],
        }]
    );
    assert!(!service.contains(old_link.period, old_link.block_hash));
    assert!(service.contains(kept_link.period, kept_link.block_hash));
    assert!(
        storage
            .get_raw(Column::ProposedPbftBlocks, old_link.block_hash.as_bytes())
            .unwrap()
            .is_none()
    );
    assert!(
        storage
            .get_raw(Column::ProposedPbftBlocks, kept_link.block_hash.as_bytes())
            .unwrap()
            .is_some()
    );
}
