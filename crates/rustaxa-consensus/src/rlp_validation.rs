//! Checks complete RLP values and list payloads before field decoding.

use anyhow::{Result, anyhow, ensure};
use rlp::Rlp;

/// Checks that one RLP value occupies all of `encoded`. A bad length or
/// trailing bytes return an error. The field name identifies a size mismatch.
pub(crate) fn ensure_single_rlp_value(rlp: &Rlp<'_>, encoded: &[u8], field: &str) -> Result<()> {
    let payload = rlp.payload_info()?;
    let encoded_len = payload
        .header_len
        .checked_add(payload.value_len)
        .ok_or_else(|| anyhow!("{field} RLP length overflows"))?;
    ensure!(
        encoded_len == encoded.len(),
        "{field} RLP has trailing bytes or incomplete payload"
    );
    Ok(())
}

/// Requires a list to contain exactly `expected` fully framed RLP values.
///
/// `Rlp::item_count` stops at the first malformed child. Summing the raw
/// framing of every expected child and comparing it with the declared list
/// payload also rejects an incomplete child prefix hidden after those values.
pub(crate) fn ensure_exact_list_items(rlp: &Rlp<'_>, expected: usize, field: &str) -> Result<()> {
    ensure!(rlp.is_list(), "{field} must be an RLP list");
    let payload = rlp.payload_info()?;
    let mut decoded_len = 0usize;
    for index in 0..expected {
        let child = rlp.at(index)?;
        decoded_len = decoded_len
            .checked_add(child.as_raw().len())
            .ok_or_else(|| anyhow!("{field} child length overflows"))?;
    }
    ensure!(
        decoded_len == payload.value_len,
        "{field} must contain exactly {expected} complete items"
    );
    Ok(())
}
