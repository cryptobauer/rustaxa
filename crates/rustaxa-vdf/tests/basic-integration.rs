use rustaxa_vdf::prover::{CancellationToken, WesolowskiProver};
use rustaxa_vdf::vdf::WesolowskiVdf;
use rustaxa_vdf::verifier::WesolowskiVerifier;

#[test]
fn proof_and_output_match_the_cpp_prover() {
    // Case 1 in submodules/taraxa-vdf/test/test_ProverWesolowski.cpp.
    let modulus = 799_979_478_482_341_u64.to_be_bytes();
    let vdf = WesolowskiVdf::new(20, 8, vec![97], modulus.to_vec());
    let solution = WesolowskiProver::new(&vdf).prove(&CancellationToken::new());
    assert_eq!(solution.first, [0x02, 0x87, 0x00, 0xfd, 0x0f, 0xe4, 0x72]);
    assert_eq!(solution.second, [0x02, 0xcf, 0x7a, 0x16, 0x91, 0xd0, 0xfa]);
    assert!(WesolowskiVerifier::new(&vdf).verify(&solution));
}
