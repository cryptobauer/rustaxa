//! Checks legacy VDF encoding, verification and embedded VRF proof handling.

use super::*;

fn dag_block_with_vdf_payload(vdf_payload: Vec<u8>) -> Vec<u8> {
    let mut block = RlpStream::new_list(8);
    block.append(&h(1));
    block.append(&1u64);
    block.append(&0u64);
    block.append(&vdf_payload);
    block.begin_list(0);
    block.begin_list(0);
    block.append(&&[0u8; 65][..]);
    block.append(&123u64);
    block.out().to_vec()
}

#[test]
fn dag_vrf_input_is_legacy_level_and_period_hash_rlp() {
    let block_level = 12_u64;
    let proposal_period_hash = h(99);
    let mut expected = RlpStream::new();
    expected.append(&block_level);
    expected.append(&proposal_period_hash);

    assert_eq!(
        construct_dag_vrf_input(block_level, proposal_period_hash),
        expected.out().to_vec()
    );
}

#[test]
fn dag_block_transaction_hashes_preserves_order_and_duplicates() {
    let transactions = vec![h(1), h(2), h(1)];
    let block_rlp = dag_block_rlp_with_vdf(vec![0xAB_u8], &transactions);

    assert_eq!(
        dag_block_transaction_hashes(&block_rlp)
            .expect("transaction hashes should decode from DAG block payload"),
        transactions
    );
}

#[test]
fn dag_vdf_message_is_pivot_and_transactions_rlp() {
    let transactions = vec![h(12), h(13)];
    let mut initial_payload = RlpStream::new_list(4);
    initial_payload.append(&vec![0x11_u8; 80]);
    initial_payload.append(&vec![0x22_u8]);
    initial_payload.append(&vec![0x33_u8]);
    initial_payload.append(&1u16);
    let block_rlp = dag_block_rlp_with_vdf(initial_payload.out().to_vec(), &transactions);

    let mut expected = RlpStream::new();
    expected.append(&h(1));
    for tx in &transactions {
        expected.append(tx);
    }

    assert_eq!(
        construct_dag_vdf_message_from_block_rlp(&block_rlp).unwrap(),
        expected.out().to_vec()
    );
}

#[test]
fn dag_vdf_sortition_from_block_verifies_embedded_inputs() {
    let proposal_period_hash = h(77);
    let transactions = vec![h(12), h(13)];
    let block_level = 7_u64;
    let sortition_params = LegacySortitionParams {
        vrf_threshold_upper: 0x5ff,
        vdf_difficulty_min: 5,
        vdf_difficulty_max: 10,
        vdf_difficulty_stale: 9,
        vdf_lambda_bound: 64,
    };
    let sortition_params_for_input = crate::sortition::SortitionParams {
        vrf: crate::sortition::VrfParams {
            threshold_upper: 0x5ff,
        },
        vdf: crate::sortition::VdfParams {
            difficulty_min: 5,
            difficulty_max: 10,
            difficulty_stale: 9,
            lambda_bound: 64,
        },
    };

    let placeholder_payload =
        dag_block_rlp_with_vdf(vdf_payload_rlp(5, vec![1], vec![2]), &transactions);
    let vdf_input = construct_dag_vdf_message_from_block_rlp(&placeholder_payload).unwrap();
    let vrf_input = construct_dag_vrf_input(block_level, proposal_period_hash);
    let proof = sortition::prove_legacy_vdf_sortition(
        sortition_params,
        &SECRET_KEY,
        &vrf_input,
        &vdf_input,
        1,
        1,
        &CancellationToken::new(),
    )
    .expect("proof generation should succeed");

    let mut vdf_payload = RlpStream::new_list(4);
    vdf_payload.append(&&proof.vrf_proof[..]);
    vdf_payload.append(&proof.vdf_proof);
    vdf_payload.append(&proof.vdf_output);
    vdf_payload.append(&proof.difficulty);
    let block_rlp = dag_block_rlp_with_vdf(vdf_payload.out().to_vec(), &transactions);

    let result = verify_dag_vdf_sortition_from_block(DagVdfSortitionBlockInput {
        block_rlp,
        block_level,
        proposal_period_hash,
        vrf_public_key: public_key_from_secret(&SECRET_KEY).expect("public key from fixed secret"),
        sortition_params: sortition_params_for_input,
        sender_eligible_vote_count: 1,
        vdf_sortition_max_vote_count: 1,
    })
    .unwrap();

    assert_eq!(result.vdf_status, DAG_VERIFY_VDF_STATUS_VALID);
    assert_eq!(result.difficulty, result.expected_difficulty);
}

#[test]
fn dag_vdf_sortition_from_block_rejects_level_mismatch() {
    let transactions = vec![h(12), h(13)];
    let placeholder_payload =
        dag_block_rlp_with_vdf(vdf_payload_rlp(5, vec![1], vec![2]), &transactions);
    let err = verify_dag_vdf_sortition_from_block(DagVdfSortitionBlockInput {
        block_rlp: placeholder_payload,
        block_level: 999,
        proposal_period_hash: h(77),
        vrf_public_key: [0_u8; 32],
        sortition_params: crate::sortition::SortitionParams {
            vrf: crate::sortition::VrfParams {
                threshold_upper: 1_000,
            },
            vdf: crate::sortition::VdfParams {
                difficulty_min: 1,
                difficulty_max: 1,
                difficulty_stale: 1,
                lambda_bound: 6,
            },
        },
        sender_eligible_vote_count: 100,
        vdf_sortition_max_vote_count: 100,
    })
    .expect_err("level mismatch should fail");

    assert!(err.to_string().contains("block level mismatch"));
}

#[test]
fn verify_dag_vdf_sortition_rejects_invalid_payload() {
    let mut vdf_payload = RlpStream::new_list(3);
    vdf_payload.append(&vec![0x11u8; 80]);
    vdf_payload.append(&vec![0x22u8]);
    vdf_payload.append(&vec![0x33u8]);

    let result = verify_dag_vdf_sortition(DagVdfSortitionInput {
        block_rlp: dag_block_with_vdf_payload(vdf_payload.out().to_vec()),
        vdf_input: vec![0x01],
        sortition_params: crate::sortition::SortitionParams {
            vrf: crate::sortition::VrfParams {
                threshold_upper: 1_000,
            },
            vdf: crate::sortition::VdfParams {
                difficulty_min: 1,
                difficulty_max: 1,
                difficulty_stale: 1,
                lambda_bound: 6,
            },
        },
        vrf_output: [0u8; 64],
        vrf_public_key: Vec::new(),
        vrf_input: Vec::new(),
        sender_eligible_vote_count: 100,
        vdf_sortition_max_vote_count: 100,
    })
    .expect_err("invalid VDF payload field count should be an operational error");

    assert!(
        result
            .to_string()
            .contains("decode DAG block VDF sortition payload")
    );
}

#[test]
fn verify_dag_vdf_sortition_rejects_invalid_difficulty_or_proof_as_data() {
    let mut vdf_payload = RlpStream::new_list(4);
    vdf_payload.append(&vec![0x11u8; 80]);
    vdf_payload.append(&vec![0x22u8]);
    vdf_payload.append(&vec![0x33u8]);
    vdf_payload.append(&999u16);

    let result = verify_dag_vdf_sortition(DagVdfSortitionInput {
        block_rlp: dag_block_with_vdf_payload(vdf_payload.out().to_vec()),
        vdf_input: vec![0x01],
        sortition_params: crate::sortition::SortitionParams {
            vrf: crate::sortition::VrfParams {
                threshold_upper: 1_000,
            },
            vdf: crate::sortition::VdfParams {
                difficulty_min: 1,
                difficulty_max: 1,
                difficulty_stale: 1,
                lambda_bound: 6,
            },
        },
        vrf_output: [0u8; 64],
        vrf_public_key: Vec::new(),
        vrf_input: Vec::new(),
        sender_eligible_vote_count: 100,
        vdf_sortition_max_vote_count: 100,
    })
    .expect("verification should complete");

    assert_eq!(result.vdf_status, DAG_VERIFY_VDF_STATUS_INVALID);
    assert_eq!(result.difficulty, 999);
    assert_eq!(result.expected_difficulty, 1);
}

#[test]
fn dag_vdf_sortition_extracts_vrf_proof_from_block_rlp() {
    let block_rlp = dag_block_rlp_with_vdf(vdf_payload_rlp(4, vec![1], vec![2]), &[h(2)]);

    let proof = extract_dag_vdf_vrf_proof(&block_rlp).unwrap();

    assert_eq!(proof, [0xAB_u8; 80]);
}

#[test]
fn dag_vdf_sortition_verifies_matching_difficulty_and_solution() {
    let transactions = vec![h(2), h(3)];
    let difficulty = 4_u16;
    let vdf = rustaxa_vdf::vdf::WesolowskiVdf::new(
        128,
        u32::from(difficulty),
        dag_vdf_test_input(&transactions),
        rustaxa_vdf::vdf_sortition::legacy_vdf_modulus_ascii_hex().to_vec(),
    );
    let solution = WesolowskiProver::new(&vdf).prove(&CancellationToken::new());
    let block_rlp = dag_block_rlp_with_vdf(
        vdf_payload_rlp(difficulty, solution.first, solution.second),
        &transactions,
    );

    let result = verify_dag_vdf_sortition(DagVdfSortitionInput {
        block_rlp,
        vdf_input: dag_vdf_test_input(&transactions),
        sortition_params: sortition_params_for_vdf_tests(difficulty),
        vrf_output: [0_u8; 64],
        vrf_public_key: Vec::new(),
        vrf_input: Vec::new(),
        sender_eligible_vote_count: 1,
        vdf_sortition_max_vote_count: 1000,
    })
    .unwrap();

    assert_eq!(result.vdf_status, DAG_VERIFY_VDF_STATUS_VALID);
    assert_eq!(result.difficulty, difficulty);
    assert_eq!(result.expected_difficulty, difficulty);
}

#[test]
fn dag_vdf_sortition_verifies_embedded_vrf_proof() {
    let sortition_input = LegacySortitionParams {
        vrf_threshold_upper: 0x5ff,
        vdf_difficulty_min: 5,
        vdf_difficulty_max: 10,
        vdf_difficulty_stale: 9,
        vdf_lambda_bound: 64,
    };
    let vrf_input = vec![0xA1, 0x02, 0x03];
    let vdf_input = vec![0xB1, 0x04];
    let proof = sortition::prove_legacy_vdf_sortition(
        sortition_input,
        &SECRET_KEY,
        &vrf_input,
        &vdf_input,
        1,
        1,
        &CancellationToken::new(),
    )
    .expect("proof generation should succeed");

    let mut vdf_payload = RlpStream::new_list(4);
    vdf_payload.append(&&proof.vrf_proof[..]);
    vdf_payload.append(&proof.vdf_proof);
    vdf_payload.append(&proof.vdf_output);
    vdf_payload.append(&proof.difficulty);
    let block_rlp = dag_block_with_vdf_payload(vdf_payload.out().to_vec());

    let result = verify_dag_vdf_sortition(DagVdfSortitionInput {
        block_rlp,
        vdf_input,
        sortition_params: crate::sortition::SortitionParams {
            vrf: crate::sortition::VrfParams {
                threshold_upper: 0x5ff,
            },
            vdf: crate::sortition::VdfParams {
                difficulty_min: 5,
                difficulty_max: 10,
                difficulty_stale: 9,
                lambda_bound: 64,
            },
        },
        vrf_output: [0_u8; 64],
        vrf_public_key: public_key_from_secret(&SECRET_KEY)
            .expect("public key from fixed secret")
            .to_vec(),
        vrf_input,
        sender_eligible_vote_count: 1,
        vdf_sortition_max_vote_count: 1,
    })
    .unwrap();

    assert_eq!(result.vdf_status, DAG_VERIFY_VDF_STATUS_VALID);
    assert_eq!(result.difficulty, result.expected_difficulty);
}

#[test]
fn precomputed_vrf_preserves_wire_fields_and_rejects_invalid_vote_counts() {
    let difficulty = 4;
    let payload = vdf_payload_rlp(difficulty, vec![0, 1], vec![]);
    let vdf_payload = rustaxa_vdf::vdf_sortition::decode_vdf_sortition_payload(&payload).unwrap();
    assert_eq!(vdf_payload.vdf_solution_proof, vec![0, 1]);
    assert!(vdf_payload.vdf_solution_output.is_empty());

    let input = DagVdfSortitionInput {
        block_rlp: dag_block_with_vdf_payload(payload),
        vdf_input: vec![1],
        sortition_params: sortition_params_for_vdf_tests(difficulty),
        vrf_output: [255; 64],
        vrf_public_key: vec![],
        vrf_input: vec![],
        sender_eligible_vote_count: 1,
        vdf_sortition_max_vote_count: 1,
    };
    for (sender, maximum) in [(0, 0), (u64::MAX, 1), (66, 1)] {
        let result = verify_dag_vdf_sortition(DagVdfSortitionInput {
            sender_eligible_vote_count: sender,
            vdf_sortition_max_vote_count: maximum,
            ..input.clone()
        });
        assert!(result.is_err());
    }
    let valid_params = input.sortition_params;
    let standalone = rustaxa_vdf::vdf_sortition::verify_vdf_sortition(
        &vdf_payload,
        &input.vdf_input,
        rustaxa_vdf::vdf_sortition::VdfSortitionVerifyConfig {
            threshold_upper: valid_params.vrf.threshold_upper,
            difficulty_min: valid_params.vdf.difficulty_min,
            difficulty_max: valid_params.vdf.difficulty_max,
            difficulty_stale: valid_params.vdf.difficulty_stale,
            lambda_bound: valid_params.vdf.lambda_bound,
        },
        &input.vrf_output,
        1,
        1,
    )
    .unwrap();
    let dag = verify_dag_vdf_sortition(input.clone()).unwrap();
    assert_eq!(
        standalone.vdf_status,
        rustaxa_vdf::vdf_sortition::DAG_VERIFY_VDF_STATUS_INVALID
    );
    assert_eq!(dag.vdf_status, DAG_VERIFY_VDF_STATUS_INVALID);
    assert_eq!(dag.expected_difficulty, standalone.expected_difficulty);
    assert_eq!(dag.difficulty, standalone.difficulty);

    let mut noncanonical = RlpStream::new_list(4);
    noncanonical.append(&vdf_payload.vrf_proof.as_slice());
    noncanonical.append(&vdf_payload.vdf_solution_proof);
    noncanonical.append(&vdf_payload.vdf_solution_output);
    noncanonical.append_raw(&[0x82, 0, 4], 1);
    let block_rlp = dag_block_with_vdf_payload(noncanonical.out().to_vec());
    assert!(
        verify_dag_vdf_sortition(DagVdfSortitionInput {
            block_rlp,
            ..input.clone()
        })
        .is_err()
    );

    let mut small_range = input;
    small_range.sortition_params.vrf.threshold_upper = 0;
    assert!(verify_dag_vdf_sortition(small_range).is_err());
}
