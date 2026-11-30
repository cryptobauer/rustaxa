use rug::Integer;
use rug::integer::IsPrime;
use rustaxa_vdf::hash::HashToPrime;
use rustaxa_vdf::vdf::WesolowskiVdf;
use std::collections::HashSet;

#[test]
fn hash_to_prime_accepts_small_and_large_lambda() {
    for lambda in [0, 1, 2, 3, 4, 5, 512, 1024, 2048, 4096] {
        let hash = HashToPrime::new(lambda);
        let prime = hash.hash_to_prime(&Integer::from(42)).unwrap();
        assert!(prime > 1, "lambda {lambda}");
        assert_ne!(prime.is_probably_prime(30), IsPrime::No, "lambda {lambda}");
    }
}

#[test]
fn hash_to_prime_accepts_signed_and_wide_inputs() {
    let hash = HashToPrime::new(128);
    for input in [
        Integer::from(-42),
        Integer::from(0),
        Integer::from(1),
        Integer::from(u64::MAX),
        Integer::from(1) << 1000,
    ] {
        let prime = hash.hash_to_prime(&input).unwrap();
        assert!(prime > 1);
        assert_ne!(prime.is_probably_prime(30), IsPrime::No);
        assert!(prime < Integer::from(hash.max_int() * 6));
    }
}

#[test]
fn distinct_seeds_in_the_fixed_sample_produce_distinct_primes() {
    let hash = HashToPrime::new(256);
    let mut primes = HashSet::new();
    for i in 0..100 {
        let seed = Integer::from(i * 7919 + 1);
        assert!(
            primes.insert(hash.hash_to_prime(&seed).unwrap()),
            "seed {seed}"
        );
    }
}

#[test]
fn vdf_reduces_big_endian_inputs_and_preserves_the_iteration_count() {
    for (input, modulus, time_bits, base) in [
        (vec![], 13u16, 0, 0),
        (vec![0, 5], 7, 1, 5),
        (vec![1, 2], 257, 8, 1),
        (vec![1, 2], 258, 63, 0),
        (vec![255; 64], 1, 64, 0),
    ] {
        let vdf = WesolowskiVdf::new(64, time_bits, input, modulus.to_be_bytes().to_vec());
        assert_eq!(vdf.modulus(), &Integer::from(modulus));
        assert_eq!(vdf.base(), &Integer::from(base));
        assert_eq!(vdf.iterations(), &(Integer::from(1) << time_bits));
    }
}
