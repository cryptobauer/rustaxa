use super::*;
use crate::application_control::ApplicationAccountProofs;
use rustaxa_types::validator_signals::rpc::thread_cpu_ns;
use std::time::Instant;

fn measure<T: Eq + std::fmt::Debug>(
    name: &str,
    expected: &[T],
    mut read: impl FnMut(&mut Vec<T>) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let batches = 2048_usize.div_ceil(expected.len());
    let mut output = Vec::with_capacity(expected.len() * batches);
    read(&mut output)?;
    assert_eq!(output.as_slice(), expected);
    output.clear();
    let cpu = thread_cpu_ns().expect("Storage benchmark requires the Linux thread clock");
    let start = Instant::now();
    for _ in 0..batches {
        read(&mut output)?;
    }
    let wall_ns = start.elapsed().as_nanos();
    let cpu_ns = thread_cpu_ns().unwrap() - cpu;
    assert_eq!(output.len(), batches * expected.len());
    for batch in output.chunks_exact(expected.len()) {
        assert_eq!(batch, expected);
    }
    println!("STAGE storage {name} {} {wall_ns} {cpu_ns}", output.len());
    Ok(())
}

fn slot_write(value: u8) -> ConcreteStorageMutation {
    ConcreteStorageMutation {
        address: address(130),
        key: storage_key(1),
        value: Some(vec![value]),
    }
}

fn benchmark_catalog(slots: u64) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let primary = Arc::new(Storage::new(Config::new(dir.path().join("primary")))?);
    let owner = Arc::new(primary.claim_application_owner()?);
    let catalog = (0..slots).map(slot).collect::<Vec<_>>();
    let initial = ConcreteStateMutationBatch {
        accounts: (1..=130)
            .map(|i| ConcreteAccountMutation::Upsert {
                address: address(i),
                record: account(1, u64::from(i)),
            })
            .collect(),
        storage: vec![slot_write(11)],
        ..Default::default()
    };
    let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        dir.path().join("state"),
        [4; 32],
        initial,
        catalog.clone(),
    )?;
    let prior = lifecycle.observation()?;
    let state = ApplicationConcreteState::new(Arc::clone(&owner), lifecycle)?;
    let mut proofs = ApplicationAccountProofs::default();
    for period in 0..=1 {
        let id = if period == 0 {
            prior.committed
        } else {
            let delta = ConcreteObserverPhaseDelta {
                accounts: vec![
                    ConcreteAccountMutation::Upsert {
                        address: address(1),
                        record: account(2, 200),
                    },
                    ConcreteAccountMutation::Delete {
                        address: address(129),
                    },
                ],
                storage: vec![slot_write(22)],
                ..Default::default()
            };
            let next = publish_delta(&state, &primary, &owner, &catalog, 0, delta)?;
            assert_ne!(prior.committed.state_root, next.state_root);
            next
        };
        let scope = owner.begin_mutation()?;
        let before = state.observation_in_mutation(&scope)?;
        assert_eq!(before.committed, id);
        assert_eq!(before.catalog_rlp, prior.catalog_rlp);
        if period == 1 {
            let error = state
                .account_with_proofs(&scope, prior.committed, address(1), &mut proofs)
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "APPLICATION_CONCRETE_COMMITTED_IDENTITY_CHANGED"
            );
        }
        let first = if period == 0 {
            account(1, 1)
        } else {
            account(2, 200)
        };
        let observed = state.account_with_proofs(&scope, id, address(1), &mut proofs)?;
        assert_eq!(observed.as_ref(), Some(&first));
        let label = format!("catalog{slots}_period{period}");
        for (width, passes) in [(1, 1), (65, 1), (128, 1), (65, 2)] {
            let ids: Vec<_> = (0..passes).flat_map(|_| 1..=width).collect();
            let senders: Vec<_> = ids.iter().copied().map(address).collect();
            let expected: Vec<_> = ids
                .into_iter()
                .map(|i| {
                    if i == 1 {
                        Some(first.clone())
                    } else {
                        Some(account(1, u64::from(i)))
                    }
                })
                .collect();
            let case = format!("{label}_senders{width}_passes{passes}");
            measure(&case, &expected, |output| {
                let mut batch = ApplicationAccountProofs::default();
                for sender in &senders {
                    output.push(state.account_with_proofs(&scope, id, *sender, &mut batch)?);
                }
                Ok(())
            })?;
        }
        for (name, sender) in [("absent", address(131)), ("tombstone", address(129))] {
            if period == 0 && sender == address(129) {
                continue;
            }
            measure(&format!("{label}_{name}"), &[None], |output| {
                let mut batch = ApplicationAccountProofs::default();
                output.push(state.account_with_proofs(&scope, id, sender, &mut batch)?);
                Ok(())
            })?;
        }
        state.with_mutation_checkpoint(&scope, id, id, |reader| {
            let deleted = reader.account_at(id, address(129))?;
            if period == 0 {
                assert_eq!(deleted, ConcreteRead::Present(account(1, 129)));
            } else {
                assert_eq!(deleted, ConcreteRead::Tombstone);
            }
            let owner = address(130);
            let key = storage_key(1);
            let value = if period == 0 { 11 } else { 22 };
            let expected = ConcreteStoragePath::Member(vec![value]);
            assert_eq!(
                reader.storage_at(id, owner, key)?,
                ConcreteRead::Present(vec![value])
            );
            measure(&format!("{label}_slot"), &[expected], |output| {
                output.push(reader.verify_storage_path_at(id, owner, key)?);
                Ok(())
            })
        })?;
        assert_eq!(state.observation_in_mutation(&scope)?, before);
    }
    Ok(())
}

#[test]
#[ignore = "release benchmark for guarded account and storage reads on Linux"]
fn guarded_reads_release() -> anyhow::Result<()> {
    for slots in [0, 32, 1024, 16_384] {
        benchmark_catalog(slots)?;
    }
    Ok(())
}
