//! Parses and encodes native ABI words, page inputs, and dynamic byte arrays.

use super::*;

/// Decodes a single Solidity ABI address argument after a four-byte selector.
pub(super) fn decode_abi_address_argument(
    input: &[u8],
    function_name: &str,
) -> Result<[u8; 20], anyhow::Error> {
    if input.len() < 36 {
        anyhow::bail!("{function_name} input is shorter than selector plus one ABI word");
    }
    let mut address = [0u8; 20];
    address.copy_from_slice(&input[16..36]);
    Ok(address)
}

pub(super) fn decode_abi_address_argument_with_offset(
    input: &[u8],
    start: usize,
    function_name: &str,
) -> Result<[u8; 20], anyhow::Error> {
    if input.len() < start + 32 {
        anyhow::bail!("{function_name} input is shorter than selector plus ABI argument");
    }
    let mut address = [0u8; 20];
    address.copy_from_slice(&input[start + 12..start + 32]);
    Ok(address)
}

pub(super) fn decode_abi_u32_argument(
    input: &[u8],
    start: usize,
    function_name: &str,
) -> Result<u32, anyhow::Error> {
    decode_abi_word_as_u32(input, start, function_name)
}

/// Decodes `getValidatorsFor(address,uint32)` with legacy narrow-word behavior.
///
/// The legacy Go ABI reader ignores the address word's high twelve bytes,
/// truncates the batch word to its low four bytes, and accepts trailing data.
pub(super) fn decode_dpos_validators_for_read(
    input: &[u8],
) -> Result<DposValidatorsForRead, anyhow::Error> {
    Ok(DposValidatorsForRead {
        owner: decode_abi_address_argument_with_offset(input, 4, "getValidatorsFor owner")?,
        batch: decode_abi_u32_argument(input, 36, "getValidatorsFor batch")?,
    })
}

/// Decodes one V1 or V2 undelegation-page request with legacy narrow words.
///
/// The legacy ABI reader accepts trailing bytes, ignores the address word's
/// high twelve bytes, and truncates the batch word to its low four bytes.
pub(super) fn decode_dpos_undelegation_page_read(
    input: &[u8],
    function_name: &str,
) -> Result<DposUndelegationPageRead, anyhow::Error> {
    Ok(DposUndelegationPageRead {
        delegator: decode_abi_address_argument_with_offset(input, 4, function_name)?,
        batch: decode_abi_u32_argument(input, 36, function_name)?,
    })
}

/// Decodes one validator delegation-page read request with legacy narrow words.
///
/// The legacy ABI reader accepts trailing bytes, ignores the address word's
/// high twelve bytes, and truncates the batch word to its low four bytes.
pub(super) fn decode_dpos_delegation_page_read(
    input: &[u8],
    function_name: &str,
) -> Result<DposDelegationPageRead, anyhow::Error> {
    Ok(DposDelegationPageRead {
        delegator: decode_abi_address_argument_with_offset(input, 4, function_name)?,
        batch: decode_abi_u32_argument(input, 36, function_name)?,
    })
}

pub(super) fn decode_abi_word_as_u32(
    input: &[u8],
    offset: usize,
    field: &str,
) -> Result<u32, anyhow::Error> {
    let word = abi_word(input, offset, field)?;
    let mut bytes = [0u8; 4];
    bytes.copy_from_slice(&word[28..32]);
    Ok(u32::from_be_bytes(bytes))
}

/// Decodes a canonical Solidity `uint32` word and rejects non-zero high bytes.
///
/// The legacy Go ABI decoder applies this overflow check to the pre-fix
/// `claimAllRewards(uint32)` argument before execution. Other retained narrow
/// integer paths intentionally keep their separately validated truncation
/// behavior.
pub(super) fn decode_abi_word_as_canonical_u32(
    input: &[u8],
    offset: usize,
    field: &str,
) -> Result<u32, anyhow::Error> {
    let word = abi_word(input, offset, field)?;
    if word[..28].iter().any(|byte| *byte != 0) {
        anyhow::bail!("{field} exceeds uint32 range");
    }
    decode_abi_word_as_u32(input, offset, field)
}

pub(super) fn decode_abi_word_as_u64(
    input: &[u8],
    offset: usize,
    field: &str,
) -> Result<u64, anyhow::Error> {
    let word = abi_word(input, offset, field)?;
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&word[24..32]);
    Ok(u64::from_be_bytes(bytes))
}

/// Encodes a `u64` as a right-aligned Solidity ABI word.
pub(super) fn abi_word_from_u64(value: u64) -> [u8; 32] {
    let mut word = [0u8; 32];
    word[24..].copy_from_slice(&value.to_be_bytes());
    word
}

pub(super) fn abi_word_from_bool(value: bool) -> [u8; 32] {
    abi_word_from_u64(if value { 1 } else { 0 })
}

/// Encodes a `usize` ABI offset or length as a Solidity ABI word.
pub(super) fn abi_word_from_usize(value: usize, field: &str) -> Result<[u8; 32], anyhow::Error> {
    let value = u64::try_from(value)
        .map_err(|_| anyhow::anyhow!("{field} does not fit into ABI uint256 word"))?;
    Ok(abi_word_from_u64(value))
}

/// Encodes an address as a right-aligned Solidity ABI word.
pub(super) fn abi_word_from_address(address: [u8; 20]) -> [u8; 32] {
    let mut word = [0u8; 32];
    word[12..].copy_from_slice(&address);
    word
}

pub(super) fn encode_abi_address_array(addresses: &[[u8; 20]]) -> Vec<u8> {
    let mut output = Vec::with_capacity(64 + addresses.len() * 32);
    output.extend_from_slice(&abi_word_from_u64(32));
    output.extend_from_slice(&abi_word_from_u64(addresses.len() as u64));
    for address in addresses {
        output.extend_from_slice(&abi_word_from_address(*address));
    }
    output
}

/// Encodes unsigned big-endian integer bytes as a Solidity ABI U256 word.
pub(super) fn abi_word_from_u256_bytes(bytes: &[u8]) -> Result<[u8; 32], anyhow::Error> {
    if bytes.len() > 32 {
        anyhow::bail!("ABI U256 value exceeds 32 bytes");
    }
    let mut word = [0u8; 32];
    word[32 - bytes.len()..].copy_from_slice(bytes);
    Ok(word)
}

/// Returns the padded ABI tail length for a Solidity dynamic byte payload.
pub(super) fn abi_dynamic_bytes_tail_len(value: &[u8]) -> Result<usize, anyhow::Error> {
    32usize
        .checked_add(abi_padded_len(value.len())?)
        .ok_or_else(|| anyhow::anyhow!("ABI string tail length overflow"))
}

/// Encodes a Solidity dynamic-bytes tail as length word plus zero padding.
pub(super) fn abi_bytes_tail(value: &[u8]) -> Result<Vec<u8>, anyhow::Error> {
    let padded_len = abi_padded_len(value.len())?;
    let mut tail = Vec::with_capacity(
        32usize
            .checked_add(padded_len)
            .ok_or_else(|| anyhow::anyhow!("ABI string tail allocation size overflow"))?,
    );
    tail.extend_from_slice(&abi_word_from_usize(value.len(), "ABI string length")?);
    tail.extend_from_slice(value);
    tail.resize(32 + padded_len, 0);
    Ok(tail)
}

/// Rounds an ABI dynamic byte length up to the next 32-byte word boundary.
pub(super) fn abi_padded_len(len: usize) -> Result<usize, anyhow::Error> {
    len.checked_add(31)
        .map(|value| value / 32 * 32)
        .ok_or_else(|| anyhow::anyhow!("ABI dynamic value length overflow"))
}

pub(super) fn decode_abi_word_as_usize(
    input: &[u8],
    offset: usize,
    field: &str,
) -> Result<usize, anyhow::Error> {
    let word = abi_word(input, offset, field)?;
    let value = u256_from_big_endian(word);
    if value > U256::from(usize::MAX) {
        anyhow::bail!("{field} does not fit into usize");
    }
    Ok(value.as_usize())
}

pub(super) fn decode_abi_word_as_u16(
    input: &[u8],
    offset: usize,
    field: &str,
) -> Result<u16, anyhow::Error> {
    let word = abi_word(input, offset, field)?;
    let value = u16::from_be_bytes([word[30], word[31]]);
    Ok(value)
}

pub(super) fn decode_abi_word_as_vec(
    input: &[u8],
    offset: usize,
    field: &str,
) -> Result<Vec<u8>, anyhow::Error> {
    let word = abi_word(input, offset, field)?;
    Ok(word.to_vec())
}

pub(super) fn abi_word<'a>(
    input: &'a [u8],
    offset: usize,
    field: &str,
) -> Result<&'a [u8], anyhow::Error> {
    input
        .get(offset..offset + 32)
        .ok_or_else(|| anyhow::anyhow!("{field} ABI word is out of bounds"))
}

pub(super) fn decode_abi_dynamic_bytes(
    input: &[u8],
    relative_offset: usize,
    field: &str,
) -> Result<Vec<u8>, anyhow::Error> {
    let offset = 4usize
        .checked_add(relative_offset)
        .ok_or_else(|| anyhow::anyhow!("{field} offset overflow"))?;
    let len_word = abi_word(input, offset, field)?;
    let len_value = u256_from_big_endian(len_word);
    if len_value > U256::from(usize::MAX) {
        anyhow::bail!("{field} length does not fit into usize");
    }
    let len = len_value.as_usize();
    let start = offset
        .checked_add(32)
        .ok_or_else(|| anyhow::anyhow!("{field} start offset overflow"))?;
    let end = start
        .checked_add(len)
        .ok_or_else(|| anyhow::anyhow!("{field} end offset overflow"))?;
    Ok(input
        .get(start..end)
        .ok_or_else(|| anyhow::anyhow!("{field} bytes are out of bounds"))?
        .to_vec())
}
