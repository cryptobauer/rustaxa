//! Measures DAG order, block decoding and transaction query planning separately.

use super::*;
use rustaxa_types::validator_signals::rpc::thread_cpu_ns;
use std::{hint::black_box, time::Instant};

fn measure<T>(
    operation: &str,
    case: &str,
    count: usize,
    runs: usize,
    mut run: impl FnMut() -> T,
) -> T {
    let cpu = thread_cpu_ns();
    let start = Instant::now();
    let mut output = black_box(run());
    for _ in 1..runs {
        output = black_box(run());
    }
    let wall = start.elapsed().as_nanos();
    let cpu = cpu
        .zip(thread_cpu_ns())
        .and_then(|(start, end)| end.checked_sub(start))
        .map_or_else(|| "NA".to_owned(), |ns| ns.to_string());
    let units = count * runs;
    eprintln!("STAGE dag_{operation} {case}_{count} {units} {wall} {cpu}");
    output
}

fn chain_order(chain: &[H256]) {
    let mut graph = DagGraph::new(h(1));
    let mut parent = h(1);
    let mut levels = BTreeMap::new();
    for (level, &hash) in chain.iter().enumerate() {
        assert!(graph.add_vertex_edges(hash, parent, &[]));
        levels.insert(level as u64 + 1, set([hash]));
        parent = hash;
    }
    assert!(!graph.add_vertex_edges(chain[0], h(1), &[]));
    assert_eq!(graph.edge_count(), chain.len());
    assert_eq!(graph.compute_order(h(2), &levels), None);

    // The caller checks the 4096-block limit after traversal.
    let count = chain.len();
    let runs = (100_000 / (count * count)).max(1);
    let order = measure("order", "chain", count, runs, || {
        graph.compute_order(black_box(parent), black_box(&levels))
    });
    assert_eq!(order.as_deref(), Some(chain));
}

#[test]
#[ignore = "Run in release mode on an idle host"]
fn stage_dag_references() -> Result<()> {
    for count in [8_usize, 128, 1000, 4096, 5000] {
        let hashes: Vec<_> = (0..count)
            .map(|i| keccak256(&(i as u64).to_be_bytes()))
            .collect();
        chain_order(&hashes);
        if count <= 1000 {
            split_order(&hashes);
        }
        let runs = 100_000 / count;
        for (case, unique) in [("distinct", count), ("duplicate", count / 2)] {
            let expected = &hashes[..unique];
            let references: Vec<_> = expected.iter().copied().cycle().take(count).collect();
            let by_block: Vec<_> = references.chunks(64).map(<[_]>::to_vec).collect();
            let blocks: Vec<_> = by_block
                .iter()
                .enumerate()
                .map(|(position, txs)| {
                    let payload = vdf_payload_rlp(5, vec![position as u8; 128], vec![2; 128]);
                    dag_block_rlp_with_vdf(payload, txs)
                })
                .collect();
            let decoded = measure("decode", case, count, runs, || {
                black_box(&blocks)
                    .iter()
                    .map(|block| dag_block_transaction_hashes(block))
                    .collect::<Result<Vec<_>>>()
            })?;
            assert_eq!(decoded, by_block);
            let query = measure("query", case, count, runs, || {
                plan_non_finalized_transaction_query(black_box(&decoded))
            });
            assert_eq!(query.query_hashes, expected);
        }
        let missing =
            validate_dag_verify_transaction_availability(DagVerifyTransactionAvailabilityInput {
                expected_transactions: count as u64,
                resolved_transactions: count as u64 - 1,
            });
        assert!(!missing.continue_validation);
        assert_eq!(missing.reject_code, DAG_VERIFY_REJECT_MISSING_TRANSACTION);
    }
    Ok(())
}

fn split_order(hashes: &[H256]) {
    let mut graph = DagGraph::new(h(1));
    let mut parents = [h(1); 2];
    let mut levels = BTreeMap::new();
    for (level, pair) in hashes.as_chunks::<2>().0.iter().enumerate() {
        for (parent, &hash) in parents.iter_mut().zip(pair) {
            assert!(graph.add_vertex_edges(hash, *parent, &[]));
            *parent = hash;
        }
        levels.insert(level as u64 + 1, set([pair[0], pair[1]]));
    }
    let count = hashes.len();
    let runs = (100_000 / (count * count)).max(1);
    let order = measure("order", "split", count, runs, || {
        graph.compute_order(black_box(parents[0]), black_box(&levels))
    });
    assert_eq!(
        order.unwrap(),
        hashes.iter().copied().step_by(2).collect::<Vec<_>>()
    );
}
