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

#[test]
fn verifies_independent_proof_with_the_legacy_modulus() {
    use rustaxa_vdf::sortition::LEGACY_ASCII_HEX_MODULUS;

    // Independent Python integer powers and the GMP challenge stream produced this vector.
    let input = bytes(concat!(
        "a0000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e",
        "1fa0202122232425262728292a2b2c2d2e2f303132333435363738393a3b3c3d",
        "3e3f",
    ));
    let proof = bytes(concat!(
        "2a4d3e593ed8afd9ce0e7bf746ef937507a4b327082825b0a8848a32d84f6be5",
        "b03fb0e695036c183de1e6fc5feb420fe24a2fd40a5253b2b6d2ee61500de246",
        "b7b09850b111484409552506838b27bd465a4ab2f761356506e47af572848663",
        "2a58e154926ddc162d28312c1a8275059899e5f0920c68ebd8c68714ecb765e8",
        "cfd95ab37f9c73ffe8867ee5e59fffe224e68b1485dfd1d58ba541c92dabf59d",
        "ac3de19f06f331de254b092a971645aceb4191aebebd826b213f391df0f8c159",
        "a92e59f964d17ab1b6c4bce42220dd5dafa7f18ac47e2f4d3b0ec83a59afe41d",
        "d1348acd6e70e887ce3e0f57525b4f4b3fb4946034886fc7218f375bb0410096",
    ));
    let output = bytes(concat!(
        "2741c3f1c2665d4a6d9460140219845443e9da4f41df362271952c63a26bc218",
        "1d8571b2513749080005401a0aa7e22ce20554df50ecbcba1f159d0e45d49d84",
        "9a7a130f8673826cba9d328f3f34a810e6b3c9f2ba93af788f9b103685bff046",
        "98a29753ce173ce7aaf6697baf0cfc8ce8e038538bc4447da72976301e6f7e89",
        "8b2375c3b63a596f5db3ac718e55d9ea1383cc57d6fd598191672ab72d8f3012",
        "0249066786946872e22c0c823fdb1f2b02a237e9b8ef3c41346ff135641a75b0",
        "f69738e22de95e93192ebe5b0f36d733fdabf1193449b3f11eaee3c8dcf6fa34",
        "e4f5b7e7c6a1e81e63ca4c0cad0c514adc7d68eed2ebb1150d57cff2623f16a3",
    ));
    let vdf = WesolowskiVdf::new(100, 12, input, LEGACY_ASCII_HEX_MODULUS.to_vec());

    let verifier = WesolowskiVerifier::new(&vdf);
    let verify = |first| {
        verifier.verify(&Solution {
            first,
            second: output.clone(),
        })
    };
    assert!(verify(proof.clone()));
    assert!(verify([vec![0], proof.clone()].concat()));
    assert!(!verify(LEGACY_ASCII_HEX_MODULUS.to_vec()));
    assert!(!verify(vec![0]));
    let mut altered = proof;
    *altered.last_mut().unwrap() ^= 1;
    assert!(!verify(altered));
}
