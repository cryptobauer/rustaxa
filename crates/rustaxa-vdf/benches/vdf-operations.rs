use criterion::{BatchSize, BenchmarkId, Criterion, criterion_group, criterion_main};
use rustaxa_vdf::prover::{CancellationToken, WesolowskiProver};
use rustaxa_vdf::vdf::WesolowskiVdf;
use rustaxa_vdf::verifier::WesolowskiVerifier;
use std::hint::black_box;

fn bench_vdf_creation(c: &mut Criterion) {
    let mut group = c.benchmark_group("vdf_creation");
    for lambda in [64, 128, 256] {
        for time_bits in [8, 12, 16] {
            group.bench_function(
                BenchmarkId::new("creation", format!("lambda_{lambda}_time_bits_{time_bits}")),
                |b| {
                    b.iter_batched(
                        || (vec![1, 2, 3, 4], vec![5, 6, 7, 8, 9]),
                        |(input, modulus)| WesolowskiVdf::new(lambda, time_bits, input, modulus),
                        BatchSize::SmallInput,
                    );
                },
            );
        }
    }
    group.finish();
}

fn bench_prove_and_verify(c: &mut Criterion) {
    let vdf = WesolowskiVdf::new(128, 10, vec![1, 2, 3], vec![4, 5, 7]);
    let prover = WesolowskiProver::new(&vdf);
    let verifier = WesolowskiVerifier::new(&vdf);
    let token = CancellationToken::new();
    let solution = prover.prove(&token);
    assert!(verifier.verify(&solution));

    c.bench_function("vdf_prove", |b| b.iter(|| prover.prove(black_box(&token))));
    c.bench_function("vdf_verify", |b| {
        b.iter(|| verifier.verify(black_box(&solution)))
    });
}

criterion_group!(benches, bench_vdf_creation, bench_prove_and_verify);
criterion_main!(benches);
