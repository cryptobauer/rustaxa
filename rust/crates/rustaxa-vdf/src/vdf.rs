//! Wesolowski puzzle parameters and proof output.

use crate::{hash::HashToPrime, puzzle::RswPuzzle};

/// Proof and output in unsigned, most-significant-byte-first order.
///
/// The low-level prover returns two empty fields when it cannot finish.
pub struct Solution {
    pub first: Vec<u8>,
    pub second: Vec<u8>,
}

/// A reduced puzzle input, iteration count, modulus, and hash-to-prime bound.
pub struct WesolowskiVdf {
    puzzle: RswPuzzle,
    hash: HashToPrime,
}

impl WesolowskiVdf {
    /// Reduces the unsigned input modulo the nonzero modulus.
    ///
    /// The puzzle performs `2^time_bits` squaring iterations. A zero modulus
    /// causes the reduction to panic.
    pub fn new(lambda: u32, time_bits: u32, input: Vec<u8>, modulus: Vec<u8>) -> Self {
        Self::from_bytes(lambda, time_bits, &input, &modulus)
    }

    /// Builds the same puzzle from borrowed input and modulus bytes.
    pub(crate) fn from_bytes(lambda: u32, time_bits: u32, input: &[u8], modulus: &[u8]) -> Self {
        let puzzle = RswPuzzle::new(time_bits, input, modulus);
        let hash = HashToPrime::new(lambda);

        WesolowskiVdf { puzzle, hash }
    }

    /// Borrows the input reduced modulo the puzzle modulus.
    pub fn base(&self) -> &rug::Integer {
        self.puzzle.base()
    }

    /// Borrows the exact number of squaring iterations.
    pub fn iterations(&self) -> &rug::Integer {
        self.puzzle.iterations()
    }

    /// Borrows the puzzle modulus.
    pub fn modulus(&self) -> &rug::Integer {
        self.puzzle.modulus()
    }

    /// Derives a prime from the supplied integer with this puzzle's bound.
    pub fn hash_to_prime(&self, input: &rug::Integer) -> Result<rug::Integer, String> {
        self.hash.hash_to_prime(input)
    }

    /// Derives the challenge prime by hashing the base and puzzle output.
    ///
    /// The base is shifted by the bit width of the modulus before the output
    /// is added, as required by the legacy proof format.
    pub(crate) fn challenge_prime(&self, output: &rug::Integer) -> Result<rug::Integer, String> {
        let mut input = self.base().clone();
        input <<= self.modulus().significant_bits();
        input += output;
        self.hash_to_prime(&input)
    }
}
