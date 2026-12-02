//! Encodes canonical native raw storage keys, values and iterable-map counters.

use super::*;

pub(super) fn concrete_storage_key(parts: &[&[u8]]) -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};

    let mut hasher = Keccak::v256();
    for part in parts {
        hasher.update(part);
    }
    let mut key = [0_u8; 32];
    hasher.finalize(&mut key);
    key
}

pub(super) fn concrete_u256_bytes(value: U256) -> Vec<u8> {
    if value.is_zero() {
        return Vec::new();
    }
    let bytes = value.to_big_endian();
    let first = bytes.iter().position(|byte| *byte != 0).unwrap_or(32);
    bytes[first..].to_vec()
}

pub(super) fn concrete_compact_u64(value: u64) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let first = bytes.iter().position(|byte| *byte != 0).unwrap_or(7);
    bytes[first..].to_vec()
}

pub(super) fn concrete_bigint_u64_bytes(value: u64) -> Vec<u8> {
    if value == 0 {
        Vec::new()
    } else {
        concrete_compact_u64(value)
    }
}

pub(super) fn concrete_rlp_u64(value: u64) -> Vec<u8> {
    rlp::encode(&value).to_vec()
}

pub(super) fn insert_concrete_storage_value(
    storage: &mut ConcreteRawStorageMap,
    contract: [u8; 20],
    key: [u8; 32],
    value: Vec<u8>,
) {
    let values = storage.entry((contract, key)).or_default();
    if !values.contains(&value) {
        values.push(value);
    }
}

pub(super) fn insert_concrete_iterable_map(
    storage: &mut ConcreteRawStorageMap,
    prefix: &[u8],
    items: &[Vec<u8>],
) {
    let count = u32::try_from(items.len()).expect("DPoS iterable map length fits u32");
    insert_concrete_storage_value(
        storage,
        DPOS_CONTRACT_ADDRESS,
        concrete_storage_key(&[prefix, &[1]]),
        count.to_le_bytes().to_vec(),
    );
    for (index, item) in items.iter().enumerate() {
        let position = u32::try_from(index + 1).expect("DPoS iterable position fits u32");
        insert_concrete_storage_value(
            storage,
            DPOS_CONTRACT_ADDRESS,
            // The pinned Go DPoS constructors give these prefixes spare capacity.
            // IterableMapReader.Init appends the item discriminator (0), then
            // appends the position discriminator (2) to the same backing slice,
            // overwriting the former. Existing DPoS rows therefore use 2 for
            // both item-at-position and position-by-item keys. Preserve that
            // observed layout; this is not a generic iterable-map key scheme.
            concrete_storage_key(&[prefix, &[2], &position.to_le_bytes()]),
            item.clone(),
        );
        insert_concrete_storage_value(
            storage,
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[prefix, &[2], item]),
            position.to_le_bytes().to_vec(),
        );
    }
}

/// Returns the concrete count-row identities for every iterable map represented
/// by `snapshot`.
///
/// The compact semantic snapshot drops a per-owner iterable entry after its
/// final item is removed. The pinned Go map retains that entry's count row as
/// four little-endian zero bytes, so transition validation must remember the
/// exact count identities represented by the prior snapshot. This helper does
/// not infer prefixes from arbitrary raw rows and therefore cannot authorize an
/// unrelated zero-valued write.
pub(super) fn canonical_concrete_iterable_count_keys(
    snapshot: &DposSnapshot,
) -> BTreeSet<([u8; 20], [u8; 32])> {
    let mut keys = BTreeSet::from([(
        DPOS_CONTRACT_ADDRESS,
        concrete_storage_key(&[&[0, 5], &[1]]),
    )]);
    for delegator in snapshot.delegator_validators.keys() {
        keys.insert((
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[2, 1], delegator, &[1]]),
        ));
    }
    for delegator in snapshot.undelegations.keys() {
        keys.insert((
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[3, 1], delegator, &[1]]),
        ));
    }
    for (delegator, validators) in &snapshot.undelegations_v2 {
        keys.insert((
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[3, 2], delegator, &[1]]),
        ));
        for validator in validators {
            keys.insert((
                DPOS_CONTRACT_ADDRESS,
                concrete_storage_key(&[&[3, 3], delegator, &validator.validator, &[1]]),
            ));
        }
    }
    keys
}
