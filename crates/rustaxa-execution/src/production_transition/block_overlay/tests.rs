use super::*;
use crate::period_kernel::settlement_delta;
use rustaxa_evm::journal::ExecutionJournal;
use rustaxa_types::FinalChainBlockNumber;

const CONTRACT: Address = [1; 20];
const MISSING: Address = [2; 20];
const KEY: ConcreteStorageKey = ConcreteStorageKey([3; 32]);
const OTHER_KEY: ConcreteStorageKey = ConcreteStorageKey([4; 32]);
const TOMBSTONE: Address = [5; 20];

fn identity() -> ConcreteStateIdentity {
    ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(10),
        state_root: [10; 32],
    }
}

#[derive(Clone, Copy)]
struct Prior {
    identity: ConcreteStateIdentity,
    storage_root: Option<Hash>,
    slots: [Option<u8>; 2],
}

impl Default for Prior {
    fn default() -> Self {
        Self {
            identity: identity(),
            storage_root: None,
            slots: [None, None],
        }
    }
}

impl ConcreteExecutionRead for Prior {
    fn identity(&self) -> ConcreteStateIdentity {
        self.identity
    }

    fn account(&self, address: Address) -> Read<ConcreteAccountRecord> {
        Ok(match address {
            CONTRACT => ConcreteRead::Present(record(1, self.storage_root, None)),
            TOMBSTONE => ConcreteRead::Tombstone,
            _ => ConcreteRead::Absent,
        })
    }

    fn storage(&self, _address: Address, _key: ConcreteStorageKey) -> Read<Vec<u8>> {
        panic!("raw storage cannot supply ordinary storage reads")
    }

    fn ordinary_storage(&self, _address: Address, key: ConcreteStorageKey) -> Read<Vec<u8>> {
        match key {
            KEY => Ok(self.slots[0].map_or(ConcreteRead::Absent, |value| {
                ConcreteRead::Present(vec![value])
            })),
            OTHER_KEY => Ok(self.slots[1].map_or(ConcreteRead::Tombstone, |value| {
                ConcreteRead::Present(vec![value])
            })),
            _ => Err(ConcreteReadError::HistoryUnavailable(self.identity)),
        }
    }

    fn ordinary_storage_remaining(
        &self,
        address: Address,
        deleted: &[ConcreteStorageKey],
    ) -> Result<bool, ConcreteReadError> {
        assert_eq!(address, CONTRACT);
        Ok([KEY, OTHER_KEY]
            .into_iter()
            .zip(self.slots)
            .any(|(key, value)| value.is_some() && !deleted.contains(&key)))
    }

    fn code(&self, _code_hash: Hash) -> Read<Vec<u8>> {
        Err(ConcreteReadError::HistoryUnavailable(self.identity))
    }
}

fn record(balance: u64, root: Option<Hash>, code: Option<(Hash, u64)>) -> ConcreteAccountRecord {
    let mut rlp = RlpStream::new_list(5);
    rlp.append_empty_data().append(&balance);
    if let Some(root) = root {
        rlp.append(&root.as_slice());
    } else {
        rlp.append_empty_data();
    }
    if let Some((hash, size)) = code {
        rlp.append(&hash.as_slice()).append(&size);
    } else {
        rlp.append_empty_data().append(&0_u64);
    }
    decode_physical_account(&rlp.out()).unwrap()
}

fn slot_phase(
    key: ConcreteStorageKey,
    value: Option<Vec<u8>>,
    balance: u64,
) -> ConcreteObserverPhaseDelta {
    ConcreteObserverPhaseDelta {
        accounts: vec![ConcreteAccountMutation::Upsert {
            address: CONTRACT,
            record: record(balance, None, None),
        }],
        storage: vec![ConcreteStorageMutation {
            address: CONTRACT,
            key,
            value,
        }],
        code: vec![],
    }
}

#[test]
fn caches_predecessor_outcomes_for_each_read_method() -> Result<()> {
    let overlay = BlockOverlay::default();
    let prior = Prior::default();
    let missing_key = ConcreteStorageKey([8; 32]);
    let unavailable = ConcreteReadError::HistoryUnavailable(identity());
    for _ in 0..2 {
        let view = overlay.view(prior, identity());
        assert_eq!(
            view.account(CONTRACT)?,
            ConcreteRead::Present(record(1, None, None))
        );
        assert_eq!(view.account(MISSING)?, ConcreteRead::Absent);
        assert_eq!(view.account(TOMBSTONE)?, ConcreteRead::Tombstone);
        assert_eq!(view.ordinary_storage(CONTRACT, KEY)?, ConcreteRead::Absent);
        assert_eq!(
            view.ordinary_storage(CONTRACT, OTHER_KEY)?,
            ConcreteRead::Tombstone
        );
        assert_eq!(
            view.ordinary_storage(CONTRACT, missing_key),
            Err(unavailable.clone())
        );
        assert_eq!(view.code([9; 32]), Err(unavailable.clone()));
    }
    let counters = overlay.counters();
    for reads in [counters.accounts, counters.ordinary_slots, counters.code] {
        assert_eq!(reads.predecessor_reads, reads.cache_hits);
        assert_eq!(reads.overlay_hits, 0);
    }
    assert_eq!(counters.accounts.predecessor_reads, 3);
    assert_eq!(counters.ordinary_slots.predecessor_reads, 3);
    assert_eq!(counters.code.predecessor_reads, 1);

    let mut different = prior;
    different.identity.state_root = [11; 32];
    let stale = overlay.view(different, identity());
    assert!(stale.logical_account(CONTRACT).is_err());
    assert_eq!(
        stale.account(CONTRACT),
        Err(ConcreteReadError::IdentityMismatch {
            expected: identity(),
            observed: different.identity,
        })
    );
    Ok(())
}

#[test]
fn journal_uses_staged_slots_and_discards_reverted_writes() -> Result<()> {
    let mut overlay = BlockOverlay::default();
    let prior = Prior::default();
    overlay.apply(slot_phase(KEY, Some(vec![7]), 2), prior)?;

    let mut journal = ExecutionJournal::new(overlay.view(prior, identity()));
    assert_eq!(
        journal.ordinary_storage(CONTRACT, KEY)?,
        (7_u8.into(), 7_u8.into())
    );
    let checkpoint = journal.checkpoint();
    journal.set_ordinary_storage(CONTRACT, KEY, 9_u8.into())?;
    assert_eq!(
        journal.ordinary_storage(CONTRACT, KEY)?,
        (7_u8.into(), 9_u8.into())
    );
    journal.revert_checkpoint(checkpoint)?;
    let settled = journal.settle_transaction()?;
    drop(journal);
    assert!(settled.writes.ordinary_storage.is_empty());
    overlay.apply(settlement_delta(settled.writes), prior)?;
    assert_eq!(
        overlay
            .view(prior, identity())
            .ordinary_storage(CONTRACT, KEY)?,
        ConcreteRead::Present(vec![7])
    );

    overlay.apply(slot_phase(KEY, Some(vec![8]), 3), prior)?;
    overlay.apply(slot_phase(KEY, None, 4), prior)?;
    let view = overlay.view(prior, identity());
    assert_eq!(
        view.ordinary_storage(CONTRACT, KEY)?,
        ConcreteRead::Tombstone
    );
    assert!(!view.has_staged_ordinary_storage(CONTRACT));
    let delta = overlay.take_delta();
    assert_eq!(delta.phase.accounts, slot_phase(KEY, None, 4).accounts);
    assert_eq!(
        delta.phase.storage,
        [
            slot_phase(KEY, Some(vec![8]), 3).storage.remove(0),
            slot_phase(KEY, None, 4).storage.remove(0),
        ]
    );
    Ok(())
}

#[test]
fn applies_code_and_preserves_the_authenticated_account_root() -> Result<()> {
    let mut overlay = BlockOverlay::default();
    let prior = Prior {
        storage_root: Some([12; 32]),
        ..Prior::default()
    };
    let code = vec![0x60, 0x00];
    let hash = rustaxa_types::keccak256(&code).0;
    let original = overlay.view(prior, identity());
    assert!(original.code(hash).is_err());

    let account = record(9, None, Some((hash, code.len() as u64)));
    let mut delta = slot_phase(KEY, Some(vec![1]), 0);
    delta.accounts = vec![ConcreteAccountMutation::Upsert {
        address: CONTRACT,
        record: account,
    }];
    delta.code.push(ConcreteCodeInsertion {
        code_hash: hash,
        code: code.clone(),
    });
    overlay.apply(delta, prior)?;

    let view = overlay.view(prior, identity());
    assert_eq!(
        view.account(CONTRACT)?,
        ConcreteRead::Present(record(
            9,
            prior.storage_root,
            Some((hash, code.len() as u64))
        ))
    );
    assert_eq!(view.code(hash)?, ConcreteRead::Present(code));
    assert!(view.has_staged_ordinary_storage(CONTRACT));

    overlay.apply(slot_phase(KEY, None, 10), prior)?;
    assert_eq!(overlay.counters().phases, 2);
    assert_eq!(
        overlay
            .view(prior, identity())
            .ordinary_storage(CONTRACT, KEY)?,
        ConcreteRead::Tombstone
    );
    Ok(())
}

#[test]
fn reads_account_deletions_without_making_a_missing_account_tombstone() -> Result<()> {
    let mut overlay = BlockOverlay::default();
    let prior = Prior::default();
    overlay.apply(
        ConcreteObserverPhaseDelta {
            accounts: vec![
                ConcreteAccountMutation::Delete { address: CONTRACT },
                ConcreteAccountMutation::Delete { address: MISSING },
            ],
            ..Default::default()
        },
        prior,
    )?;
    let view = overlay.view(prior, identity());
    assert_eq!(view.account(CONTRACT)?, ConcreteRead::Tombstone);
    assert_eq!(view.account(MISSING)?, ConcreteRead::Absent);
    assert_eq!(
        overlay.take_delta().phase.accounts,
        [ConcreteAccountMutation::Delete { address: CONTRACT }]
    );
    Ok(())
}

#[test]
fn zeroes_a_predecessor_slot_without_hiding_a_surviving_slot() -> Result<()> {
    let mut overlay = BlockOverlay::default();
    let prior = Prior {
        storage_root: Some([12; 32]),
        slots: [Some(7), Some(8)],
        ..Prior::default()
    };
    overlay.apply(slot_phase(KEY, None, 2), prior)?;
    let journal = ExecutionJournal::new(overlay.view(prior, identity()));
    assert_eq!(
        journal.ordinary_storage(CONTRACT, KEY)?,
        (0_u8.into(), 0_u8.into())
    );
    assert_eq!(
        journal.ordinary_storage(CONTRACT, OTHER_KEY)?,
        (8_u8.into(), 8_u8.into())
    );
    drop(journal);

    overlay.apply(slot_phase(OTHER_KEY, None, 2), prior)?;
    let journal = ExecutionJournal::new(overlay.view(prior, identity()));
    let orphan_key = ConcreteStorageKey([10; 32]);
    assert_eq!(
        journal.ordinary_storage(CONTRACT, orphan_key)?,
        (0_u8.into(), 0_u8.into())
    );
    drop(journal);
    let delta = overlay.take_delta();
    assert_eq!(delta.phase.storage.len(), 2);
    assert!(
        delta
            .phase
            .storage
            .iter()
            .all(|write| write.value.is_none())
    );
    Ok(())
}

#[test]
fn materializes_a_created_account_tombstone_and_recreates_a_deleted_account() -> Result<()> {
    use rustaxa_storage::{ConcreteStateLifecycle, ConcreteStateMutationBatch};

    let directory = tempfile::tempdir()?;
    let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        directory.path().join("state"),
        [1; 32],
        ConcreteStateMutationBatch {
            accounts: vec![ConcreteAccountMutation::Upsert {
                address: CONTRACT,
                record: record(1, None, None),
            }],
            ..Default::default()
        },
        Vec::new(),
    )?;
    let mut builder = lifecycle.begin_transition(1.into())?;
    let predecessor = builder.current_view()?.identity();
    let mut overlay = BlockOverlay::default();
    overlay.apply(
        ConcreteObserverPhaseDelta {
            accounts: vec![
                ConcreteAccountMutation::Delete { address: CONTRACT },
                ConcreteAccountMutation::Upsert {
                    address: MISSING,
                    record: record(1, None, None),
                },
            ],
            ..Default::default()
        },
        builder.current_view()?,
    )?;
    overlay.apply(
        ConcreteObserverPhaseDelta {
            accounts: vec![
                ConcreteAccountMutation::Upsert {
                    address: CONTRACT,
                    record: record(4, None, None),
                },
                ConcreteAccountMutation::Delete { address: MISSING },
            ],
            ..Default::default()
        },
        builder.current_view()?,
    )?;

    let view = overlay.view(builder.current_view()?, predecessor);
    assert_eq!(
        view.account(CONTRACT)?,
        ConcreteRead::Present(record(4, None, None))
    );
    assert_eq!(view.account(MISSING)?, ConcreteRead::Tombstone);
    builder.apply_initial_overlay(overlay.take_delta())?;
    let view = builder.current_view()?;
    assert_eq!(
        view.account(CONTRACT)?,
        ConcreteRead::Present(record(4, None, None))
    );
    assert_eq!(view.account(MISSING)?, ConcreteRead::Tombstone);
    Ok(())
}

#[test]
fn settles_surviving_writes_after_a_rollback() -> Result<()> {
    let mut overlay = BlockOverlay::default();
    let prior = Prior::default();
    overlay.apply(slot_phase(KEY, Some(vec![7]), 2), prior)?;

    let mut journal = ExecutionJournal::new(overlay.view(prior, identity()));
    journal.set_ordinary_storage(CONTRACT, OTHER_KEY, 8_u8.into())?;
    let checkpoint = journal.checkpoint();
    journal.set_ordinary_storage(CONTRACT, KEY, 9_u8.into())?;
    journal.set_ordinary_storage(CONTRACT, OTHER_KEY, 10_u8.into())?;
    journal.revert_checkpoint(checkpoint)?;
    let settled = journal.settle_transaction()?;
    drop(journal);
    overlay.apply(settlement_delta(settled.writes), prior)?;

    let journal = ExecutionJournal::new(overlay.view(prior, identity()));
    assert_eq!(
        journal.ordinary_storage(CONTRACT, KEY)?,
        (7_u8.into(), 7_u8.into())
    );
    assert_eq!(
        journal.ordinary_storage(CONTRACT, OTHER_KEY)?,
        (8_u8.into(), 8_u8.into())
    );
    Ok(())
}

#[test]
fn matches_phased_storage_across_deletion_and_recreation() -> Result<()> {
    use rustaxa_storage::{ConcreteStateLifecycle, ConcreteStateMutationBatch};

    const NEW_KEY: ConcreteStorageKey = ConcreteStorageKey([8; 32]);
    const RETIRED_KEY: ConcreteStorageKey = ConcreteStorageKey([9; 32]);

    let directory = tempfile::tempdir()?;
    let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        directory.path().join("state"),
        [1; 32],
        ConcreteStateMutationBatch {
            accounts: vec![ConcreteAccountMutation::Upsert {
                address: CONTRACT,
                record: record(1, None, None),
            }],
            storage: vec![
                ConcreteStorageMutation {
                    address: CONTRACT,
                    key: KEY,
                    value: Some(vec![5]),
                },
                ConcreteStorageMutation {
                    address: CONTRACT,
                    key: OTHER_KEY,
                    value: Some(vec![6]),
                },
            ],
            ..Default::default()
        },
        Vec::new(),
    )?;
    let mut phased = lifecycle.begin_transition(1.into())?;
    let mut materialized = lifecycle.begin_transition(1.into())?;
    let mut overlay = BlockOverlay::default();
    let identity = materialized.current_view()?.identity();

    let mut write = slot_phase(RETIRED_KEY, Some(vec![9]), 1);
    write.storage.push(ConcreteStorageMutation {
        address: CONTRACT,
        key: KEY,
        value: None,
    });
    let delete = ConcreteObserverPhaseDelta {
        accounts: vec![ConcreteAccountMutation::Delete { address: CONTRACT }],
        ..Default::default()
    };
    let recreate = ConcreteObserverPhaseDelta {
        accounts: vec![ConcreteAccountMutation::Upsert {
            address: CONTRACT,
            record: record(2, None, None),
        }],
        ..Default::default()
    };

    for phase in [write, delete.clone(), recreate.clone()] {
        phased.apply_phase(phase.clone())?;
        overlay.apply(phase, materialized.current_view()?)?;
    }
    {
        let phased_journal = ExecutionJournal::new(phased.current_view()?);
        let view = overlay.view(materialized.current_view()?, identity);
        assert_eq!(
            view.account(CONTRACT)?,
            phased.current_view()?.account(CONTRACT)?
        );
        let overlay_journal = ExecutionJournal::new(view);
        assert_eq!(
            overlay_journal.ordinary_storage(CONTRACT, RETIRED_KEY)?,
            (0_u8.into(), 0_u8.into())
        );
        assert_eq!(
            overlay_journal.ordinary_storage(CONTRACT, RETIRED_KEY)?,
            phased_journal.ordinary_storage(CONTRACT, RETIRED_KEY)?
        );
    }

    let mut write = slot_phase(NEW_KEY, Some(vec![3]), 4);
    write.storage.push(ConcreteStorageMutation {
        address: CONTRACT,
        key: OTHER_KEY,
        value: None,
    });
    // The old physical row is an orphan, so its deletion produces no tombstone.
    phased.apply_phase(write.clone())?;
    overlay.apply(write, materialized.current_view()?)?;
    {
        let phased_journal = ExecutionJournal::new(phased.current_view()?);
        let overlay_journal =
            ExecutionJournal::new(overlay.view(materialized.current_view()?, identity));
        assert_eq!(
            overlay_journal.ordinary_storage(CONTRACT, OTHER_KEY)?,
            (6_u8.into(), 6_u8.into())
        );
        assert_eq!(
            overlay_journal.ordinary_storage(CONTRACT, OTHER_KEY)?,
            phased_journal.ordinary_storage(CONTRACT, OTHER_KEY)?
        );
    }
    let mut writes = slot_phase(RETIRED_KEY, Some(vec![7]), 5);
    writes.storage.push(ConcreteStorageMutation {
        address: CONTRACT,
        key: RETIRED_KEY,
        value: None,
    });
    phased.apply_phase(writes.clone())?;
    overlay.apply(writes, materialized.current_view()?)?;
    let view = overlay.view(materialized.current_view()?, identity);
    assert_eq!(
        view.native_storage(CONTRACT, NEW_KEY)?,
        ConcreteRead::Present(vec![3])
    );
    assert_eq!(
        view.native_storage(CONTRACT, RETIRED_KEY)?,
        ConcreteRead::Tombstone
    );

    let delta = overlay.take_delta();
    assert_eq!(delta.reset_storage, BTreeSet::from([CONTRACT]));
    assert_eq!(delta.retired_storage.len(), 2);
    assert_eq!(delta.phase.storage.len(), 3);
    materialized.apply_initial_overlay(delta)?;
    let expected = phased.current_view()?;
    let actual = materialized.current_view()?;
    assert_eq!(actual.identity(), expected.identity());
    assert_eq!(actual.account(CONTRACT)?, expected.account(CONTRACT)?);
    for (key, value) in [
        (KEY, ConcreteRead::Tombstone),
        (OTHER_KEY, ConcreteRead::Present(vec![6])),
        (RETIRED_KEY, ConcreteRead::Tombstone),
        (NEW_KEY, ConcreteRead::Present(vec![3])),
    ] {
        assert_eq!(
            actual.storage(CONTRACT, key)?,
            expected.storage(CONTRACT, key)?
        );
        assert_eq!(actual.storage(CONTRACT, key)?, value);
    }
    Ok(())
}

#[test]
fn logical_overlay_reads_match_the_validating_encoder() -> Result<()> {
    use rustaxa_consensus::concrete_state_projection::encode_logical_transaction_account;
    for storage_root in [None, Some([7; 32])] {
        let prior = Prior {
            storage_root,
            ..Prior::default()
        };
        let mut overlay = BlockOverlay::default();
        for mutation in [
            ConcreteAccountMutation::Upsert {
                address: CONTRACT,
                record: record(8, None, None),
            },
            ConcreteAccountMutation::Delete { address: CONTRACT },
        ] {
            overlay.apply(
                ConcreteObserverPhaseDelta {
                    accounts: vec![mutation],
                    ..Default::default()
                },
                prior,
            )?;
            let view = overlay.view(prior, identity());
            for key in [CONTRACT, MISSING] {
                let expected = match view.account(key)? {
                    ConcreteRead::Present(row) => {
                        encode_logical_transaction_account(&row.physical_rlp)?
                    }
                    _ => Vec::new(),
                };
                assert_eq!(view.logical_account(key)?, expected);
            }
        }
    }
    Ok(())
}
