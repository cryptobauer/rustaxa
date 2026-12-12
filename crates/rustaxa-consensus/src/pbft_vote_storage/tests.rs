//! Checks that local votes and their progress rows commit together.

use super::*;
use rustaxa_storage::{Column, Config};

fn temp_storage(name: &str) -> Storage {
    let dir = crate::test_paths::new_path(name);
    Storage::new(Config::new(dir)).unwrap()
}

#[test]
fn progress_persistence_groups_reward_and_two_t_plus_one_writes() {
    let storage = temp_storage("rustaxa_consensus_pbft_vote_progress");
    let reward_hash = H256::from([0x44; 32]);
    let result = persist_pbft_vote_progress(
        &storage,
        PbftVoteProgressPersistenceWrite {
            extra_reward_vote: Some(PbftVoteStorageRecord {
                hash: reward_hash,
                vote_rlp: vec![0x71],
            }),
            two_t_plus_one_bundle: Some(PbftTwoTPlusOneVoteBundle {
                kind: 0,
                period: 10,
                round: 2,
                step: 3,
                block_hash: H256::from([0x55; 32]),
                votes_bundle_rlp: vec![0xC2, 0x01, 0x02],
            }),
        },
    )
    .unwrap();

    assert_eq!(result.status, PbftVotePersistenceStatus::Applied);
    assert_eq!(result.applied_writes, 2);
    let persisted = storage
        .get_raw(Column::ExtraRewardVotes, reward_hash.as_bytes())
        .unwrap()
        .unwrap();
    assert_eq!(persisted.as_slice(), &[0x71]);
}

#[test]
fn progress_persistence_rejects_invalid_bundle_kind_without_commit() {
    let storage = temp_storage("rustaxa_consensus_pbft_vote_progress_reject");
    let result = persist_pbft_vote_progress(
        &storage,
        PbftVoteProgressPersistenceWrite {
            extra_reward_vote: None,
            two_t_plus_one_bundle: Some(PbftTwoTPlusOneVoteBundle {
                kind: 99,
                period: 0,
                round: 0,
                step: 0,
                block_hash: H256::zero(),
                votes_bundle_rlp: vec![0xC1, 0x01],
            }),
        },
    )
    .unwrap();

    assert_eq!(result.status, PbftVotePersistenceStatus::Rejected);
    assert_eq!(
        result.error_code,
        "PBFT_VOTE_PERSIST_INVALID_TWO_T_PLUS_ONE_KIND"
    );
    assert!(
        storage
            .pbft()
            .all_two_t_plus_one_votes_rlp()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn local_vote_admission_commits_own_and_progress_rows_together() {
    let storage = temp_storage("rustaxa_consensus_pbft_local_vote_atomic");
    let own_hash = H256::from([0x61; 32]);
    let reward_hash = H256::from([0x62; 32]);
    let result = persist_local_vote_admission(
        &storage,
        PbftLocalVotePersistenceWrite {
            own_vote: PbftVoteStorageRecord {
                hash: own_hash,
                vote_rlp: vec![0x71],
            },
            progress: PbftVoteProgressPersistenceWrite {
                extra_reward_vote: Some(PbftVoteStorageRecord {
                    hash: reward_hash,
                    vote_rlp: vec![0x72],
                }),
                two_t_plus_one_bundle: None,
            },
        },
    )
    .unwrap();

    assert_eq!(result.status, PbftVotePersistenceStatus::Applied);
    assert_eq!(result.applied_writes, 2);
    assert_eq!(
        storage.pbft().own_verified_votes_rlp().unwrap(),
        vec![vec![0x71]]
    );
    assert_eq!(
        storage
            .get_raw(Column::ExtraRewardVotes, reward_hash.as_bytes())
            .unwrap()
            .unwrap()
            .as_slice(),
        &[0x72]
    );
}

#[test]
fn local_vote_admission_rejection_publishes_neither_family() {
    let storage = temp_storage("rustaxa_consensus_pbft_local_vote_reject");
    let own_hash = H256::from([0x63; 32]);
    let result = persist_local_vote_admission(
        &storage,
        PbftLocalVotePersistenceWrite {
            own_vote: PbftVoteStorageRecord {
                hash: own_hash,
                vote_rlp: vec![0x73],
            },
            progress: PbftVoteProgressPersistenceWrite {
                extra_reward_vote: None,
                two_t_plus_one_bundle: Some(PbftTwoTPlusOneVoteBundle {
                    kind: 99,
                    period: 0,
                    round: 0,
                    step: 0,
                    block_hash: H256::zero(),
                    votes_bundle_rlp: vec![0xC1, 0x01],
                }),
            },
        },
    )
    .unwrap();

    assert_eq!(result.status, PbftVotePersistenceStatus::Rejected);
    assert!(storage.pbft().own_verified_votes_rlp().unwrap().is_empty());
    assert!(
        storage
            .pbft()
            .all_two_t_plus_one_votes_rlp()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn clear_own_verified_votes_commits_deletes() {
    let storage = temp_storage("rustaxa_consensus_pbft_vote_clear_own");
    let own_hash = H256::from([0x66; 32]);
    storage
        .pbft()
        .write_own_verified_vote(own_hash, &[0x72])
        .unwrap();

    let result = clear_own_verified_votes(&storage).unwrap();

    assert_eq!(result.status, PbftVotePersistenceStatus::Applied);
    assert_eq!(result.applied_writes, 1);
    assert!(storage.pbft().own_verified_votes_rlp().unwrap().is_empty());
}

#[test]
fn clear_waits_for_in_flight_shared_handle_save_and_removes_its_row() {
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    let storage = Arc::new(temp_storage(
        "rustaxa_consensus_pbft_vote_clear_serializes_save",
    ));
    let own_hash = H256::from([0x67; 32]);
    let (save_locked_tx, save_locked_rx) = mpsc::channel();
    let (continue_save_tx, continue_save_rx) = mpsc::channel();
    let save_storage = storage.clone();
    let save = std::thread::spawn(move || {
        let _guard = save_storage.lock_own_verified_votes().unwrap();
        save_locked_tx.send(()).unwrap();
        continue_save_rx.recv().unwrap();
        save_storage
            .pbft()
            .write_own_verified_vote(own_hash, &[0x74])
            .unwrap();
    });
    save_locked_rx.recv().unwrap();

    let (clear_done_tx, clear_done_rx) = mpsc::channel();
    let clear_storage = storage.clone();
    let clear = std::thread::spawn(move || {
        let result = clear_own_verified_votes(&clear_storage).unwrap();
        clear_done_tx.send(result).unwrap();
    });
    assert!(
        clear_done_rx
            .recv_timeout(Duration::from_millis(50))
            .is_err(),
        "clear must block while the shared save operation owns the guard"
    );

    continue_save_tx.send(()).unwrap();
    save.join().unwrap();
    let result = clear_done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    clear.join().unwrap();

    assert_eq!(result.status, PbftVotePersistenceStatus::Applied);
    assert_eq!(result.applied_writes, 1);
    assert!(
        storage
            .pbft()
            .own_verified_vote_hashes()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn save_own_verified_vote_commits_payload() {
    let storage = temp_storage("rustaxa_consensus_pbft_vote_save_own");
    let own_hash = H256::from([0x77; 32]);

    let result = save_own_verified_vote(
        &storage,
        PbftVoteStorageRecord {
            hash: own_hash,
            vote_rlp: vec![0x73],
        },
    )
    .unwrap();

    assert_eq!(result.status, PbftVotePersistenceStatus::Applied);
    let own_votes = storage.pbft().own_verified_votes_rlp().unwrap();
    assert_eq!(own_votes, vec![vec![0x73]]);
}
