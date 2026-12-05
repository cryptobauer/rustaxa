//! Provides signed packets and exact sync admission fixtures.

use super::*;
use k256::ecdsa::signature::hazmat::PrehashSigner;

pub(super) fn signed_period_one_sync_packet(final_chain_hash: H256) -> (Vec<u8>, Vec<u8>) {
    let signing_key = SigningKey::from_slice(&[0x61; 32]).unwrap();
    let append_unsigned_fields = |stream: &mut RlpStream| {
        stream.append(&H256::zero());
        stream.append(&H256::from_low_u64_be(2));
        stream.append(&H256::zero());
        stream.append(&final_chain_hash);
        stream.append(&1_u64);
        stream.append(&7_u64);
        stream.begin_list(0);
    };
    let mut unsigned = RlpStream::new_list(7);
    append_unsigned_fields(&mut unsigned);
    let mut digest = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&unsigned.out());
    hasher.finalize(&mut digest);
    let (signature, recovery_id) = signing_key.sign_prehash(&digest).unwrap();
    let mut signature = signature.to_bytes().to_vec();
    signature.push(recovery_id.to_byte());

    let mut block = RlpStream::new_list(8);
    append_unsigned_fields(&mut block);
    block.append(&signature);
    let mut period_data = RlpStream::new_list(4);
    period_data.append_raw(&block.out(), 1);
    period_data.append_empty_data();
    period_data.append_empty_data();
    period_data.begin_list(0);
    let period_data_rlp = period_data.out().to_vec();
    let mut packet = RlpStream::new_list(3);
    packet.append(&true);
    packet.append_raw(&period_data_rlp, 1);
    packet.append_empty_data();
    (packet.out().to_vec(), period_data_rlp)
}

pub(super) fn optimized_cert_bundle(votes: &[Vec<u8>]) -> Vec<u8> {
    let first = Rlp::new(&votes[0]);
    let block_hash: H256 = first.val_at(0).unwrap();
    let first_sortition_bytes: Vec<u8> = first.val_at(1).unwrap();
    let first_sortition = Rlp::new(&first_sortition_bytes);
    let period: u64 = first_sortition.val_at(0).unwrap();
    let round: u64 = first_sortition.val_at(1).unwrap();
    let step: u64 = first_sortition.val_at(2).unwrap();

    let mut bundle = RlpStream::new_list(5);
    bundle.append(&block_hash);
    bundle.append(&period);
    bundle.append(&round);
    bundle.append(&step);
    bundle.begin_list(votes.len());
    for vote in votes {
        let vote = Rlp::new(vote);
        let sortition_bytes: Vec<u8> = vote.val_at(1).unwrap();
        let sortition = Rlp::new(&sortition_bytes);
        let proof: Vec<u8> = sortition.val_at(3).unwrap();
        let signature: Vec<u8> = vote.val_at(2).unwrap();
        bundle.begin_list(2);
        bundle.append(&proof);
        bundle.append(&signature);
    }
    bundle.out().to_vec()
}

pub(super) fn signed_period_two_sync_packet(
    previous_votes: &[Vec<u8>],
    reward_vote_hash: H256,
) -> (Vec<u8>, Vec<u8>) {
    let signing_key = SigningKey::from_slice(&[0x62; 32]).unwrap();
    let append_unsigned_fields = |stream: &mut RlpStream| {
        stream.append(&H256::zero());
        stream.append(&H256::from_low_u64_be(12));
        stream.append(&H256::zero());
        stream.append(&H256::from_low_u64_be(13));
        stream.append(&2_u64);
        stream.append(&8_u64);
        stream.begin_list(1);
        stream.append(&reward_vote_hash);
    };
    let mut unsigned = RlpStream::new_list(7);
    append_unsigned_fields(&mut unsigned);
    let mut digest = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&unsigned.out());
    hasher.finalize(&mut digest);
    let (signature, recovery_id) = signing_key.sign_prehash(&digest).unwrap();
    let mut signature = signature.to_bytes().to_vec();
    signature.push(recovery_id.to_byte());

    let mut block = RlpStream::new_list(8);
    append_unsigned_fields(&mut block);
    block.append(&signature);
    let previous_bundle = optimized_cert_bundle(previous_votes);
    let mut period_data = RlpStream::new_list(4);
    period_data.append_raw(&block.out(), 1);
    period_data.append_raw(&previous_bundle, 1);
    period_data.append_empty_data();
    period_data.begin_list(0);
    let period_data_rlp = period_data.out().to_vec();
    let mut packet = RlpStream::new_list(3);
    packet.append(&true);
    packet.append_raw(&period_data_rlp, 1);
    packet.append_empty_data();
    (packet.out().to_vec(), period_data_rlp)
}

pub(super) fn sync_pillar_admission_fact(
    block_period: u64,
) -> crate::pbft::sync::PbftSyncAdmissionInitialFact {
    crate::pbft::sync::PbftSyncAdmissionInitialFact {
        block_period,
        block_prev_hash: H256::repeat_byte(0xa1),
        chain_last_hash: H256::repeat_byte(0xa1),
        chain_last_period: block_period.saturating_sub(1),
        block_in_chain: false,
        candidate_final_chain_hash: H256::zero(),
        reward_vote_hashes: Vec::new(),
        dag_transaction_hashes: Vec::new(),
        period_data_transaction_hashes: Vec::new(),
        extra_data_required: true,
        extra_data_present: true,
        extra_data_pillar_block_hash_present: true,
        pillar_votes_required: true,
        pillar_votes_present: true,
        previous_cert_votes_present: true,
        previous_cert_first_vote_has_weight: false,
    }
}

pub(super) fn advance_sync_admission_to_pillar(
    service: &PbftService,
    block_period: u64,
) -> crate::pbft::sync::PbftSyncAdmissionSessionStep {
    assert!(service.begin_pbft_sync_admission(sync_pillar_admission_fact(block_period)));
    let mut step = service.pbft_sync_admission_next().expect("sync admission");
    loop {
        if step.next_check
            == crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::ValidatePillarVotes
        {
            return step;
        }
        step = match step.next_check {
            crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash => service
                .report_pbft_sync_admission_status(
                    step.cursor,
                    step.next_check,
                    crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus::Valid,
                    crate::pbft::sync::PbftSyncFactStatus::Valid,
                )
                .expect("final chain report"),
            crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::CheckRewardVotes
            | crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::ValidateCertVotes => service
                .report_pbft_sync_admission_status(
                    step.cursor,
                    step.next_check,
                    crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus::NotChecked,
                    crate::pbft::sync::PbftSyncFactStatus::Valid,
                )
                .expect("vote report"),
            crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::CheckTransactions => {
                report_sync_admission_transactions_for_test(
                    service,
                    crate::pbft::sync::PbftSyncAdmissionTransactionReport {
                        missing_transaction_hashes: Vec::new(),
                        finalized_transaction_hashes: Vec::new(),
                        contains_finalized_transactions: false,
                    },
                )
            }
            other => panic!("unexpected sync check {other:?}"),
        };
    }
}

pub(super) fn sync_transaction_admission_fact(
    dag_transaction_hashes: Vec<H256>,
    period_data_transaction_hashes: Vec<H256>,
) -> crate::pbft::sync::PbftSyncAdmissionInitialFact {
    crate::pbft::sync::PbftSyncAdmissionInitialFact {
        block_period: 1,
        block_prev_hash: H256::repeat_byte(0xa1),
        chain_last_hash: H256::repeat_byte(0xa1),
        chain_last_period: 0,
        block_in_chain: false,
        candidate_final_chain_hash: H256::zero(),
        reward_vote_hashes: Vec::new(),
        dag_transaction_hashes,
        period_data_transaction_hashes,
        extra_data_required: false,
        extra_data_present: false,
        extra_data_pillar_block_hash_present: false,
        pillar_votes_required: false,
        pillar_votes_present: false,
        previous_cert_votes_present: true,
        previous_cert_first_vote_has_weight: false,
    }
}

pub(super) fn report_sync_admission_transactions_for_test(
    service: &PbftService,
    report: crate::pbft::sync::PbftSyncAdmissionTransactionReport,
) -> crate::pbft::sync::PbftSyncAdmissionSessionStep {
    let identity = service
        .manager
        .pbft_sync_admission_transaction_request()
        .expect("transaction request identity");
    service
        .manager
        .report_pbft_sync_admission_transactions_exact(identity, report)
        .expect("exact transaction report")
}

pub(super) fn advance_sync_admission_to_transactions(
    service: &PbftService,
    fact: crate::pbft::sync::PbftSyncAdmissionInitialFact,
) -> crate::pbft::sync::PbftSyncAdmissionSessionStep {
    assert!(service.begin_pbft_sync_admission(fact));
    let mut step = service.pbft_sync_admission_next().expect("sync admission");
    loop {
        if step.next_check == crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::CheckTransactions
        {
            return step;
        }
        step = match step.next_check {
            crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash => service
                .report_pbft_sync_admission_status(
                    step.cursor,
                    step.next_check,
                    crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus::Valid,
                    crate::pbft::sync::PbftSyncFactStatus::Valid,
                )
                .expect("final-chain report"),
            crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::CheckRewardVotes
            | crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::ValidateCertVotes => service
                .report_pbft_sync_admission_status(
                    step.cursor,
                    step.next_check,
                    crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus::NotChecked,
                    crate::pbft::sync::PbftSyncFactStatus::Valid,
                )
                .expect("vote report"),
            other => panic!("unexpected sync check {other:?}"),
        };
    }
}

pub(super) fn advance_sync_admission_to_reward_votes(
    service: &PbftService,
    reward_vote_hashes: Vec<H256>,
) -> crate::pbft::sync::PbftSyncAdmissionSessionStep {
    let mut fact = sync_transaction_admission_fact(Vec::new(), Vec::new());
    fact.block_period = 2;
    fact.chain_last_period = 1;
    fact.reward_vote_hashes = reward_vote_hashes;
    assert!(service.begin_pbft_sync_admission(fact));
    let final_chain = service.pbft_sync_admission_next().expect("sync admission");
    let reward = service
        .report_pbft_sync_admission_status(
            final_chain.cursor,
            final_chain.next_check,
            crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus::Valid,
            crate::pbft::sync::PbftSyncFactStatus::Valid,
        )
        .expect("final-chain report");
    assert_eq!(
        reward.next_check,
        crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::CheckRewardVotes
    );
    reward
}

pub(super) fn sync_final_chain_admission_fact(
    candidate_final_chain_hash: H256,
    reward_vote_hashes: Vec<H256>,
) -> crate::pbft::sync::PbftSyncAdmissionInitialFact {
    let mut fact = sync_transaction_admission_fact(Vec::new(), Vec::new());
    fact.block_period = 2;
    fact.chain_last_period = 1;
    fact.candidate_final_chain_hash = candidate_final_chain_hash;
    fact.reward_vote_hashes = reward_vote_hashes;
    fact
}
