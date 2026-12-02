use rug::Integer;
use rustaxa_vdf::hash::HashToPrime;
use rustaxa_vdf::prover::{CancellationToken, WesolowskiProver};
use rustaxa_vdf::vdf::{Solution, WesolowskiVdf};
use rustaxa_vdf::verifier::WesolowskiVerifier;
use std::thread;

#[test]
fn verified_output_matches_modular_exponentiation() {
    for (lambda, time_bits, input, modulus) in [
        (32, 6, 1u32, 7u32),
        (64, 8, 0x0203, 0x0b0d),
        (128, 10, 0x05070b, 0x111317),
    ] {
        let vdf = WesolowskiVdf::new(
            lambda,
            time_bits,
            input.to_be_bytes().to_vec(),
            modulus.to_be_bytes().to_vec(),
        );
        let proof = WesolowskiProver::new(&vdf).prove(&CancellationToken::new());
        let exponent = Integer::from(1) << (1u32 << time_bits);
        let output = Integer::from(input)
            .pow_mod(&exponent, &Integer::from(modulus))
            .unwrap();
        assert_eq!(
            proof.second,
            output.to_digits::<u8>(rug::integer::Order::MsfBe)
        );
        assert!(WesolowskiVerifier::new(&vdf).verify(&proof));
    }
}

#[test]
fn independent_hash_calls_return_the_same_prime_for_each_seed() {
    let hash = HashToPrime::new(128);
    let seeds = [0, 1000, 2000, 3000].map(Integer::from);
    let expected = seeds
        .each_ref()
        .map(|seed| hash.hash_to_prime(seed).unwrap());
    thread::scope(|scope| {
        let handles = seeds
            .each_ref()
            .map(|seed| scope.spawn(|| hash.hash_to_prime(seed).unwrap()));
        for (handle, prime) in handles.into_iter().zip(expected) {
            assert_eq!(handle.join().unwrap(), prime);
        }
    });
}

#[test]
fn verifier_rejects_invalid_proof_and_output() {
    let vdf = WesolowskiVdf::new(64, 8, vec![5], vec![13, 17]);
    let verifier = WesolowskiVerifier::new(&vdf);
    let valid = WesolowskiProver::new(&vdf).prove(&CancellationToken::new());
    assert!(verifier.verify(&valid));

    let mut wrong_proof = valid.first.clone();
    wrong_proof[0] ^= 1;
    let mut wrong_output = valid.second.clone();
    wrong_output[0] ^= 1;
    for (first, second) in [
        (wrong_proof, valid.second),
        (valid.first, wrong_output),
        (vec![], vec![]),
        (vec![0], vec![0]),
        (vec![1, 2, 3, 4], vec![5, 6, 7, 8]),
        (vec![255; 16], vec![255; 16]),
    ] {
        assert!(!verifier.verify(&Solution { first, second }));
    }
}
