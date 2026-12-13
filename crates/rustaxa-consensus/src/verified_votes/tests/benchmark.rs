//! Measures the vote index after signature and weight verification.

use super::*;
use rustaxa_types::{keccak256, validator_signals::rpc::thread_cpu_ns};
use std::{hint::black_box, time::Instant};

const PERIOD: u64 = 105;
const ROUND: u64 = 2;
const QUORUM: u64 = 101;
const CERT: TwoTPlusOneVotedBlockType = TwoTPlusOneVotedBlockType::CertVotedBlock;

fn measure(operation: &str, case: &str, units: usize, run: impl FnOnce()) {
    let cpu = thread_cpu_ns();
    let start = Instant::now();
    run();
    let wall = start.elapsed().as_nanos();
    let cpu = cpu
        .zip(thread_cpu_ns())
        .and_then(|(start, end)| end.checked_sub(start))
        .map_or_else(|| "NA".to_owned(), |ns| ns.to_string());
    eprintln!("STAGE vote_{operation} {case} {units} {wall} {cpu}");
}

fn measure_queries(index: &VerifiedVotes, case: &str, expected: &[H256]) {
    let lookup = || black_box(index).get_two_t_plus_one_voted_block(PERIOD, ROUND, CERT);
    let select =
        || black_box(index).get_two_t_plus_one_voted_block_vote_hashes(PERIOD, ROUND, CERT);
    let marker = (!expected.is_empty()).then_some(VotedBlock {
        hash: h256(55),
        step: 3,
    });
    assert_eq!(lookup(), marker);
    assert_eq!(select(), expected);
    measure("lookup", case, 200_000, || {
        for _ in 0..200_000 {
            let _ = black_box(lookup());
        }
    });
    measure("select", case, 20_000, || {
        for _ in 0..20_000 {
            black_box(select());
        }
    });
}

#[test]
#[ignore = "Run in release mode on an idle host"]
fn stage_vote_quorum() -> Result<()> {
    let votes: Vec<_> = (0_u64..64)
        .map(|i| {
            let weight = if i < 37 { 2 } else { 1 };
            let mut entry = vote(i, 55, i, PERIOD, ROUND, 3, PbftVoteType::Cert, weight);
            entry.vote_hash = keccak256(&i.to_be_bytes());
            entry.voter = H160::from_slice(&keccak256(&[1, i as u8]).as_bytes()[12..]);
            entry
        })
        .collect();
    let mut hashes: Vec<_> = votes.iter().map(|v| v.vote_hash).collect();
    hashes.sort_unstable();
    let mut index = VerifiedVotes::new();
    for entry in &votes[..63] {
        let result = index.add_verified_vote(entry.clone(), Some(QUORUM))?;
        assert!(result.inserted);
    }
    let below = index.get_step_votes(PERIOD, ROUND, 3).unwrap();
    assert_eq!(below[0].total_weight, QUORUM - 1);
    measure_queries(&index, "below", &[]);
    let last = index.add_verified_vote(votes[63].clone(), Some(QUORUM))?;
    assert_eq!(last.total_weight, QUORUM);
    assert!(last.threshold_decision.unwrap().two_t_plus_one_reached);
    measure_queries(&index, "exact", &hashes);

    let mut conflicts = votes.clone();
    for entry in &mut conflicts {
        entry.block_hash = h256(56);
        entry.vote_hash = keccak256(entry.vote_hash.as_bytes());
    }
    for (case, initial, inputs) in [
        ("distinct", VerifiedVotes::new(), &votes),
        ("duplicate", index.clone(), &votes),
        ("conflict", index.clone(), &conflicts),
    ] {
        let mut batches = vec![initial; 256];
        let units = batches.len() * inputs.len();
        let mut reports = Vec::with_capacity(units);
        measure("accumulate", case, units, || {
            for batch in &mut batches {
                for entry in inputs {
                    reports.push(batch.add_verified_vote(black_box(entry).clone(), Some(QUORUM)));
                }
            }
        });
        assert_eq!(reports.len(), units);
        for (position, report) in reports.into_iter().enumerate() {
            let outcome = report?;
            let source = &votes[position % votes.len()];
            assert_eq!(outcome.inserted, case == "distinct");
            assert_eq!(outcome.duplicate_vote_hash, case == "duplicate");
            assert_eq!(
                outcome.conflicting_vote_hash,
                (case == "conflict").then_some(source.vote_hash)
            );
        }
        for batch in batches {
            assert_eq!(batch.size(), 64);
            assert_eq!(
                batch.get_two_t_plus_one_voted_block_vote_hashes(PERIOD, ROUND, CERT),
                hashes
            );
            let step = batch.get_step_votes(PERIOD, ROUND, 3).unwrap();
            assert_eq!(step.len(), 1);
            assert_eq!(step[0].total_weight, QUORUM);
        }
    }
    index.cleanup_votes_by_period(PERIOD + 1);
    assert_eq!(index.size(), 0);
    measure_queries(&index, "removed", &[]);
    Ok(())
}
