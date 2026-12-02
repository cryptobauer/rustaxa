//! Selects slashing gas and decodes or encodes slashing methods.

use super::*;

/// Formats a four-byte call selector without a `0x` prefix.
pub(super) fn selector_hex(selector: [u8; 4]) -> String {
    selector
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
}

/// Formats a twenty-byte address without a `0x` prefix.
#[allow(dead_code)]
pub(super) fn address_hex(address: &[u8; 20]) -> String {
    address
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
}

/// Encodes the legacy slashing `getJailBlock(address)` return value from the
/// caller-selected delayed snapshot. Missing jail history is returned as zero.
pub(super) fn encode_slashing_jail_block(snapshot: &DposSnapshot, validator: [u8; 20]) -> Vec<u8> {
    abi_word_from_u64(
        snapshot
            .slashing_jail_blocks
            .get(&validator)
            .copied()
            .unwrap_or_default(),
    )
    .to_vec()
}

/// Encodes the legacy slashing `getJailedValidators()` dynamic address array
/// from the caller-selected delayed snapshot, preserving stored order.
pub(super) fn encode_slashing_jailed_validators(snapshot: &DposSnapshot) -> Vec<u8> {
    encode_abi_address_array(&snapshot.slashing_jailed_validators)
}

pub(super) fn slashing_required_gas(input: &[u8]) -> u64 {
    match input.get(..4) {
        Some(selector) if selector == SLASHING_COMMIT_DOUBLE_VOTING_PROOF_SELECTOR => {
            SLASHING_COMMIT_DOUBLE_VOTING_PROOF_GAS
        }
        Some(selector)
            if selector == SLASHING_GET_JAIL_BLOCK_SELECTOR
                || selector == SLASHING_GET_JAILED_VALIDATORS_SELECTOR =>
        {
            SLASHING_GET_METHOD_GAS
        }
        _ => 0,
    }
}

/// Decodes Rust-supported slashing contract method payloads.
///
/// The slashing precompile exposes read methods plus
/// `commitDoubleVotingProof(bytes,bytes)`. Outer ABI and semantic/signature
/// failures are ordinary contract-failure transactions. Malformed nested vote
/// or sortition RLP is a hard decode error and aborts finalization before any
/// publication side effects.
pub(super) fn decode_slashing_transaction(
    input: &[u8],
) -> Result<SlashingTransaction, anyhow::Error> {
    if input.len() < 4 {
        return Ok(SlashingTransaction::MethodNotSupported);
    }
    let mut selector = [0u8; 4];
    selector.copy_from_slice(&input[..4]);
    match selector {
        SLASHING_COMMIT_DOUBLE_VOTING_PROOF_SELECTOR => {
            match verify_legacy_double_voting_proof_call_data(input) {
                Ok(proof) => Ok(SlashingTransaction::CommitDoubleVotingProof(Box::new(Ok(
                    proof,
                )))),
                Err(LegacyDoubleVotingProofDecodeError::NestedRlp(message)) => {
                    anyhow::bail!(
                        "Rust FinalChain::finalize malformed nested slashing proof RLP: {message}"
                    )
                }
                Err(LegacyDoubleVotingProofDecodeError::OuterAbi(message))
                | Err(LegacyDoubleVotingProofDecodeError::Semantic(message)) => Ok(
                    SlashingTransaction::CommitDoubleVotingProof(Box::new(Err(message))),
                ),
            }
        }
        SLASHING_GET_JAIL_BLOCK_SELECTOR => Ok(SlashingTransaction::GetJailBlock(
            decode_abi_address_argument(input, "getJailBlock(address)")
                .map_err(|err| err.to_string()),
        )),
        // Legacy dispatch identifies this no-argument method from the first
        // four bytes and does not reject trailing calldata.
        SLASHING_GET_JAILED_VALIDATORS_SELECTOR => Ok(SlashingTransaction::GetJailedValidators),
        _ => Ok(SlashingTransaction::MethodNotSupported),
    }
}
