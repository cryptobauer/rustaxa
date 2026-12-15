use super::*;
use rustaxa_types::validator_signals::rpc::thread_cpu_ns;
use std::{hint::black_box, time::Instant};

fn timed<T>(name: &str, case: &str, units: usize, run: impl FnOnce() -> T) -> T {
    let cpu = thread_cpu_ns().expect("thread CPU clock");
    let start = Instant::now();
    let value = black_box(run());
    let wall = start.elapsed().as_nanos();
    let cpu = thread_cpu_ns().unwrap() - cpu;
    println!("STAGE {name} {case} {units} {wall} {cpu}");
    value
}

#[test]
#[ignore = "release state root benchmark"]
fn stage_state_roots() {
    let database = TestDb::new();
    let prior = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: empty_trie_root(),
    };
    let writer = ConcreteStateWriter::open(&database.path, prior).unwrap();
    let period = FinalChainBlockNumber::new(1);
    for (accounts, slots) in [(1u8, 0u8), (16, 0), (128, 0), (1, 1), (1, 64), (16, 64)] {
        let delta = ConcreteStateMutationBatch {
            accounts: (1..=accounts)
                .map(|i| ConcreteAccountMutation::Upsert {
                    address: [i; 20],
                    record: account(1, u64::from(i), None, None, 0),
                })
                .collect(),
            storage: (1..=slots)
                .map(|i| ConcreteStorageMutation {
                    address: [1 + (i - 1) % accounts; 20],
                    key: ConcreteStorageKey([i; 32]),
                    value: Some(vec![i]),
                })
                .collect(),
            ..Default::default()
        };
        let reference = writer.prepare(period, delta.clone()).unwrap();
        assert_ne!(reference.next_identity().state_root, prior.state_root);
        assert_eq!(reference.changed_accounts().len(), accounts as usize);
        for item in &delta.storage {
            let key = versioned_key(storage_version_prefix(item.address, item.key), period);
            let stored = reference
                .rows
                .iter()
                .find(|(k, _)| k.column == "5" && k.key.as_ref() == key)
                .map(|(_, v)| v);
            assert_eq!(stored, item.value.as_ref());
        }
        let name = format!("accounts{accounts}_slots{slots}");
        let rounds = 2048 / (accounts as usize + slots as usize);
        let inputs = vec![delta; rounds];
        let mut outputs = Vec::with_capacity(rounds);
        timed("state_root", &name, rounds, || {
            for input in inputs {
                outputs.push(writer.prepare(period, input));
            }
        });
        for output in outputs {
            let output = output.unwrap();
            assert_eq!(output.next_identity(), reference.next_identity());
            assert_eq!(output.rows, reference.rows);
        }
        let mut bytes = Vec::new();
        for (key, value) in &reference.rows {
            for part in [key.column.as_bytes(), key.key.as_ref(), value.as_slice()] {
                bytes.extend_from_slice(&(part.len() as u64).to_be_bytes());
                bytes.extend_from_slice(part);
            }
        }
        println!(
            "ROOT {name} {:?} {:?}",
            reference.next_identity(),
            rustaxa_types::keccak256(&bytes)
        );
    }
    for root in [None, Some([0x61; 32])] {
        let input = account(37, 1234567, None, None, 0);
        let expected = account(37, 1234567, root, None, 0);
        let case = if root.is_none() { "absent" } else { "present" };
        let mut decoded = Vec::with_capacity(32768);
        timed("physical_decode", case, 32768, || {
            for _ in 0..32768 {
                decoded.push(decode_physical_account(black_box(&expected.physical_rlp)));
            }
        });
        for value in decoded {
            assert_eq!(value.unwrap(), expected);
        }

        let case = if root.is_none() { "absent" } else { "changed" };
        let mut values = Vec::with_capacity(16384);
        timed("account_root", case, 16384, || {
            for _ in 0..16384 {
                values.push(replace_storage_root(black_box(&input), black_box(root)));
            }
        });
        for value in values {
            assert_eq!(value.unwrap(), expected);
        }
    }
}
