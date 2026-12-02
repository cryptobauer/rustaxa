//! Deterministic challenge primes for Wesolowski proofs.

use rug::integer::IsPrime;
use rug::{Assign, Integer};
use std::sync::Mutex;

// A node uses the lambda from its chain configuration for successive proofs.
static LAST_BOUND: Mutex<Option<(u32, Integer)>> = Mutex::new(None);

/// The exclusive upper bound for the multiplier in challenge candidates `6k ± 1`.
pub struct HashToPrime {
    max_int: Integer,
}

impl HashToPrime {
    /// Computes the candidate bound for `lambda`, or reuses the last computed bound.
    pub fn new(lambda: u32) -> Self {
        if let Some((_, bound)) = LAST_BOUND
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|(cached_lambda, _)| *cached_lambda == lambda)
        {
            return Self {
                max_int: bound.clone(),
            };
        }

        // Legacy GMP uses ceiling division. The Rust API also admits small
        // lambdas, where a minimum bound of two keeps a prime in range.
        let mut max_int = compute_precision_bound(lambda);
        max_int += 5;
        max_int /= 6;
        if max_int < 2 {
            max_int.assign(2);
        }
        *LAST_BOUND.lock().unwrap_or_else(|e| e.into_inner()) = Some((lambda, max_int.clone()));
        Self { max_int }
    }

    /// Borrows the exclusive upper bound for the candidate multiplier.
    pub fn max_int(&self) -> &Integer {
        &self.max_int
    }

    /// Seeds GMP's Mersenne Twister with the input and returns the first probable prime.
    ///
    /// The native search reports an error when the attempt count reaches 10,000,
    /// including a prime on the last draw.
    pub fn hash_to_prime(&self, input: &Integer) -> Result<Integer, String> {
        const MAX_ITER: u32 = 10_000;

        let mut prime_gen = rug::rand::RandState::new();
        prime_gen.seed(input);
        let mut candidate = Integer::new();
        for _ in 1..MAX_ITER {
            candidate.assign(self.max_int.random_below_ref(&mut prime_gen));
            candidate *= 6;
            candidate += if prime_gen.bits(1) == 0 { -1 } else { 1 };
            if candidate >= 2 && candidate.is_probably_prime(30) != IsPrime::No {
                return Ok(candidate);
            }
        }

        Err(format!(
            "Prime not found within {} iterations for practical_bits={}",
            MAX_ITER,
            self.max_int.significant_bits()
        ))
    }
}

/// Computes `ceil(exp(-W_{-1}(-2^(-lambda))))` with the native MPFR precision.
fn compute_precision_bound(lambda: u32) -> rug::Integer {
    use rug::Float;
    use rug::float::Round;
    use rug::ops::Pow;

    let precision = 4096;
    const MAX_ITER: i32 = 32;

    let mut x = Float::with_val(precision, 2).pow(-i64::from(lambda));
    let l1 = x.clone().ln();
    x = -x;
    let neg_l1 = Float::with_val(precision, -&l1);
    let l2 = neg_l1.ln();

    // Initial approximation of the negative branch of the Lambert W function.
    let mut w = Float::with_val(precision, &l2);
    w /= &l1;
    w += &l1;
    w -= &l2;

    let eps_exp = std::cmp::min(200i32, precision as i32 / 3);
    let eps = Float::with_val(precision, 2).pow(-eps_exp);

    let mut e = Float::with_val(precision, 0);
    let mut t = Float::with_val(precision, 0);
    let mut p = Float::with_val(precision, 0);
    let mut ep = Float::with_val(precision, 0);

    for _ in 0..MAX_ITER {
        e.assign(&w);
        e = e.exp();

        t.assign(&e);
        t *= &w;
        t -= &x;

        p.assign(&w);
        p += 1;

        ep.assign(&e);
        ep *= &p;
        if !w.is_sign_positive() {
            // Halley's correction to the Newton denominator on the negative branch.
            let mut correction = Float::with_val(precision, &p + 1);
            correction *= &t;
            correction /= &p;
            correction *= 0.5;
            ep -= correction;
        }
        t /= &ep;
        w -= &t;

        let mut tolerance_denominator = Float::with_val(precision, &p);
        tolerance_denominator.abs_mut();
        tolerance_denominator *= &e;
        let mut inverse_tolerance = Float::with_val(precision, 1);
        inverse_tolerance /= &tolerance_denominator;
        let w_abs = w.clone().abs();
        let tolerance_max = if inverse_tolerance > w_abs {
            inverse_tolerance
        } else {
            w_abs
        };
        let tolerance = Float::with_val(precision, &eps * tolerance_max * 10);
        let abs_t = t.clone().abs();

        if tolerance > abs_t {
            break;
        }
    }

    w = -w;
    w = w.exp();
    w.ceil_mut();
    w.to_integer_round(Round::Nearest)
        .map(|(value, _)| value)
        .unwrap_or_else(|| rug::Integer::from(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_matches_native_hash2prime() {
        let seed = Integer::from_str_radix("0100000000000000000001", 16).unwrap();
        let expected = Integer::from_str_radix("245BE6D8C8CD7BC812CC0390652AB7DEC3", 16).unwrap();
        assert_eq!(
            HashToPrime::new(128).hash_to_prime(&seed).unwrap(),
            expected
        );
    }

    #[test]
    fn precision_bounds_cover_small_and_large_lambdas() {
        for lambda in [0, 1, 32, 64, 128, 192, 256, 320, 384, 512, 1500] {
            let bound = compute_precision_bound(lambda);
            assert!(bound > 0);
            assert!(bound.significant_bits() >= lambda);
            assert!(bound.significant_bits() < 10_000);
            assert_eq!(compute_precision_bound(lambda), bound);
        }
        assert!(compute_precision_bound(256) > compute_precision_bound(64));
        assert_ne!(compute_precision_bound(128).count_ones(), Some(1));
    }

    #[test]
    fn hash_returns_a_positive_probable_prime() {
        for (lambda, seed) in [(128, 42), (1500, 12345)] {
            let prime = HashToPrime::new(lambda)
                .hash_to_prime(&Integer::from(seed))
                .unwrap();
            assert!(prime > 1);
            assert_ne!(prime.is_probably_prime(30), IsPrime::No);
            assert!(matches!(prime.mod_u(6), 1 | 5));
        }
    }

    #[test]
    fn test_hash_to_prime_deterministic() {
        let h2p1 = HashToPrime::new(128);
        let h2p2 = HashToPrime::new(128);
        let input = rug::Integer::from(1337u32);

        let result1 = h2p1.hash_to_prime(&input).unwrap();
        let result2 = h2p2.hash_to_prime(&input).unwrap();

        // Same input should produce same prime (deterministic)
        assert_eq!(result1, result2);
    }

    #[test]
    fn hash_candidate_has_native_form() {
        let prime = HashToPrime::new(128)
            .hash_to_prime(&Integer::from(12345))
            .unwrap();
        assert!(matches!(prime.mod_u(6), 1 | 5));
    }

    #[test]
    fn cached_bound_matches_computed_bound() {
        let lambda = 256;
        let computed = (compute_precision_bound(lambda) + 5) / 6;
        assert_eq!(HashToPrime::new(lambda).max_int, computed);
        assert_eq!(HashToPrime::new(lambda).max_int, computed);
    }
}
