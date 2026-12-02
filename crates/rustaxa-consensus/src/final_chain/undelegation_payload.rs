//! Builds the native undelegation payloads and verifies validator existence.

use super::*;

pub(super) fn encode_dpos_undelegation_v2_payload(
    output: &mut Vec<u8>,
    snapshot: &DposSnapshot,
    validator: [u8; 20],
    entry: &DposUndelegationV2Entry,
) -> Result<(), anyhow::Error> {
    output.extend_from_slice(&entry.amount.amount().to_fixed_be_bytes());
    output.extend_from_slice(&abi_word_from_u64(entry.block));
    output.extend_from_slice(&abi_word_from_address(validator));
    output.extend_from_slice(&abi_word_from_bool(dpos_validator_exists_for_undelegation(
        snapshot, validator,
    )?));
    output.extend_from_slice(&abi_word_from_u64(entry.id));
    Ok(())
}

pub(super) fn encode_dpos_undelegation_payload(
    output: &mut Vec<u8>,
    snapshot: &DposSnapshot,
    entry: &DposUndelegation,
) -> Result<(), anyhow::Error> {
    output.extend_from_slice(&entry.amount.amount().to_fixed_be_bytes());
    output.extend_from_slice(&abi_word_from_u64(entry.block));
    output.extend_from_slice(&abi_word_from_address(entry.validator));
    output.extend_from_slice(&abi_word_from_bool(dpos_validator_exists_for_undelegation(
        snapshot,
        entry.validator,
    )?));
    Ok(())
}

/// Resolves the current validator-existence flag without normalizing partial deletion.
///
/// The stake row is Rust's canonical registration marker. A present marker must
/// retain metadata and iterable ordering; an absent marker must not leave any
/// validator-owned rows. Pending undelegation custody is deliberately excluded
/// from those owned rows and may outlive a clean pre-Magnolia deletion.
pub(super) fn dpos_validator_exists_for_undelegation(
    snapshot: &DposSnapshot,
    validator: [u8; 20],
) -> Result<bool, anyhow::Error> {
    if snapshot.total_stakes.contains_key(&validator) {
        anyhow::ensure!(
            snapshot.validator_metadata.contains_key(&validator),
            "DPoS undelegation references registered validator with missing metadata"
        );
        anyhow::ensure!(
            snapshot.validator_order.contains(&validator),
            "DPoS undelegation references registered validator missing from iterable order"
        );
        return Ok(true);
    }
    anyhow::ensure!(
        !FinalChain::dpos_validator_owned_rows_exist(snapshot, validator),
        "DPoS undelegation references partially deleted validator rows"
    );
    Ok(false)
}
