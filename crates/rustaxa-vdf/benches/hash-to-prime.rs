use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use rayon::prelude::*;
use rug::Integer;
use rustaxa_vdf::hash::HashToPrime;
use std::hint::black_box;

fn bench_creation(c: &mut Criterion) {
    let mut group = c.benchmark_group("hash_to_prime_creation");
    let _ = HashToPrime::new(100);
    group.bench_function("same_lambda", |b| {
        b.iter(|| black_box(HashToPrime::new(black_box(100))))
    });
    group.bench_function("alternating_lambdas", |b| {
        let mut lambda = 100;
        b.iter(|| {
            lambda = if lambda == 100 { 128 } else { 100 };
            black_box(HashToPrime::new(black_box(lambda)))
        })
    });
    group.finish();
}

fn bench_search(c: &mut Criterion) {
    let mut group = c.benchmark_group("hash_to_prime_search");
    let input = Integer::from(12345);
    for lambda in [1, 64, 100, 128, 256, 512, 1024, 1500, 4096] {
        let hash = HashToPrime::new(lambda);
        group.bench_with_input(BenchmarkId::from_parameter(lambda), &input, |b, seed| {
            b.iter(|| black_box(hash.hash_to_prime(black_box(seed)).unwrap()))
        });
    }
    group.finish();
}

fn bench_seeds(c: &mut Criterion) {
    let mut group = c.benchmark_group("hash_to_prime_inputs");
    let hash = HashToPrime::new(128);
    for seed in [
        Integer::from(0),
        Integer::from(-12345),
        Integer::from(u64::MAX),
        Integer::from(1) << 256,
    ] {
        group.bench_with_input(BenchmarkId::from_parameter(&seed), &seed, |b, seed| {
            b.iter(|| black_box(hash.hash_to_prime(black_box(seed)).unwrap()))
        });
    }
    group.finish();
}

fn bench_batch(c: &mut Criterion) {
    let mut group = c.benchmark_group("hash_to_prime_batch");
    let seeds: Vec<_> = (0..100).map(Integer::from).collect();
    let hash = HashToPrime::new(128);
    group.throughput(Throughput::Elements(seeds.len() as u64));
    let search = |seed: &Integer| {
        black_box(hash.hash_to_prime(black_box(seed)).unwrap());
    };
    group.bench_function("sequential", |b| b.iter(|| seeds.iter().for_each(search)));
    group.bench_function("rayon_pool", |b| {
        b.iter(|| seeds.par_iter().for_each(search))
    });
    group.finish();
}

criterion_group!(
    benches,
    bench_creation,
    bench_search,
    bench_seeds,
    bench_batch
);
criterion_main!(benches);
