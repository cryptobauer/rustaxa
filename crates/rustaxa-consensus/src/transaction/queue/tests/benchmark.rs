use super::*;
use rustaxa_types::validator_signals::rpc::thread_cpu_ns;
use std::time::Instant;

fn measure(operation: &str, name: &str, units: usize, run: impl FnOnce()) {
    let cpu = thread_cpu_ns().expect("thread CPU clock");
    let start = Instant::now();
    run();
    let wall_ns = start.elapsed().as_nanos();
    let cpu_ns = thread_cpu_ns().expect("thread CPU clock") - cpu;
    println!("STAGE pool_{operation} {name} {units} {wall_ns} {cpu_ns}");
}

fn transfers(size: usize, skew: bool, gaps: bool) -> Vec<TransactionQueueEntry> {
    let mut nonces = [0_u64; 128];
    (0..size)
        .map(|i| {
            let sender = if skew && i.is_multiple_of(4) {
                (i / 4) % 8
            } else if skew {
                8 + (i - i / 4 - 1) % 120
            } else {
                i % 128
            };
            let nonce = nonces[sender];
            nonces[sender] += if gaps { 2 } else { 1 };
            let id = i as u64 + 1;
            let mut rlp = vec![0; 104];
            rlp[..8].copy_from_slice(&id.to_be_bytes());
            TransactionQueueEntry {
                hash: H256::from_low_u64_be(id),
                sender: H160::from_low_u64_be(sender as u64 + 1),
                nonce: U256::from(nonce),
                gas_price: U256::from(1 + sender % 7),
                gas: 21_000,
                data_size: 0,
                rlp,
                last_block_number: 1,
            }
        })
        .collect()
}

fn run_case(size: usize, skew: bool, gaps: bool, falling: bool, name: &str) {
    let mut queue = TransactionQueue::new(100_000);
    let mut expected = transfers(size, skew, gaps);
    if falling {
        for entry in &mut expected {
            entry.gas_price = entry.gas_price + U256::from(size) - entry.nonce;
        }
    }
    let mut inputs = expected.clone();
    let mut outcomes = Vec::with_capacity(size);
    measure("insert", name, size, || {
        for input in inputs.drain(..) {
            outcomes.push(queue.insert(input, true));
        }
    });
    for (entry, result) in expected.iter().zip(outcomes) {
        let outcome = result.unwrap();
        assert_eq!(outcome.status, TransactionQueueInsertStatus::Inserted);
        assert_eq!(outcome.inserted_hash, Some(entry.hash));
        assert!(outcome.demoted_hashes.is_empty());
        assert!(outcome.overflow_removed_hashes.is_empty());
    }
    assert_eq!(queue.size(), size as u64);

    // Prices never rise within a sender queue, so a global sort gives the expected order.
    expected.sort_unstable_by_key(|e| (Reverse(e.gas_price), e.sender, e.nonce));
    const LIMIT: usize = 500;
    const REQUESTS: usize = 64;
    let prefix = &expected[..LIMIT];
    assert_eq!(queue.ordered_transactions(LIMIT as u64), prefix);
    let mut results = Vec::with_capacity(REQUESTS);
    measure("select", name, REQUESTS, || {
        for _ in 0..REQUESTS {
            results.push(queue.ordered_transactions(LIMIT as u64));
        }
    });
    for selected in results {
        assert_eq!(selected, prefix);
    }
    // Each selected head except the last is consumed before its successor is read.
    let remaining: HashSet<_> = expected[LIMIT - 1..].iter().map(|e| e.sender).collect();
    let heads = LIMIT - 1 + remaining.len();
    let bytes: usize = prefix.iter().map(|e| e.rlp.len()).sum();
    println!("POOL_WORK {name} heads_per_request={heads} copies={LIMIT} payload_bytes={bytes}");
    assert_eq!(queue.ordered_transactions(size as u64), expected);

    let hashes = expected.iter().map(|e| e.hash).collect::<Vec<_>>();
    let mut removed = Vec::with_capacity(size);
    measure("remove", name, size, || {
        for &hash in &hashes {
            removed.push(queue.erase(hash));
        }
    });
    assert!(removed.into_iter().all(|success| success));
    assert_eq!(queue.size(), 0);
    assert!(queue.proposable_accounts().is_empty());
    assert!(queue.ordered_transactions(LIMIT as u64).is_empty());
}

fn check_saturation() {
    let mut queue = TransactionQueue::new(30_000);
    let mut entries = transfers(30_000, false, false);
    for entry in &entries {
        let result = queue.insert(entry.clone(), true).unwrap();
        assert_eq!(result.status, TransactionQueueInsertStatus::Inserted);
    }
    let duplicate = queue.insert(entries[0].clone(), true).unwrap();
    assert_eq!(duplicate.status, TransactionQueueInsertStatus::Known);
    let old = entries[0].hash;
    entries[0].gas_price = U256::from(100);
    entries[0].hash = H256::from_low_u64_be(30_001);
    let replacement = queue.insert(entries[0].clone(), true).unwrap();
    assert_eq!(replacement.demoted_hashes, [old]);
    assert!(!queue.is_proposable(old));
    assert_eq!(queue.ordered_transactions(1), entries[..1]);

    let mut extra = entries[0].clone();
    extra.sender = H160::from_low_u64_be(129);
    extra.hash = H256::from_low_u64_be(30_002);
    extra.gas_price = U256::zero();
    let overflow = queue.insert(extra.clone(), true).unwrap();
    assert_eq!(overflow.status, TransactionQueueInsertStatus::Overflow);
    assert_eq!(overflow.overflow_removed_hashes.len(), 300);
    assert_eq!(overflow.overflow_removed_hashes[0], extra.hash);
    for hash in overflow.overflow_removed_hashes {
        assert!(!queue.contains(hash));
        assert!(!queue.is_transaction_known(hash));
    }
    assert_eq!(queue.size(), 29_701);
    let retry = queue.insert(extra.clone(), true).unwrap();
    assert_eq!(retry.status, TransactionQueueInsertStatus::Inserted);
    assert!(queue.is_proposable(extra.hash));
    assert_eq!(queue.size(), 29_702);
}

#[test]
#[ignore = "release transaction pool benchmark"]
fn transaction_pool_release() {
    check_saturation();
    run_case(10_000, false, false, true, "falling_10000");
    for size in [1_000, 10_000, 100_000] {
        run_case(size, false, false, false, &format!("uniform_{size}"));
        run_case(size, true, false, false, &format!("skew_{size}"));
        run_case(size, true, true, false, &format!("skew_gaps_{size}"));
    }
}

#[test]
#[ignore = "release proposer candidate selection benchmark"]
fn proposer_selection_release() {
    let population = std::env::var("RUSTAXA_T27_POP")
        .ok()
        .map(|value| value.parse::<usize>().unwrap())
        .unwrap_or(6_353);
    assert!([1_499, 6_353, 12_000, 20_000].contains(&population));
    let skew = std::env::var("RUSTAXA_T27_SHAPE").unwrap_or_else(|_| "uniform".into());
    assert!(matches!(skew.as_str(), "uniform" | "skew"));
    let repeats = std::env::var("RUSTAXA_T27_REPS")
        .ok()
        .map(|value| value.parse::<usize>().unwrap())
        .unwrap_or(64);
    assert!((1..=128).contains(&repeats));
    let rotation = std::env::var("RUSTAXA_T27_ROTATION")
        .ok()
        .map(|value| value.parse::<usize>().unwrap())
        .unwrap_or(0);
    assert!([0, 1, 64].contains(&rotation));
    let mut queue = TransactionQueue::new(30_000);
    let mut reference = transfers(population, skew == "skew", false);
    for entry in reference.iter().cloned() {
        assert_eq!(
            queue.insert(entry, true).unwrap().status,
            TransactionQueueInsertStatus::Inserted
        );
    }
    let count = population.min(1_500);
    reference.sort_unstable_by_key(|entry| {
        let sender_id = usize::from(entry.sender.0[19]);
        (
            Reverse(entry.gas_price),
            (sender_id + 127 - rotation) % 128,
            entry.nonce,
        )
    });
    let expected = reference
        .iter()
        .take(count)
        .map(|entry| entry.hash)
        .collect::<Vec<_>>();
    let mut cpu_ns = 0_u64;
    let mut wall_ns = 0_u128;
    for repeat in 0..=repeats {
        let cpu_start = thread_cpu_ns().expect("thread CPU clock");
        let start = Instant::now();
        let selected = queue.proposal_transactions(count as u64, rotation as u32);
        let wall = start.elapsed().as_nanos();
        let cpu = thread_cpu_ns().expect("thread CPU clock") - cpu_start;
        assert_eq!(selected.len(), count);
        let hashes = selected.iter().map(|entry| entry.hash).collect::<Vec<_>>();
        assert_eq!(hashes, expected);
        if repeat != 0 {
            cpu_ns += cpu;
            wall_ns += wall;
        }
    }
    assert_eq!(queue.size(), population as u64);
    println!(
        "T27_SELECT shape={skew} population={population} rotation={rotation} repeats={repeats} selected={count} payload_bytes={} cpu_ns={cpu_ns} wall_ns={wall_ns}",
        count * 104 * repeats
    );
}
