use super::*;
use crate::sortition::{VdfParams, VrfParams};

fn inputs() -> ProofInputs {
    ProofInputs {
        block_level: 1,
        proposal_period: 2,
        proposal_period_hash: H256::repeat_byte(3),
        sortition_params: SortitionParams {
            vrf: VrfParams { threshold_upper: 4 },
            vdf: VdfParams {
                difficulty_min: 5,
                difficulty_max: 6,
                difficulty_stale: 7,
                lambda_bound: 8,
            },
        },
        vote_count: 9,
        max_vote_count: 10,
        vrf_public_key: [11; 32],
    }
}

#[test]
fn proof_reuse_requires_exact_bytes_and_all_current_inputs() {
    let cache = ProofCache::default();
    let fingerprint = [0x88; 32];
    let bytes = vec![0x99; 12];
    let base = inputs();
    assert!(!cache.contains(fingerprint, &bytes, &base));
    cache.remember(fingerprint, bytes.clone(), base);
    assert!(cache.contains(fingerprint, &bytes, &base));
    let mut changed_bytes = bytes.clone();
    changed_bytes[11] ^= 1;
    assert!(!cache.contains(fingerprint, &changed_bytes, &base));

    let mut changed = base;
    changed.block_level += 1;
    assert!(!cache.contains(fingerprint, &bytes, &changed));
    changed = base;
    changed.proposal_period += 1;
    assert!(!cache.contains(fingerprint, &bytes, &changed));
    changed = base;
    changed.proposal_period_hash = H256::repeat_byte(12);
    assert!(!cache.contains(fingerprint, &bytes, &changed));
    changed = base;
    changed.vote_count += 1;
    assert!(!cache.contains(fingerprint, &bytes, &changed));
    changed = base;
    changed.max_vote_count += 1;
    assert!(!cache.contains(fingerprint, &bytes, &changed));
    changed = base;
    changed.vrf_public_key[0] ^= 1;
    assert!(!cache.contains(fingerprint, &bytes, &changed));

    changed = base;
    changed.sortition_params.vrf.threshold_upper += 1;
    assert!(!cache.contains(fingerprint, &bytes, &changed));
    changed = base;
    changed.sortition_params.vdf.difficulty_min += 1;
    assert!(!cache.contains(fingerprint, &bytes, &changed));
    changed = base;
    changed.sortition_params.vdf.difficulty_max += 1;
    assert!(!cache.contains(fingerprint, &bytes, &changed));
    changed = base;
    changed.sortition_params.vdf.difficulty_stale += 1;
    assert!(!cache.contains(fingerprint, &bytes, &changed));
    changed = base;
    changed.sortition_params.vdf.lambda_bound += 1;
    assert!(!cache.contains(fingerprint, &bytes, &changed));
}

#[test]
fn proof_slots_replace_collisions_and_bypass_oversized_blocks() {
    let cache = ProofCache::default();
    let inputs = inputs();
    for slot in 0..SLOT_COUNT {
        let byte = u8::try_from(slot).unwrap();
        let mut bytes = Vec::with_capacity(MAX_BLOCK_BYTES * 2);
        bytes.resize(MAX_BLOCK_BYTES, byte);
        cache.remember([byte; 32], bytes, inputs);
    }
    let oversized = vec![0xFF; MAX_BLOCK_BYTES + 1];
    cache.remember([0; 32], oversized.clone(), inputs);
    assert!(!cache.contains([0; 32], &oversized, &inputs));
    assert!(cache.contains([0; 32], &vec![0; MAX_BLOCK_BYTES], &inputs));

    let new_bytes = vec![0xFF; MAX_BLOCK_BYTES];
    let collision = [u8::try_from(SLOT_COUNT).unwrap(); 32];
    cache.remember(collision, new_bytes.clone(), inputs);
    assert!(!cache.contains([0; 32], &vec![0; MAX_BLOCK_BYTES], &inputs));
    assert!(cache.contains(collision, &new_bytes, &inputs));
    let slots = cache.slots.lock().unwrap();
    let retained_bytes: usize = slots
        .iter()
        .flatten()
        .map(|entry| entry.block_rlp.len())
        .sum();
    assert_eq!(retained_bytes, SLOT_COUNT * MAX_BLOCK_BYTES);
}
