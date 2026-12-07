//! Independent Wesolowski vectors for modular verification.

use rug::{Integer, integer::Order};
use rustaxa_vdf::{
    vdf::{Solution, WesolowskiVdf},
    verifier::WesolowskiVerifier,
};

fn bytes(hex: &str) -> Vec<u8> {
    Integer::from_str_radix(hex, 16)
        .unwrap()
        .to_digits(Order::MsfBe)
}

#[test]
fn verifies_independent_wesolowski_vectors_and_rejects_altered_inputs() {
    // Python integer arithmetic computes output = base^(2^iterations) mod N
    // and proof = base^floor(2^iterations / prime) mod N. Direct GMP C calls
    // derive the challenge from the base followed by the output.
    let vectors = [
        (
            8,
            64,
            "2d793bca47da5",
            "61",
            "21bd95bace064",
            "2cf7a1691d0fa",
        ),
        (
            9,
            100,
            "ffffffffffffffff0000000000000044",
            "1234567890abcdef",
            "ee9f90c1967e02ca43735bb12fb2ab45",
            "a9b3dd9894c34d1f2f6819f4a37d6591",
        ),
        (
            10,
            128,
            "fffffffffffffffeffffffffffffffc5",
            "cafec0ffee11",
            "fee3cd4a5988102139645171b7edb650",
            "fc0621a4b7ac407d76971db1fd4c478c",
        ),
    ];

    for (difficulty, lambda, modulus, input, proof, output) in vectors {
        let modulus = bytes(modulus);
        let input = bytes(input);
        let proof = bytes(proof);
        let output = bytes(output);
        let vdf = WesolowskiVdf::new(lambda, difficulty, input.clone(), modulus.clone());
        let verifier = WesolowskiVerifier::new(&vdf);

        let valid = Solution {
            first: proof.clone(),
            second: output.clone(),
        };
        assert!(verifier.verify(&valid));
        assert!(verifier.verify(&Solution {
            first: [vec![0; 17], proof.clone()].concat(),
            second: [vec![0; 19], output.clone()].concat(),
        }));

        let mut different_proof = proof.clone();
        *different_proof.last_mut().unwrap() ^= 1;
        assert!(!verifier.verify(&Solution {
            first: different_proof,
            second: output.clone(),
        }));
        let mut different_output = output;
        *different_output.last_mut().unwrap() ^= 1;
        assert!(!verifier.verify(&Solution {
            first: proof,
            second: different_output,
        }));

        let mut different_input = input;
        *different_input.last_mut().unwrap() ^= 1;
        let changed = WesolowskiVdf::new(lambda, difficulty, different_input, modulus);
        assert!(!WesolowskiVerifier::new(&changed).verify(&valid));
    }
}
