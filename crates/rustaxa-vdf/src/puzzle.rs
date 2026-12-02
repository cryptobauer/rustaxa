//! Rivest–Shamir–Wagner time-lock puzzle parameters.

/// The reduced base, modulus, and sequential squaring count.
pub struct RswPuzzle {
    time_bits: u32,
    base: rug::Integer,
    modulus: rug::Integer,
    iterations: rug::Integer,
}

impl RswPuzzle {
    /// Reads unsigned big-endian values and reduces the input modulo the modulus.
    ///
    /// # Panics
    ///
    /// Panics if the modulus is empty or zero.
    pub fn new(time_bits: u32, input: &[u8], modulus: &[u8]) -> Self {
        let base = rug::Integer::from_digits(input, rug::integer::Order::MsfBe);
        let modulus = rug::Integer::from_digits(modulus, rug::integer::Order::MsfBe);
        let iterations = rug::Integer::from(1) << time_bits;
        let base = base % &modulus;

        RswPuzzle {
            time_bits,
            base,
            modulus,
            iterations,
        }
    }

    /// Returns the base-two logarithm of the squaring count.
    pub fn time_bits(&self) -> u32 {
        self.time_bits
    }

    /// Borrows the reduced input.
    pub fn base(&self) -> &rug::Integer {
        &self.base
    }

    /// Borrows the puzzle modulus.
    pub fn modulus(&self) -> &rug::Integer {
        &self.modulus
    }

    /// Borrows the exact number of squarings, `2^time_bits`.
    pub fn iterations(&self) -> &rug::Integer {
        &self.iterations
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_puzzle_initialization() {
        let puzzle = RswPuzzle::new(101, &[0, 1, 2, 3], &[0, 1, 1]);
        assert_eq!(puzzle.time_bits(), 101);
        assert_eq!(puzzle.base(), &2); // 66051 mod 257
        assert_eq!(puzzle.modulus(), &257);
        assert_eq!(puzzle.iterations(), &(1_u128 << 101));
    }
}
