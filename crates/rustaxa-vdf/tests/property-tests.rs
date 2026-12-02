use proptest::prelude::*;
use rug::Integer;
use rug::integer::{IsPrime, Order};
use rustaxa_vdf::hash::HashToPrime;
use rustaxa_vdf::puzzle::RswPuzzle;

proptest! {
    #[test]
    fn hash_to_prime_is_deterministic_and_returns_a_prime(
        lambda in 1u32..=128,
        seed in 0u64..=1_000_000,
    ) {
        let seed = Integer::from(seed);
        let prime = HashToPrime::new(lambda).hash_to_prime(&seed).unwrap();
        prop_assert!(prime > 1);
        prop_assert_ne!(prime.is_probably_prime(30), IsPrime::No);
        prop_assert!(matches!(prime.mod_u(6), 1 | 5));
        prop_assert_eq!(HashToPrime::new(lambda).hash_to_prime(&seed).unwrap(), prime);
    }

    #[test]
    fn puzzle_reduces_the_input_and_sets_the_iteration_count(
        time_bits in 0u32..=64,
        input in prop::collection::vec(any::<u8>(), 0..=16),
        modulus in prop::collection::vec(any::<u8>(), 1..=32)
            .prop_filter("modulus must be positive", |bytes| bytes.iter().any(|&b| b != 0)),
    ) {
        let puzzle = RswPuzzle::new(time_bits, &input, &modulus);
        let expected_modulus = Integer::from_digits(&modulus, Order::MsfBe);
        let expected_base = Integer::from_digits(&input, Order::MsfBe) % &expected_modulus;
        prop_assert_eq!(puzzle.time_bits(), time_bits);
        prop_assert_eq!(puzzle.iterations(), &(Integer::from(1) << time_bits));
        prop_assert_eq!(puzzle.base(), &expected_base);
        prop_assert_eq!(puzzle.modulus(), &expected_modulus);
    }
}
