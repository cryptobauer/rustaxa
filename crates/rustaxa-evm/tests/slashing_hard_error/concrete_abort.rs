//! Concrete staged abort, reopen and retry after a hard error.

use super::*;

fn seed(state: &Reader) -> ConcreteStateMutationBatch {
    ConcreteStateMutationBatch {
        accounts: state
            .accounts
            .iter()
            .map(|(address, value)| ConcreteAccountMutation::Upsert {
                address: *address,
                record: record(value.clone()),
            })
            .collect(),
        code: state
            .codes
            .iter()
            .map(|(hash, code)| ConcreteCodeInsertion {
                code_hash: *hash,
                code: code.clone(),
            })
            .collect(),
        ..Default::default()
    }
}
fn delta(plan: JournalWritePlan) -> ConcreteStateMutationBatch {
    assert!(plan.raw_storage.is_empty());
    ConcreteStateMutationBatch {
        accounts: plan
            .accounts
            .into_iter()
            .map(|entry| match entry.operation {
                JournalAccountOperation::Upsert {
                    nonce,
                    balance,
                    code_hash,
                    code_size,
                } => ConcreteAccountMutation::Upsert {
                    address: entry.address,
                    record: record(ConcreteAccount {
                        nonce,
                        balance,
                        storage_root: None,
                        code_hash,
                        code_size,
                    }),
                },
                JournalAccountOperation::Delete => ConcreteAccountMutation::Delete {
                    address: entry.address,
                },
            })
            .collect(),
        storage: plan
            .ordinary_storage
            .into_iter()
            .map(|entry| ConcreteStorageMutation {
                address: entry.address,
                key: entry.key,
                value: (entry.value != BigUint::default()).then(|| entry.value.to_bytes_be()),
            })
            .collect(),
        code: plan
            .code
            .into_iter()
            .map(|entry| ConcreteCodeInsertion {
                code_hash: entry.code_hash,
                code: entry.code,
            })
            .collect(),
    }
}
type ConcreteDatabaseRows = Vec<(String, Vec<(Vec<u8>, Vec<u8>)>)>;
fn rows(path: &std::path::Path) -> ConcreteDatabaseRows {
    let options = rocksdb::Options::default();
    let mut columns = rocksdb::DB::list_cf(&options, path).unwrap();
    columns.sort();
    let db = rocksdb::DB::open_cf_for_read_only(&options, path, &columns, false).unwrap();
    columns
        .into_iter()
        .map(|column| {
            let values = db
                .iterator_cf(
                    &db.cf_handle(&column).unwrap(),
                    rocksdb::IteratorMode::Start,
                )
                .map(|row| {
                    let (key, value) = row.unwrap();
                    (key.to_vec(), value.to_vec())
                })
                .collect();
            (column, values)
        })
        .collect()
}

fn marker(
    prior: &rustaxa_storage::ConcreteLifecycleObservation,
) -> FinalChainConcreteExecutionMarker {
    FinalChainConcreteExecutionMarker {
        identity: prior.identity,
        generation: prior.generation + 1,
        plan_hash: [0x11; 32],
        period: 1,
        prior_state: FinalChainConcreteState {
            period: 0,
            root: prior.committed.state_root,
        },
        transactions_hash: [0x22; 32],
        rewards_hash: [0x33; 32],
    }
}
enum ConcreteView<'a> {
    Prior(&'a ConcreteStateLifecycle),
    Prepared(rustaxa_storage::PreparedConcreteView<'a>),
}
impl rustaxa_types::concrete_state::execution::ConcreteExecutionRead for ConcreteView<'_> {
    fn identity(&self) -> ConcreteStateIdentity {
        match self {
            Self::Prior(owner) => owner.prior_reader().identity(),
            Self::Prepared(view) => {
                rustaxa_types::concrete_state::execution::ConcreteExecutionRead::identity(view)
            }
        }
    }
    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        match self {
            Self::Prior(owner) => owner.prior_reader().account(address),
            Self::Prepared(view) => {
                rustaxa_types::concrete_state::execution::ConcreteExecutionRead::account(
                    view, address,
                )
            }
        }
    }
    fn storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        let read = match self {
            Self::Prior(owner) => owner.prior_reader().storage(address, key),
            Self::Prepared(view) => {
                rustaxa_types::concrete_state::execution::ConcreteExecutionRead::storage(
                    view, address, key,
                )
            }
        };
        if let Err(ConcreteReadError::HistoryUnavailable(identity)) = &read {
            if *identity != self.identity() {
                return read;
            }
            let proof = match self {
                Self::Prior(owner) => owner.verify_prior_storage_path(address, key),
                Self::Prepared(view) => view.verify_storage_path(address, key),
            };
            if matches!(proof, Ok(rustaxa_storage::ConcreteStoragePath::NonMember)) {
                return Ok(ConcreteRead::Absent);
            }
        }
        read
    }
    fn code(&self, hash: [u8; 32]) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        match self {
            Self::Prior(owner) => owner.prior_reader().code(hash),
            Self::Prepared(view) => {
                rustaxa_types::concrete_state::execution::ConcreteExecutionRead::code(view, hash)
            }
        }
    }
}
fn observer_delta(plan: JournalWritePlan) -> rustaxa_storage::ConcreteObserverPhaseDelta {
    let batch = delta(plan);
    rustaxa_storage::ConcreteObserverPhaseDelta {
        accounts: batch.accounts,
        storage: batch.storage,
        code: batch.code,
    }
}
fn log(address: [u8; 20]) -> ExecutionLog {
    ExecutionLog {
        address,
        topics: vec![],
        data: vec![],
    }
}
#[test]
fn concrete_staged_prefix_abort_reopen_and_valid_control() {
    let owner = Owner::new();
    let state = period_state();
    let path = scratch("concrete");
    let chain_id = [0x77; 32];
    let lifecycle =
        ConcreteStateLifecycle::create_fresh_exclusive(&path, chain_id, seed(&state), vec![])
            .unwrap();
    let prior = lifecycle.observation().unwrap();
    drop(lifecycle);
    let before = rows(&path);
    let mut lifecycle = ConcreteStateLifecycle::open(&path, chain_id, prior.committed).unwrap();
    let marker = marker(&prior);
    let marker_rlp = encode_concrete_execution_marker(&marker);
    lifecycle.stage_execution(&marker_rlp).unwrap();
    let mut port = mixed_native::MixedNativeExecutionPort::new(
        owner
            .chain
            .begin_native_session(1.into(), 0.into())
            .unwrap(),
    );
    let mut sequence = PeriodConsensusSequence::new(1.into());
    let receipt = {
        let mut journal =
            ExecutionJournal::new_with_correction_stage(ConcreteView::Prior(&lifecycle), STAGE);
        let prefix = completed(
            run(
                &mut journal,
                &mut port,
                &mut sequence,
                &tx(PREFIX, 1, vec![]),
            )
            .unwrap(),
        );
        assert_eq!(prefix.status, CodeExecutionStatus::Success);
        assert_eq!(prefix.gas_used.as_u64(), 21_000 + 20_000 + 4 * 3 + 375);
        assert_eq!(prefix.logs, vec![log(PREFIX)]);
        journal.settle_transaction().unwrap()
    };
    assert_eq!(receipt.logs, vec![log(PREFIX)]);
    let pending = lifecycle
        .apply_observer_phase(observer_delta(receipt.writes))
        .unwrap();
    assert_ne!(pending.identity().state_root, prior.committed.state_root);
    {
        let view = lifecycle.prepared_view(&pending).unwrap();
        let ConcreteRead::Present(sender) =
            rustaxa_types::concrete_state::execution::ConcreteExecutionRead::account(&view, SENDER)
                .unwrap()
        else {
            panic!("sender must exist")
        };
        assert_eq!(sender.account.nonce, FinalChainNonce::from_u64(2));
        assert_eq!(
            sender.account.balance.value(),
            &BigUint::from(10_000_000_u64 - 41_387)
        );
    }
    let mut attempted = 0;
    for transaction in [
        tx(SLASH, 2, malformed_inputs()[0].clone()),
        tx(SUFFIX, 3, vec![]),
    ] {
        attempted += 1;
        let mut journal = ExecutionJournal::new_with_correction_stage(
            ConcreteView::Prepared(lifecycle.prepared_view(&pending).unwrap()),
            STAGE,
        );
        match run(&mut journal, &mut port, &mut sequence, &transaction) {
            Err(ExecutionDriverError::Native(error)) => {
                assert_hard(error);
                break;
            }
            Ok(_) => {}
            other => panic!("malformed middle must stop the period: {other:?}"),
        }
    }
    assert_eq!(attempted, 1);
    assert_eq!(sequence.next_sequence(), 1);
    drop((port, sequence, pending));
    lifecycle.discard_execution(&marker_rlp).unwrap();
    assert_eq!(lifecycle.observation().unwrap(), prior);
    drop(lifecycle);
    assert_eq!(
        rows(&path),
        before,
        "all concrete columns must remain byte-identical"
    );
    let mut lifecycle = ConcreteStateLifecycle::open(&path, chain_id, prior.committed).unwrap();
    assert_eq!(lifecycle.observation().unwrap(), prior);
    lifecycle.stage_execution(&marker_rlp).unwrap();
    let mut port = mixed_native::MixedNativeExecutionPort::new(
        owner
            .chain
            .begin_native_session(1.into(), 0.into())
            .unwrap(),
    );
    let mut sequence = PeriodConsensusSequence::new(1.into());
    let mut output: Option<rustaxa_storage::ConcreteObserverPhaseOutput> = None;
    let mut logs = vec![];
    for (nonce, address, expected_gas) in [
        (1, PREFIX, 41_387),
        (2, SUFFIX, 41_387),
        (3, PREFIX, 21_587),
    ] {
        let receipt = {
            let view = match &output {
                None => ConcreteView::Prior(&lifecycle),
                Some(previous) => {
                    ConcreteView::Prepared(lifecycle.prepared_view(previous).unwrap())
                }
            };
            let mut journal = ExecutionJournal::new_with_correction_stage(view, STAGE);
            let result = completed(
                run(
                    &mut journal,
                    &mut port,
                    &mut sequence,
                    &tx(address, nonce, vec![]),
                )
                .unwrap(),
            );
            assert_eq!(result.status, CodeExecutionStatus::Success);
            assert_eq!(result.gas_used.as_u64(), expected_gas);
            assert_eq!(result.logs, vec![log(address)]);
            logs.extend(result.logs);
            journal.settle_transaction().unwrap()
        };
        output = Some(
            lifecycle
                .apply_observer_phase(observer_delta(receipt.writes))
                .unwrap(),
        );
    }
    assert_eq!(logs, vec![log(PREFIX), log(SUFFIX), log(PREFIX)]);
    assert_eq!(sequence.next_sequence(), 0);
    drop((port, sequence));
    let output = output.unwrap();
    let next = output.identity();
    let catalog_hash = concrete_storage_slot_catalog_hash(std::iter::empty());
    let projection_hash = [0x55; 32];
    let provenance = FinalChainConcreteStateProvenance {
        identity: marker.identity,
        generation: marker.generation,
        plan_hash: marker.plan_hash,
        committed_state: FinalChainConcreteState {
            period: 1,
            root: next.state_root,
        },
        transactions_hash: marker.transactions_hash,
        rewards_hash: marker.rewards_hash,
        projection_hash,
        catalog_hash,
    };
    let approval = ConcreteCommitApproval {
        marker_rlp,
        provenance_rlp: encode_concrete_state_provenance(&provenance),
        catalog_rlp: encode_concrete_storage_catalog(std::iter::empty()),
        projection_hash,
        catalog_hash,
    };
    let published = lifecycle
        .commit_observer_approved(output, approval)
        .unwrap();
    assert_eq!(published.committed, next);
    assert_eq!(published.generation, prior.generation + 1);
    assert!(published.pending_marker_rlp.is_empty());
    assert_ne!(rows(&path), before);
    let reopened = ConcreteStateLifecycle::open(&path, chain_id, next).unwrap();
    assert_eq!(reopened.observation().unwrap(), published);
    let ConcreteRead::Present(sender) = reopened.prior_reader().account(SENDER).unwrap() else {
        panic!("sender must exist")
    };
    assert_eq!(sender.account.nonce, FinalChainNonce::from_u64(4));
    assert_eq!(
        sender.account.balance.value(),
        &BigUint::from(10_000_000_u64 - 41_387 - 41_387 - 21_587)
    );
    for address in [PREFIX, SUFFIX] {
        let ConcreteRead::Present(record) = reopened.prior_reader().account(address).unwrap()
        else {
            panic!("contract must exist")
        };
        assert_eq!(record.account.nonce, FinalChainNonce::from_u64(1));
        assert_eq!(record.account.balance.value(), &BigUint::default());
        assert!(record.account.storage_root.is_some());
        assert_eq!(
            reopened
                .prior_reader()
                .storage(address, slot_one())
                .unwrap(),
            ConcreteRead::Present(vec![9])
        );
    }
    let ConcreteRead::Present(slash) = reopened.prior_reader().account(SLASH).unwrap() else {
        panic!("native account must exist")
    };
    assert_eq!(slash.account, account(1, 0));
    drop(reopened);
    std::fs::remove_dir_all(&path).unwrap();
}
