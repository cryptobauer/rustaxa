//! RLP encodings for blocks, periods and persisted state. Framing checks
//! validate one level at a time. Field decoders validate nested values.

pub mod concrete_lifecycle;
pub mod dag;
pub mod final_chain;
pub mod genesis;
pub mod pbft;
pub mod period;

use rlp::{DecoderError, Rlp};

/// Returns the first item's encoded length. Rejects invalid headers and truncated payloads.
fn item_length(bytes: &[u8]) -> Result<usize, DecoderError> {
    let length = Rlp::new(bytes).payload_info()?.total();
    if matches!(bytes, [0x81, 0x00..=0x7f, ..]) {
        return Err(DecoderError::RlpInvalidIndirection);
    }
    Ok(length)
}

/// Borrows one complete item. Rejects trailing bytes and noncanonical headers.
pub(crate) fn exact_item(bytes: &[u8]) -> Result<Rlp<'_>, DecoderError> {
    if item_length(bytes)? != bytes.len() {
        return Err(DecoderError::RlpIsTooBig);
    }
    Ok(Rlp::new(bytes))
}

/// Counts the immediate children of one complete RLP list.
/// Rejects trailing bytes and incomplete or noncanonical child headers.
/// Field decoders check nested lists and scalar types.
pub fn list_item_count(list: &Rlp<'_>) -> Result<usize, DecoderError> {
    if !list.is_list() {
        return Err(DecoderError::RlpExpectedToBeList);
    }
    let list = exact_item(list.as_raw())?;
    let mut remaining = list.data()?;
    let mut count = 0;
    while !remaining.is_empty() {
        remaining = &remaining[item_length(remaining)?..];
        count += 1;
    }
    Ok(count)
}
