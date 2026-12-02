//! Checks the legacy signature value and native slashing lifecycle.

use super::*;
use crate::slashing::legacy_slashing_signature_v;

#[test]
fn slashing_signature_v_preserves_unprotected_and_eip155_domains() {
    assert_eq!(legacy_slashing_signature_v(0, 0).unwrap(), 27);
    assert_eq!(legacy_slashing_signature_v(0, 1).unwrap(), 28);
    assert_eq!(legacy_slashing_signature_v(1, 0).unwrap(), 37);
    assert_eq!(legacy_slashing_signature_v(1, 1).unwrap(), 38);
    assert!(legacy_slashing_signature_v(0, 4).is_err());
    assert!(legacy_slashing_signature_v(u64::MAX, 0).is_err());
}

#[test]
fn slashing_submitter_resolution_stops_after_first_funded_wallet() {
    let identities = [
        SlashingSubmitterIdentity {
            wallet_index: 2,
            address: [2; 20],
            nonce: U256::zero(),
            balance: U256::zero(),
        },
        SlashingSubmitterIdentity {
            wallet_index: 7,
            address: [7; 20],
            nonce: U256::zero(),
            balance: U256::zero(),
        },
        SlashingSubmitterIdentity {
            wallet_index: 9,
            address: [9; 20],
            nonce: U256::zero(),
            balance: U256::zero(),
        },
    ];
    let mut queried = Vec::new();
    let submitters = resolve_slashing_submitter_facts_with(&identities, |identity| {
        queried.push(identity.wallet_index);
        anyhow::ensure!(identity.wallet_index != 9, "irrelevant wallet was queried");
        Ok((
            U256::from(identity.wallet_index),
            if identity.wallet_index == 7 {
                U256::from(1)
            } else {
                U256::zero()
            },
        ))
    })
    .unwrap();

    assert_eq!(queried, vec![2, 7]);
    assert_eq!(submitters.len(), 2);
    assert_eq!(submitters[1].wallet_index, 7);
    assert_eq!(submitters[1].nonce, U256::from(7));
}

#[test]
fn service_owns_slashing_plan_and_submission_lifecycle() {
    use crate::slashing::{
        DoubleVotingProofInput, DoubleVotingProofPlanStatus, SlashingSubmitterFact,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_slashing_owner");
    let mut service_config = config(1);
    service_config.magnolia_activation_period = 10;
    let service = PbftService::restore(storage, service_config).unwrap();
    let input = DoubleVotingProofInput {
        vote_a_hash: H256::repeat_byte(1),
        vote_b_hash: H256::repeat_byte(2),
        vote_a_period: 10,
        vote_b_period: 10,
        vote_a_round: 2,
        vote_b_round: 2,
        vote_a_step: 3,
        vote_b_step: 3,
        vote_a_rlp: vec![0xc1, 0x01],
        vote_b_rlp: vec![0xc1, 0x02],
        submitters: vec![SlashingSubmitterFact {
            wallet_index: 0,
            nonce: U256::one(),
            balance: U256::one(),
        }],
    };

    let mut before_activation = input.clone();
    before_activation.vote_a_period = 9;
    before_activation.vote_b_period = 9;
    assert_eq!(
        service
            .slashing
            .plan_double_voting_proof(before_activation)
            .unwrap()
            .status,
        DoubleVotingProofPlanStatus::BeforeMagnoliaActivation
    );

    let plan = service
        .slashing
        .plan_double_voting_proof(input.clone())
        .unwrap();
    assert_eq!(plan.status, DoubleVotingProofPlanStatus::Planned);
    assert!(
        !service
            .report_verified_vote_slashing_transaction_submission(plan.proof_hash, false)
            .unwrap()
            .submitted
    );
    assert_eq!(
        service
            .slashing
            .plan_double_voting_proof(input.clone())
            .unwrap()
            .status,
        DoubleVotingProofPlanStatus::Planned
    );
    assert!(
        service
            .report_verified_vote_slashing_transaction_submission(plan.proof_hash, true)
            .unwrap()
            .submitted
    );
    assert_eq!(
        service
            .slashing
            .plan_double_voting_proof(input)
            .unwrap()
            .status,
        DoubleVotingProofPlanStatus::DuplicateProof
    );

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}
