//! Sequential Wesolowski proof generation and worker cancellation.

use crate::vdf::{Solution, WesolowskiVdf};
use rug::{Integer, integer::Order};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Generates a proof for one fixed Wesolowski puzzle.
pub struct WesolowskiProver<'a> {
    vdf: &'a WesolowskiVdf,
}

impl<'a> WesolowskiProver<'a> {
    /// Binds the prover to the supplied puzzle.
    pub fn new(vdf: &'a WesolowskiVdf) -> Self {
        Self { vdf }
    }

    /// Computes the proof and its output in unsigned big-endian bytes.
    ///
    /// Both fields are empty if cancellation is observed or challenge
    /// generation fails.
    pub fn prove(&self, cancelled: &CancellationToken) -> Solution {
        self.prove_solution(cancelled)
            .ok()
            .flatten()
            .unwrap_or(Solution {
                first: Vec::new(),
                second: Vec::new(),
            })
    }

    /// Returns no solution when the worker observes cancellation. A challenge
    /// generation error remains distinct even if the token is signalled later.
    pub(crate) fn prove_solution(
        &self,
        cancelled: &CancellationToken,
    ) -> Result<Option<Solution>, String> {
        let modulus = self.vdf.modulus();
        let base = self.vdf.base();
        let iterations = self.vdf.iterations();

        let mut output = base.clone();
        if !run_iterations(iterations, cancelled, || square_mod(&mut output, modulus)) {
            return Ok(None);
        }
        let prime = self.vdf.challenge_prime(&output)?;

        let mut remainder = Integer::from(1);
        let mut proof = Integer::from(1);
        if !run_iterations(iterations, cancelled, || {
            square_mod(&mut proof, modulus);
            remainder <<= 1;
            if remainder >= prime {
                remainder -= &prime;
                proof *= base;
                proof %= modulus;
            }
        }) {
            return Ok(None);
        }

        Ok(Some(Solution {
            first: proof.to_digits::<u8>(Order::MsfBe),
            second: output.to_digits::<u8>(Order::MsfBe),
        }))
    }
}

fn square_mod(value: &mut Integer, modulus: &Integer) {
    value.square_mut();
    *value %= modulus;
}

fn run_iterations(
    iterations: &Integer,
    cancelled: &CancellationToken,
    mut step: impl FnMut(),
) -> bool {
    let mut run_chunk = |count| {
        if cancelled.is_cancelled() {
            return false;
        }
        for _ in 0..count {
            step();
        }
        true
    };

    if let Some(mut remaining) = iterations.to_u64() {
        let interval = (remaining / 100).clamp(1, 10_000);
        while remaining > 0 {
            let count = remaining.min(interval);
            if !run_chunk(count) {
                return false;
            }
            remaining -= count;
        }
    } else {
        const INTERVAL: u64 = 100_000;
        let mut remaining = iterations.clone();
        while remaining >= INTERVAL {
            if !run_chunk(INTERVAL) {
                return false;
            }
            remaining -= INTERVAL;
        }
        if !run_chunk(remaining.to_u64_wrapping()) {
            return false;
        }
    }

    // Observe a signal from the last chunk before hashing or returning a proof.
    !cancelled.is_cancelled()
}

/// Owned cancellation signal shared by VDF job owners and proof workers.
///
/// Clones observe the same atomic flag. Cancellation is monotonic and
/// idempotent; a fresh token starts clear, and no external pointer or borrowed
/// lifetime crosses the worker boundary.
#[derive(Clone)]
pub struct CancellationToken {
    flag: Arc<AtomicBool>,
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancellationToken {
    /// Creates a cancellation signal with the flag clear.
    pub fn new() -> Self {
        CancellationToken {
            flag: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Signals cancellation to any listening operations
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
    }

    /// Checks if cancellation has been requested
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_iteration_count_observes_cancellation_at_the_existing_interval() {
        let cancellation = CancellationToken::new();
        let iterations = Integer::from(1) << 64;
        let mut steps = 0;
        assert!(!run_iterations(&iterations, &cancellation, || {
            steps += 1;
            if steps == 1 {
                cancellation.cancel();
            }
        }));
        assert_eq!(steps, 100_000);

        assert!(!run_iterations(&iterations, &cancellation, || steps += 1));
        assert_eq!(steps, 100_000);
    }

    #[test]
    fn cancellation_in_final_partial_chunk_stops_the_next_phase() {
        let cancellation = CancellationToken::new();
        let mut steps = 0;
        assert!(!run_iterations(&Integer::from(203), &cancellation, || {
            steps += 1;
            if steps == 203 {
                cancellation.cancel();
            }
        }));
        assert_eq!(steps, 203);
    }

    #[test]
    fn test_prove_with_cancellation() {
        // Test that prove function respects cancellation
        let lambda = 128u32;
        let time_bits = 10u32; // Larger number to give time for cancellation
        let modulus = vec![0x01, 0x01]; // 257 in decimal
        let input = vec![0x02]; // 2 in decimal

        let stop_flag = CancellationToken::new();

        // Set the stop flag before starting
        stop_flag.cancel();

        // Generate proof with cancellation
        let vdf = WesolowskiVdf::new(lambda, time_bits, input, modulus);
        let prover = WesolowskiProver::new(&vdf);
        let solution = prover.prove(&stop_flag);

        // Solution should be empty due to cancellation
        assert!(solution.first.is_empty());
        assert!(solution.second.is_empty());
    }

    #[test]
    fn test_prove_deterministic() {
        // Test that prove function is deterministic for same inputs
        let lambda = 128u32;
        let time_bits = 3u32; // Small for faster testing
        let modulus = vec![0x01, 0x01];
        let input = vec![0x02];

        let vdf = WesolowskiVdf::new(lambda, time_bits, input, modulus);
        let stop_flag1 = CancellationToken::new();
        let stop_flag2 = CancellationToken::new();

        let prover1 = WesolowskiProver::new(&vdf);
        let prover2 = WesolowskiProver::new(&vdf);
        let solution1 = prover1.prove(&stop_flag1);
        let solution2 = prover2.prove(&stop_flag2);

        // Solutions should be identical for same inputs
        assert_eq!(
            solution1.first, solution2.first,
            "Prove should be deterministic for proof element"
        );
        assert_eq!(
            solution1.second, solution2.second,
            "Prove should be deterministic for solution element"
        );
    }

    #[test]
    fn test_solution_components_non_trivial() {
        // Test that legacy-compatible solutions are valid non-zero values.
        let lambda = 128u32;
        let time_bits = 5u32;
        let modulus = vec![0x01, 0x00, 0x01]; // 65537
        let input = vec![0x03];

        let vdf = WesolowskiVdf::new(lambda, time_bits, input, modulus);
        let stop_flag = CancellationToken::new();

        let prover = WesolowskiProver::new(&vdf);
        let solution = prover.prove(&stop_flag);

        // Convert back to integers to check values
        let pi = rug::Integer::from_digits(&solution.first, rug::integer::Order::MsfBe);
        let y = rug::Integer::from_digits(&solution.second, rug::integer::Order::MsfBe);

        assert!(!pi.is_zero(), "Proof element should not be zero");
        assert!(!y.is_zero(), "Solution element should not be zero");
        assert!(crate::verifier::WesolowskiVerifier::new(&vdf).verify(&solution));
    }

    #[test]
    fn test_optimized_cancellation_intervals() {
        // Test that the optimized cancellation check intervals work correctly
        let lambda = 128u32;
        let time_bits = 8u32; // 256 iterations
        let modulus = vec![0x01, 0x01]; // 257
        let input = vec![0x02];

        let vdf = WesolowskiVdf::new(lambda, time_bits, input, modulus);
        let stop_flag = CancellationToken::new();

        let prover = WesolowskiProver::new(&vdf);

        let solution = prover.prove(&stop_flag);
        assert!(!solution.first.is_empty(), "Should produce valid solution");
        assert!(!solution.second.is_empty(), "Should produce valid solution");
    }
}
