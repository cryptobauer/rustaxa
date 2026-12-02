//! Compare the public VRF API with the Taraxa C implementation at
//! a05d2152a9e9273c696c2d6d8bc06fede0ea4c7b. Public test seeds and messages
//! are SHAKE256 outputs for the ASCII label `rustaxa/vrf/draft03/v1/{role}/{case}`.
//! Use role `seed` for 32 bytes or `message` for the length in the case name.
//! The PBFT message is the RLP encoding of period 42, round 3, step 2.
//! The C implementation supplied all cryptographic results. The four invalid
//! lengths exercise the Rust API because the C API takes fixed-size buffers.

use rustaxa_vdf::vrf;

fn rows<const N: usize>(table: &str) -> impl Iterator<Item = [&str; N]> {
    table.lines().skip(1).map(|line| {
        line.split('\t')
            .collect::<Vec<_>>()
            .try_into()
            .expect("fixture column count")
    })
}

fn bytes(hex: &str) -> Vec<u8> {
    assert!(hex.len().is_multiple_of(2));
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex fixture"))
        .collect()
}

#[test]
fn signing_matches_the_c_oracle() {
    const TABLE: &str = include_str!("fixtures/vrf_draft03/sign.tsv");
    assert_eq!(rows::<6>(TABLE).count(), 32);
    for [case, seed, message, key, proof, output] in rows(TABLE) {
        let seed = bytes(seed).try_into().unwrap();
        let (public, secret) = vrf::keypair_from_seed(&seed).unwrap();
        assert!(vrf::is_valid_public_key(&public).unwrap(), "{case}");
        assert_eq!(public.as_slice(), bytes(key), "{case}");
        assert_eq!(&secret[..32], &seed, "{case}");
        assert_eq!(&secret[32..], public, "{case}");
        assert_eq!(
            vrf::validated_public_key_from_secret(secret.as_slice()).unwrap(),
            public,
            "{case}"
        );

        let proof = bytes(proof);
        let message = bytes(message);
        assert_eq!(
            vrf::prove(secret.as_slice(), &message).unwrap().as_slice(),
            proof,
            "{case}"
        );
        let expected_output = bytes(output).try_into().unwrap();
        assert_eq!(
            vrf::verify_output(&public, &proof, &message).unwrap(),
            Some(expected_output),
            "{case}"
        );
        assert_eq!(
            vrf::proof_to_hash(&proof).unwrap(),
            expected_output,
            "{case}"
        );
    }
}

#[test]
fn strict_verification_and_proof_hashing_match_the_c_oracle() {
    const TABLE: &str = include_str!("fixtures/vrf_draft03/verify.tsv");
    assert_eq!(rows::<6>(TABLE).count(), 179);
    for [case, key, message, proof, verify, hash] in rows(TABLE) {
        let proof = bytes(proof);
        let verified = vrf::verify_output(&bytes(key), &proof, &bytes(message));
        match verify {
            "shape" => assert!(verified.is_err(), "{case}"),
            "reject" => assert_eq!(verified.unwrap(), None, "{case}"),
            output => assert_eq!(
                verified.unwrap(),
                Some(bytes(output).try_into().unwrap()),
                "{case}"
            ),
        }
        let hashed = vrf::proof_to_hash(&proof);
        match hash {
            "shape" | "reject" => assert!(hashed.is_err(), "{case}"),
            output => assert_eq!(hashed.unwrap().as_slice(), bytes(output), "{case}"),
        }
    }
}

#[test]
fn public_key_admission_matches_the_c_oracle() {
    const TABLE: &str = include_str!("fixtures/vrf_draft03/keys.tsv");
    assert_eq!(rows::<3>(TABLE).count(), 7);
    for [case, key, valid] in rows(TABLE) {
        assert_eq!(
            vrf::is_valid_public_key(&bytes(key)).unwrap(),
            valid.parse::<bool>().unwrap(),
            "{case}"
        );
    }
}

#[test]
fn raw_proving_matches_the_c_oracle_for_inconsistent_wallets() {
    const TABLE: &str = include_str!("fixtures/vrf_draft03/wallet.tsv");
    assert_eq!(rows::<4>(TABLE).count(), 4);
    for [case, wallet, message, proof] in rows(TABLE) {
        let wallet = bytes(wallet);
        assert_eq!(
            vrf::public_key_from_secret(&wallet).unwrap(),
            &wallet[32..],
            "{case}"
        );
        assert!(
            vrf::validated_public_key_from_secret(&wallet).is_err(),
            "{case}"
        );
        let result = vrf::prove(&wallet, &bytes(message));
        match proof {
            "reject" => assert!(result.is_err(), "{case}"),
            proof => assert_eq!(result.unwrap().as_slice(), bytes(proof), "{case}"),
        }
    }
}
