use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use rustaxa_vdf::puzzle::RswPuzzle;
use std::hint::black_box;

fn bench_time_bits(c: &mut Criterion) {
    let mut group = c.benchmark_group("puzzle_time_bits");
    for time_bits in [0, 8, 16, 32, 63, 101] {
        group.bench_function(BenchmarkId::from_parameter(time_bits), |b| {
            b.iter(|| black_box(RswPuzzle::new(black_box(time_bits), &[42], &[17])))
        });
    }
    group.finish();
}

fn bench_reduction(c: &mut Criterion) {
    let mut group = c.benchmark_group("puzzle_reduction");
    for (name, input, modulus) in [
        ("empty_input", vec![], vec![13]),
        ("input_below_modulus", vec![5], vec![17]),
        ("input_equal_to_modulus", vec![17], vec![17]),
        ("input_above_modulus", vec![100], vec![7]),
        ("large_input", vec![255; 1024], vec![13; 16]),
        ("large_modulus", vec![1; 64], vec![255; 256]),
        ("full_width_reduction", vec![255; 256], vec![128; 256]),
    ] {
        group.bench_function(name, |b| {
            b.iter(|| black_box(RswPuzzle::new(20, black_box(&input), black_box(&modulus))))
        });
    }
    group.finish();
}

criterion_group!(benches, bench_time_bits, bench_reduction);
criterion_main!(benches);
