//! Legacy FinalChain log bloom encoding and batch updates.

#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use super::*;

/// Number of bloom entries stored in one legacy FinalChain bloom-index chunk.
pub const FINAL_CHAIN_BLOOM_INDEX_SIZE: usize = 16;
/// Number of recursive bloom-index levels used by legacy FinalChain queries.
pub const FINAL_CHAIN_BLOOM_INDEX_LEVELS: u64 = 2;
/// Legacy RLP list of bloom entries for one FinalChain bloom-index chunk.
pub type FinalChainLogBloomChunk = [FinalChainLogBloom; FINAL_CHAIN_BLOOM_INDEX_SIZE];

/// Log-bloom index mutation committed with finalized-block visibility.
///
/// The bloom must already include the receipt-log bloom plus legacy author
/// bloom augmentation. The repository ORs it into every legacy index level and
/// writes all affected chunks before publishing `LAST_NUMBER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinalChainLogBloomIndexUpdate<'a> {
    /// Finalized block number being inserted into the bloom index.
    pub block_number: u64,
    /// Receipt and author bloom used by legacy FinalChain bloom queries.
    pub bloom: &'a FinalChainLogBloom,
}

/// Returns the legacy FinalChain bloom chunk identifier.
///
/// C++ maps `(level, index)` to `h256(index * 0xff + level)`, encoded as a
/// 32-byte big-endian integer. Overflow is rejected so callers do not silently
/// address the wrong chunk for very large synthetic inputs.
pub fn final_chain_log_bloom_chunk_id(level: u64, index: u64) -> Result<H256> {
    let value = U256::from(index)
        .checked_mul(U256::from(0xffu64))
        .and_then(|value| value.checked_add(U256::from(level)))
        .ok_or_else(|| anyhow::anyhow!("final-chain bloom chunk id overflow"))?;
    Ok(H256::from(value.to_big_endian()))
}

/// Returns an all-zero legacy bloom-index chunk.
pub fn zero_final_chain_log_bloom_chunk() -> FinalChainLogBloomChunk {
    [FinalChainLogBloom::ZERO; FINAL_CHAIN_BLOOM_INDEX_SIZE]
}

/// Decodes a legacy FinalChain bloom-index chunk.
///
/// Missing and empty rows both represent all-zero chunks in legacy stores.
/// Nonempty rows must be an RLP list of
/// exactly sixteen raw 256-byte blooms; malformed data is returned as an error
/// so Rust-mode queries do not silently skip persisted facts.
pub fn decode_final_chain_log_bloom_chunk(raw: Option<&[u8]>) -> Result<FinalChainLogBloomChunk> {
    let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
        return Ok(zero_final_chain_log_bloom_chunk());
    };

    let rlp = rlp::Rlp::new(raw);
    let item_count = rlp.item_count()?;
    if item_count != FINAL_CHAIN_BLOOM_INDEX_SIZE {
        bail!(
            "final-chain bloom chunk has {item_count} entries, expected {FINAL_CHAIN_BLOOM_INDEX_SIZE}"
        );
    }

    let mut chunk = zero_final_chain_log_bloom_chunk();
    for (index, bloom) in chunk.iter_mut().enumerate() {
        let data = rlp.at(index)?.data()?;
        *bloom = FinalChainLogBloom::try_from(data).map_err(|error| {
            anyhow::anyhow!("final-chain bloom chunk entry {index} is malformed: {error}")
        })?;
    }
    Ok(chunk)
}

/// Encodes a legacy FinalChain bloom-index chunk as an RLP list of raw blooms.
pub fn encode_final_chain_log_bloom_chunk(chunk: &FinalChainLogBloomChunk) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(FINAL_CHAIN_BLOOM_INDEX_SIZE);
    for bloom in chunk {
        stream.append(&bloom.as_ref());
    }
    stream.out().to_vec()
}

impl<D: DbReader + DbWriter> FinalChainRepository<D> {
    pub(super) fn write_log_bloom_index_update(
        &self,
        batch: &mut D::Batch,
        update: FinalChainLogBloomIndexUpdate<'_>,
    ) -> Result<()> {
        let mut index = update.block_number;
        for level in 0..FINAL_CHAIN_BLOOM_INDEX_LEVELS {
            let chunk_index = index / FINAL_CHAIN_BLOOM_INDEX_SIZE as u64;
            let chunk_id = final_chain_log_bloom_chunk_id(level, chunk_index)?;
            let raw = self.log_blooms_chunk_raw(chunk_id)?;
            let mut chunk = decode_final_chain_log_bloom_chunk(raw.as_deref())?;
            let slot = usize::try_from(index % FINAL_CHAIN_BLOOM_INDEX_SIZE as u64)
                .expect("bloom slot is smaller than the chunk size");
            for (stored, added) in chunk[slot].as_mut().iter_mut().zip(update.bloom.as_ref()) {
                *stored |= *added;
            }
            let encoded = encode_final_chain_log_bloom_chunk(&chunk);
            self.db.batch_put(
                batch,
                Column::FinalChainLogBloomsIndex,
                chunk_id.as_bytes(),
                &encoded,
            )?;
            index /= FINAL_CHAIN_BLOOM_INDEX_SIZE as u64;
        }
        Ok(())
    }
}
