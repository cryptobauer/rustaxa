//! Checks proposed-block parsing and sequential eligibility and publication.

use super::*;
use k256::ecdsa::signature::hazmat::PrehashSigner;

fn signed_pbft_block_with_options(
    seed: u8,
    period: u64,
    timestamp: u64,
    reward_votes: &[H256],
    extra_data: Option<&[u8]>,
    recovery_id_override: Option<u8>,
) -> Vec<u8> {
    fn append_fields(
        stream: &mut RlpStream,
        period: u64,
        timestamp: u64,
        reward_votes: &[H256],
        extra_data: Option<&[u8]>,
    ) {
        stream.append(&H256::from_low_u64_be(10));
        stream.append(&H256::from_low_u64_be(11));
        stream.append(&H256::from_low_u64_be(12));
        stream.append(&H256::from_low_u64_be(13));
        stream.append(&period);
        stream.append(&timestamp);
        stream.begin_list(reward_votes.len());
        for vote in reward_votes {
            stream.append(vote);
        }
        if let Some(extra_data) = extra_data {
            stream.append(&extra_data);
        }
    }

    let signing_key = SigningKey::from_slice(&[seed; 32]).unwrap();
    let unsigned_fields = 7 + usize::from(extra_data.is_some());
    let mut unsigned = RlpStream::new_list(unsigned_fields);
    append_fields(&mut unsigned, period, timestamp, reward_votes, extra_data);
    let mut digest = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&unsigned.out());
    hasher.finalize(&mut digest);
    let (signature, recovery_id) = signing_key.sign_prehash(&digest).unwrap();
    let mut signature = signature.to_bytes().to_vec();
    signature.push(recovery_id_override.unwrap_or_else(|| recovery_id.to_byte()));

    let mut signed = RlpStream::new_list(unsigned_fields + 1);
    append_fields(&mut signed, period, timestamp, reward_votes, extra_data);
    signed.append(&signature);
    signed.out().to_vec()
}

pub(super) fn signed_pbft_block(seed: u8, period: u64, timestamp: u64) -> Vec<u8> {
    signed_pbft_block_with_options(seed, period, timestamp, &[], None, None)
}

fn pbft_blocks_bundle(blocks: &[Vec<u8>]) -> Vec<u8> {
    let mut encoded_blocks = RlpStream::new_list(blocks.len());
    for block in blocks {
        encoded_blocks.append_raw(block, 1);
    }
    let mut packet = RlpStream::new_list(1);
    packet.append_raw(&encoded_blocks.out(), 1);
    packet.out().to_vec()
}

#[test]
fn proposed_block_bundle_rejects_malformed_and_oversized_packets_before_callbacks() {
    let mut eligibility_calls = 0;
    let mut publication_calls = 0;
    let malformed = admit_pbft_blocks_bundle(
        &[0xc0],
        41,
        10,
        10,
        None,
        |_, _| {
            eligibility_calls += 1;
            Ok(true)
        },
        |_, _| {
            publication_calls += 1;
            Ok(true)
        },
    )
    .unwrap();
    assert_eq!(
        malformed.status,
        NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_MALFORMED
    );

    let block = signed_pbft_block(9, 10, 1);
    let oversized = admit_pbft_blocks_bundle(
        &pbft_blocks_bundle(&vec![block; 11]),
        42,
        10,
        10,
        None,
        |_, _| {
            eligibility_calls += 1;
            Ok(true)
        },
        |_, _| {
            publication_calls += 1;
            Ok(true)
        },
    )
    .unwrap();
    assert_eq!(
        oversized.status,
        NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_TOO_LARGE
    );

    let malformed_member = admit_pbft_blocks_bundle(
        &pbft_blocks_bundle(&[signed_pbft_block(9, 10, 1), vec![0xc0]]),
        47,
        10,
        10,
        None,
        |_, _| {
            eligibility_calls += 1;
            Ok(true)
        },
        |_, _| {
            publication_calls += 1;
            Ok(true)
        },
    )
    .unwrap();
    assert_eq!(
        malformed_member.status,
        NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_MALFORMED
    );
    assert_eq!((eligibility_calls, publication_calls), (0, 0));
}

#[test]
fn proposed_block_bundle_rejects_legacy_constructor_invariant_violations() {
    let duplicate_reward = H256::from_low_u64_be(99);
    let duplicate_rewards =
        signed_pbft_block_with_options(9, 10, 1, &[duplicate_reward, duplicate_reward], None, None);
    let invalid_recovery_id = signed_pbft_block_with_options(9, 10, 1, &[], None, Some(4));
    let oversized_extra = vec![0_u8; MAX_PBFT_BLOCK_EXTRA_DATA_BYTES + 1];
    let oversized_extra =
        signed_pbft_block_with_options(9, 10, 1, &[], Some(&oversized_extra), None);

    for block in [duplicate_rewards, invalid_recovery_id, oversized_extra] {
        let decision = admit_pbft_blocks_bundle(
            &pbft_blocks_bundle(&[block]),
            48,
            10,
            10,
            None,
            |_, _| panic!("malformed block must not query DPoS"),
            |_, _| panic!("malformed block must not publish"),
        )
        .unwrap();
        assert_eq!(
            decision.status,
            NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_MALFORMED
        );
    }
}

#[test]
fn proposed_block_bundle_ignores_irrelevant_blocks_before_eligibility() {
    let blocks = vec![signed_pbft_block(7, 9, 1), signed_pbft_block(7, 16, 2)];
    let decision = admit_pbft_blocks_bundle(
        &pbft_blocks_bundle(&blocks),
        43,
        10,
        100,
        None,
        |_, _| panic!("irrelevant blocks must not query DPoS"),
        |_, _| panic!("irrelevant blocks must not publish"),
    )
    .unwrap();
    assert_eq!(decision.status, NETWORK_INGRESS_STATUS_ACCEPTED);
}

#[test]
fn proposed_block_bundle_preserves_sequential_publication_before_late_duplicate() {
    let blocks = vec![signed_pbft_block(8, 10, 1), signed_pbft_block(8, 10, 2)];
    let mut published = Vec::new();
    let mut observed = Vec::new();
    let decision = admit_pbft_blocks_bundle(
        &pbft_blocks_bundle(&blocks),
        44,
        10,
        10,
        Some(&mut |period, hash| observed.push((period, hash))),
        |_, _| Ok(true),
        |link, _| {
            published.push(link.block_hash);
            Ok(true)
        },
    )
    .unwrap();
    assert_eq!(
        decision.status,
        NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_DUPLICATE_AUTHOR
    );
    assert_eq!(published.len(), 1);
    assert_eq!(observed.len(), 2);
    assert_eq!(observed[0], (10, published[0].0));
    assert_eq!(observed[1].0, 10);
    assert_ne!(observed[1].1, observed[0].1);
}

#[test]
fn proposed_block_bundle_uses_head_gate_and_rejects_ineligible_author() {
    let block = signed_pbft_block(6, 12, 1);
    let packet = pbft_blocks_bundle(&[block]);
    let mut queried = Vec::new();
    let mut published = 0;
    let accepted = admit_pbft_blocks_bundle(
        &packet,
        45,
        12,
        10,
        None,
        |period, _| {
            queried.push(period);
            Ok(false)
        },
        |_, _| {
            published += 1;
            Ok(true)
        },
    )
    .unwrap();
    assert_eq!(accepted.status, NETWORK_INGRESS_STATUS_ACCEPTED);
    assert!(queried.is_empty());
    assert_eq!(published, 1);

    let rejected = admit_pbft_blocks_bundle(
        &packet,
        46,
        12,
        11,
        None,
        |period, _| {
            queried.push(period);
            Ok(false)
        },
        |_, _| panic!("ineligible block must not publish"),
    )
    .unwrap();
    assert_eq!(
        rejected.status,
        NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_INELIGIBLE_AUTHOR
    );
    assert_eq!(queried, [11]);
}

#[test]
fn proposed_block_bundle_propagates_eligibility_lookup_failure() {
    let packet = pbft_blocks_bundle(&[signed_pbft_block(6, 12, 1)]);
    let error = admit_pbft_blocks_bundle(
        &packet,
        47,
        12,
        11,
        None,
        |_, _| Err(anyhow!("FINAL_CHAIN_DPOS_LOOKUP_FAILED")),
        |_, _| panic!("lookup failure must not publish or become a peer-fault decision"),
    )
    .expect_err("operational FinalChain failure propagates");

    assert!(error.to_string().contains("FINAL_CHAIN_DPOS_LOOKUP_FAILED"));
}
