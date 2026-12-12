//! Verification of a Wesolowski proof and its output.

use crate::vdf::{Solution, WesolowskiVdf};
use rug::{Integer, integer::Order};

/// Verifies proofs against one fixed puzzle and hash-to-prime bound.
pub struct WesolowskiVerifier<'a> {
    vdf: &'a WesolowskiVdf,
}

impl<'a> WesolowskiVerifier<'a> {
    /// Binds the verifier to the supplied puzzle.
    pub fn new(vdf: &'a WesolowskiVdf) -> Self {
        WesolowskiVerifier { vdf }
    }

    /// Verifies the unsigned proof and output against the puzzle.
    ///
    /// Both values must be in the range from one to the modulus minus one.
    /// Leading zero bytes do not affect either value.
    pub fn verify(&self, solution: &Solution) -> bool {
        self.verify_bytes(&solution.first, &solution.second)
    }

    /// Verifies borrowed unsigned proof and output bytes.
    ///
    /// Returns false for invalid values, a failed hash, or a proof mismatch.
    pub(crate) fn verify_bytes(&self, proof: &[u8], output: &[u8]) -> bool {
        let modulus = self.vdf.modulus();
        let Some(proof) = decode_residue(proof, modulus) else {
            return false;
        };
        let Some(output) = decode_residue(output, modulus) else {
            return false;
        };
        let Ok(prime) = self.vdf.challenge_prime(&output) else {
            return false;
        };

        // The verifier checks output = base^(2^iterations mod prime) * proof^prime mod N.
        let Ok(remainder) = Integer::from(2).pow_mod(self.vdf.iterations(), &prime) else {
            return false;
        };
        let Some(base_power) = self.vdf.base().pow_mod_ref(&remainder, modulus) else {
            return false;
        };
        let Ok(mut product) = proof.pow_mod(&prime, modulus) else {
            return false;
        };
        product *= Integer::from(base_power);
        product %= modulus;
        product == output
    }
}

fn decode_residue(bytes: &[u8], modulus: &Integer) -> Option<Integer> {
    // Preserve zero padding while limiting GMP imports to the modulus width.
    let excess = bytes
        .len()
        .saturating_sub(modulus.significant_digits::<u8>());
    let (padding, digits) = bytes.split_at(excess);
    if padding.iter().any(|&byte| byte != 0) {
        return None;
    }
    let value = Integer::from_digits(digits, Order::MsfBe);
    (!value.is_zero() && &value < modulus).then_some(value)
}

#[cfg(test)]
mod tests {
    use crate::prover::{CancellationToken, WesolowskiProver};

    use super::*;

    #[test]
    fn verifies_padded_residues_and_rejects_values_outside_the_modulus() {
        // For base 2, two squarings give 16. The quotient proof is one.
        let vdf = WesolowskiVdf::new(128, 1, vec![2], vec![1, 1]);
        let verifier = WesolowskiVerifier::new(&vdf);
        assert!(verifier.verify_bytes(&[0, 0, 1], &[0, 0, 16]));
        assert!(!verifier.verify_bytes(&[1, 1], &[16]));
        assert!(!verifier.verify_bytes(&[1, 2], &[16]));
        assert!(!verifier.verify_bytes(&[1, 0, 1], &[16]));
        assert!(!verifier.verify_bytes(&[1], &[1, 0, 16]));
    }

    #[test]
    fn test_verifier_basic() {
        let lambda = 128u32;
        let time_bits = 20u32;
        let input = vec![1, 2, 3, 4];
        let modulus = vec![5, 6, 7, 8];

        let vdf = WesolowskiVdf::new(lambda, time_bits, input, modulus);
        let _verifier = WesolowskiVerifier::new(&vdf);

        assert!(!vdf.modulus().is_zero());
        assert!(!vdf.base().is_zero());
        assert!(!vdf.iterations().is_zero());
    }

    #[test]
    fn test_verifier_with_empty_solution() {
        let lambda = 128u32;
        let time_bits = 20u32;
        let input = vec![1, 2, 3, 4];
        let modulus = vec![5, 6, 7, 8];

        let vdf = WesolowskiVdf::new(lambda, time_bits, input, modulus);
        let verifier = WesolowskiVerifier::new(&vdf);

        let solution = Solution {
            first: vec![],
            second: vec![],
        };

        let result = verifier.verify(&solution);
        assert!(!result);
    }

    #[test]
    fn test_prove_and_verify() {
        let lambda = 128u32;
        let time_bits = 4u32;

        let modulus = vec![0x01, 0x01];
        let input = vec![0x02];

        let vdf = WesolowskiVdf::new(lambda, time_bits, input, modulus);
        let verifier = WesolowskiVerifier::new(&vdf);
        let stop_flag = CancellationToken::new();

        let prover = WesolowskiProver::new(&vdf);
        let solution = prover.prove(&stop_flag);

        assert!(!solution.first.is_empty());
        assert!(!solution.second.is_empty());

        let is_valid = verifier.verify(&solution);
        assert!(is_valid, "Generated proof should be valid");
    }

    #[test]
    fn test_prove_verify_different_time_bits() {
        let lambda = 128u32;
        let modulus = vec![0x01, 0x01];
        let input = vec![0x03];

        for time_bits in [2u32, 3u32, 5u32] {
            let vdf = WesolowskiVdf::new(lambda, time_bits, input.clone(), modulus.clone());
            let verifier = WesolowskiVerifier::new(&vdf);
            let stop_flag = CancellationToken::new();

            let prover = WesolowskiProver::new(&vdf);
            let solution = prover.prove(&stop_flag);

            assert!(
                !solution.first.is_empty(),
                "Solution should not be empty for time_bits={}",
                time_bits
            );
            assert!(
                !solution.second.is_empty(),
                "Solution should not be empty for time_bits={}",
                time_bits
            );

            let is_valid = verifier.verify(&solution);
            assert!(
                is_valid,
                "Generated proof should be valid for time_bits={}",
                time_bits
            );
        }
    }

    #[test]
    fn test_verify_with_invalid_proof() {
        let lambda = 128u32;
        let time_bits = 4u32;
        let modulus = vec![0x01, 0x01];
        let input = vec![0x02];

        let vdf = WesolowskiVdf::new(lambda, time_bits, input, modulus);
        let verifier = WesolowskiVerifier::new(&vdf);
        let stop_flag = CancellationToken::new();

        let prover = WesolowskiProver::new(&vdf);
        let valid_solution = prover.prove(&stop_flag);

        let mut invalid_solution_1 = Solution {
            first: valid_solution.first.clone(),
            second: valid_solution.second.clone(),
        };

        if !invalid_solution_1.first.is_empty() {
            invalid_solution_1.first[0] = invalid_solution_1.first[0].wrapping_add(1);
        }

        let mut invalid_solution_2 = Solution {
            first: valid_solution.first.clone(),
            second: valid_solution.second.clone(),
        };

        if !invalid_solution_2.second.is_empty() {
            invalid_solution_2.second[0] = invalid_solution_2.second[0].wrapping_add(1);
        }

        assert!(
            !verifier.verify(&invalid_solution_1),
            "Corrupted proof should be invalid"
        );
        assert!(
            !verifier.verify(&invalid_solution_2),
            "Corrupted solution should be invalid"
        );
    }

    #[test]
    fn test_verify_with_zero_values() {
        let lambda = 128u32;
        let time_bits = 4u32;
        let modulus = vec![0x01, 0x01];
        let input = vec![0x02];

        let vdf = WesolowskiVdf::new(lambda, time_bits, input, modulus);
        let verifier = WesolowskiVerifier::new(&vdf);

        let zero_pi_solution = Solution {
            first: vec![0x00],
            second: vec![0x01],
        };
        assert!(
            !verifier.verify(&zero_pi_solution),
            "Zero proof should be invalid"
        );

        let zero_y_solution = Solution {
            first: vec![0x01],
            second: vec![0x00],
        };
        assert!(
            !verifier.verify(&zero_y_solution),
            "Zero solution should be invalid"
        );
    }

    #[test]
    fn test_different_inputs_produce_different_solutions() {
        let lambda = 128u32;
        let time_bits = 6u32;
        let modulus = vec![0xff, 0xff, 0xff, 0xff];

        let vdf1 = WesolowskiVdf::new(lambda, time_bits, vec![0x12, 0x34], modulus.clone());
        let verifier1 = WesolowskiVerifier::new(&vdf1);
        let vdf2 = WesolowskiVdf::new(lambda, time_bits, vec![0x56, 0x78], modulus.clone());
        let verifier2 = WesolowskiVerifier::new(&vdf2);

        let stop_flag = CancellationToken::new();

        let prover1 = WesolowskiProver::new(&vdf1);
        let prover2 = WesolowskiProver::new(&vdf2);
        let solution1 = prover1.prove(&stop_flag);
        let solution2 = prover2.prove(&stop_flag);

        let proofs_different = solution1.first != solution2.first;
        let solutions_different = solution1.second != solution2.second;
        assert!(
            proofs_different || solutions_different,
            "Different inputs should produce different proofs or solutions"
        );

        assert!(
            verifier1.verify(&solution1),
            "Solution1 should verify with verifier1"
        );
        assert!(
            verifier2.verify(&solution2),
            "Solution2 should verify with verifier2"
        );

        assert!(
            !verifier1.verify(&solution2),
            "Solution2 should not verify with verifier1"
        );
        assert!(
            !verifier2.verify(&solution1),
            "Solution1 should not verify with verifier2"
        );
    }

    #[test]
    fn test_cancellation_token_functionality() {
        let cancellation_token = CancellationToken::new();

        assert!(!cancellation_token.is_cancelled());

        cancellation_token.cancel();
        assert!(cancellation_token.is_cancelled());

        assert!(cancellation_token.is_cancelled());
    }

    #[test]
    fn test_large_modulus_handling() {
        let lambda = 128u32;
        let time_bits = 4u32;
        let modulus = vec![0xFF, 0xFF, 0xFF, 0xFF];
        let input = vec![0x12, 0x34];

        let vdf = WesolowskiVdf::new(lambda, time_bits, input, modulus);
        let verifier = WesolowskiVerifier::new(&vdf);
        let stop_flag = CancellationToken::new();

        let prover = WesolowskiProver::new(&vdf);
        let solution = prover.prove(&stop_flag);

        assert!(!solution.first.is_empty());
        assert!(!solution.second.is_empty());

        assert!(verifier.verify(&solution));
    }

    #[test]
    fn test_edge_case_time_bits() {
        let lambda = 128u32;
        let time_bits = 1u32;
        let modulus = vec![0x01, 0x01];
        let input = vec![0x02];

        let vdf = WesolowskiVdf::new(lambda, time_bits, input, modulus);
        let verifier = WesolowskiVerifier::new(&vdf);
        let stop_flag = CancellationToken::new();

        let prover = WesolowskiProver::new(&vdf);
        let solution = prover.prove(&stop_flag);

        assert!(!solution.first.is_empty());
        assert!(!solution.second.is_empty());
        assert!(verifier.verify(&solution));
    }
}
