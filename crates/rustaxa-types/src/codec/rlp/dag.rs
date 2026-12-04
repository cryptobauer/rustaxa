//! Standalone DAG block and finalized DAG bundle RLP.

use super::list_item_count;
use crate::dag::DagBlock;
use anyhow::{Result, bail};
use ethereum_types::H256;
use rlp::{DecoderError, Rlp, RlpStream};

/// Encodes the unsigned DAG block with its ordered transaction hashes.
///
/// The sequence includes the gas estimate and matches the signing layout
/// used by C++ `DagBlock::sha3(false)`.
pub(crate) fn encode_dag_block_signing_payload(block: &DagBlock) -> Vec<u8> {
    encode_dag_block(block, false)
}

/// Encodes the canonical signed DAG block with its ordered hashes.
pub fn encode_signed_dag_block(block: &DagBlock) -> Vec<u8> {
    encode_dag_block(block, true)
}

fn encode_dag_block(block: &DagBlock, signed: bool) -> Vec<u8> {
    let mut stream = RlpStream::new_list(if signed { 8 } else { 7 });
    stream.append(&block.pivot);
    stream.append(&block.level);
    stream.append(&block.timestamp);
    stream.append(&block.vdf);
    stream.append_list(&block.tips);
    stream.append_list(&block.transactions);
    if signed {
        stream.append(&block.signature.as_slice());
    }
    stream.append(&block.gas_estimation);
    stream.out().to_vec()
}

/// Canonical eight-field DAG block RLP bytes.
#[derive(Debug, Clone, Copy)]
pub struct DagBlockRlp<'a>(&'a [u8]);

impl<'a> DagBlockRlp<'a> {
    /// Wraps raw canonical DAG block RLP bytes for typed decoding.
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }
}

/// Compact finalized DAG block bundle RLP bytes stored inside period data.
///
/// The finalized bundle layout is `[ordered_transaction_hashes,
/// transaction_indexes_per_block, compact_dag_blocks]`. Each compact block is
/// the seven-field C++ finalized representation without inline transaction hashes.
#[derive(Debug, Clone, Copy)]
pub struct FinalizedDagBlockBundleRlp<'a>(&'a [u8]);

impl<'a> FinalizedDagBlockBundleRlp<'a> {
    /// Wraps raw finalized DAG block bundle RLP bytes.
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    /// Materializes the block at `position` as canonical eight-field DAG block RLP.
    ///
    /// C++ mapping: `decodeDAGBlockBundleRlp(uint64_t, dev::RLP const&)` plus
    /// `DagBlock(dev::RLP const&, vec_trx_t&&)`. The period bundle stores
    /// transaction hashes once, per-block transaction indexes, and compact
    /// seven-field DAG block RLPs without transaction lists. This method selects
    /// one compact block, resolves its transaction indexes, and returns canonical
    /// DAG block RLP bytes. Invalid bundle framing, selected block fields, or
    /// transaction indexes return an error. VDF and signature verification belong to consensus.
    pub fn canonical_block_rlp(&self, position: usize) -> Result<Vec<u8>> {
        self.canonical_blocks_from(position)?
            .next()
            .ok_or_else(|| anyhow::anyhow!("finalized DAG block bundle position out of range"))?
    }

    /// Traverses a finalized bundle in block order and materializes each block on demand.
    ///
    /// Construction checks the hash table, outer lists and matching block and index counts.
    /// Iteration checks each selected block and its transaction indexes before returning bytes.
    pub fn canonical_blocks(self) -> Result<impl ExactSizeIterator<Item = Result<Vec<u8>>> + 'a> {
        self.canonical_blocks_from(0)
    }

    /// Traverses a finalized bundle from a zero-based position in block order.
    /// Earlier entries are skipped without materializing their blocks.
    pub fn canonical_blocks_from(
        self,
        start: usize,
    ) -> Result<impl ExactSizeIterator<Item = Result<Vec<u8>>> + 'a> {
        let bundle_rlp = Rlp::new(self.0);
        if list_item_count(&bundle_rlp)? != 3 {
            bail!("invalid finalized DAG block bundle field count");
        }

        let ordered_transaction_hashes = encoded_hashes(&bundle_rlp.at(0)?)?;
        let transaction_indexes = bundle_rlp.at(1)?;
        let compact_blocks = bundle_rlp.at(2)?;

        let block_count = list_item_count(&compact_blocks)?;
        if list_item_count(&transaction_indexes)? != block_count {
            bail!("finalized DAG block bundle index and block counts differ");
        }
        Ok((start..block_count).map(move |position| {
            reconstruct_canonical_block_rlp(
                ordered_transaction_hashes,
                transaction_indexes.at(position)?,
                compact_blocks.at(position)?,
            )
        }))
    }
}

impl TryFrom<DagBlockRlp<'_>> for DagBlock {
    type Error = anyhow::Error;

    fn try_from(value: DagBlockRlp<'_>) -> Result<Self, Self::Error> {
        Ok(decode_dag_block_rlp(&Rlp::new(value.0))?)
    }
}

fn decode_dag_block_rlp(rlp: &Rlp<'_>) -> Result<DagBlock, DecoderError> {
    if list_item_count(rlp)? != 8 {
        return Err(DecoderError::RlpIncorrectListLen);
    }

    let fields = DagFields::decode(rlp, 6)?;
    Ok(DagBlock {
        pivot: fields.pivot,
        level: fields.level,
        timestamp: fields.timestamp,
        vdf: fields.vdf.to_vec(),
        tips: decode_hashes(fields.tips),
        transactions: decode_hashes(encoded_hashes(&rlp.at(5)?)?),
        signature: *fields.signature,
        gas_estimation: fields.gas_estimation,
    })
}

// The standalone and compact layouts share these fields. Borrow variable-length
// data so a storage caller that needs encoded bytes can validate it in place.
struct DagFields<'a> {
    pivot: H256,
    level: u64,
    timestamp: u64,
    vdf: &'a [u8],
    tips: &'a [[u8; 33]],
    signature: &'a [u8; 65],
    gas_estimation: u64,
}

impl<'a> DagFields<'a> {
    fn decode(block: &Rlp<'a>, signature_position: usize) -> Result<Self, DecoderError> {
        Ok(Self {
            pivot: block.val_at(0)?,
            level: block.val_at(1)?,
            timestamp: block.val_at(2)?,
            vdf: data(&block.at(3)?)?,
            tips: encoded_hashes(&block.at(4)?)?,
            signature: data(&block.at(signature_position)?)?
                .try_into()
                .map_err(|_| DecoderError::Custom("Invalid signature length"))?,
            gas_estimation: block.val_at(signature_position + 1)?,
        })
    }
}

fn data<'a>(field: &Rlp<'a>) -> Result<&'a [u8], DecoderError> {
    if !field.is_data() {
        return Err(DecoderError::RlpExpectedToBeData);
    }
    field.data()
}

fn decode_hashes(encoded: &[[u8; 33]]) -> Vec<H256> {
    encoded
        .iter()
        .map(|item| H256::from_slice(&item[1..]))
        .collect()
}

// Each H256 has a one-byte string header and 32 data bytes. Fixed-width
// entries also let bundle indexes select a hash without scanning the list.
fn encoded_hashes<'a>(list: &Rlp<'a>) -> Result<&'a [[u8; 33]], DecoderError> {
    if !list.is_list() {
        return Err(DecoderError::RlpExpectedToBeList);
    }
    let (hashes, tail) = list.data()?.as_chunks::<33>();
    if !tail.is_empty() || hashes.iter().any(|hash| hash[0] != 0xa0) {
        return Err(DecoderError::Custom("Invalid DAG hash list"));
    }
    Ok(hashes)
}

fn reconstruct_canonical_block_rlp(
    ordered_transaction_hashes: &[[u8; 33]],
    index_list: Rlp<'_>,
    block_rlp: Rlp<'_>,
) -> Result<Vec<u8>> {
    const COMPACT_DAG_BLOCK_FIELD_COUNT: usize = 7;
    if list_item_count(&block_rlp)? != COMPACT_DAG_BLOCK_FIELD_COUNT {
        bail!("invalid compact finalized DAG block field count");
    }

    DagFields::decode(&block_rlp, 5)?;

    let mut stream = rlp::RlpStream::new_list(8);
    for field in 0..5 {
        stream.append_raw(block_rlp.at(field)?.as_raw(), 1);
    }

    stream.begin_list(list_item_count(&index_list)?);
    for encoded_index in index_list.iter() {
        let index: u32 = encoded_index.as_val()?;
        let Some(hash) = ordered_transaction_hashes.get(index as usize) else {
            bail!("finalized DAG block transaction index out of range");
        };
        stream.append_raw(hash, 1);
    }

    for field in 5..COMPACT_DAG_BLOCK_FIELD_COUNT {
        stream.append_raw(block_rlp.at(field)?.as_raw(), 1);
    }

    Ok(stream.out().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rlp::RlpStream;

    fn dag_block_rlp(signature: &[u8]) -> Vec<u8> {
        let mut stream = RlpStream::new_list(8);
        stream.append(&H256::from_low_u64_be(1));
        stream.append(&10u64);
        stream.append(&1234u64);
        stream.append(&vec![1u8, 2, 3]);
        stream.begin_list(1);
        stream.append(&H256::from_low_u64_be(2));
        stream.begin_list(1);
        stream.append(&H256::from_low_u64_be(3));
        stream.append(&signature);
        stream.append(&99u64);
        stream.out().to_vec()
    }

    #[test]
    fn decodes_dag_block_rlp() {
        let signature = vec![7u8; 65];
        let block = DagBlock::try_from(DagBlockRlp::new(&dag_block_rlp(&signature))).unwrap();

        assert_eq!(block.pivot, H256::from_low_u64_be(1));
        assert_eq!(block.level, 10);
        assert_eq!(block.timestamp, 1234);
        assert_eq!(block.vdf, vec![1, 2, 3]);
        assert_eq!(block.tips, vec![H256::from_low_u64_be(2)]);
        assert_eq!(block.transactions, vec![H256::from_low_u64_be(3)]);
        assert_eq!(block.signature, [7u8; 65]);
        assert_eq!(block.gas_estimation, 99);
    }

    #[test]
    fn rejects_dag_block_rlp_with_invalid_signature_length() {
        let err = DagBlock::try_from(DagBlockRlp::new(&dag_block_rlp(&[0u8; 64]))).unwrap_err();

        assert!(err.to_string().contains("Invalid signature length"));
    }

    #[test]
    fn rejects_partial_or_extended_dag_lists() {
        let signed = dag_block_rlp(&[7; 65]);
        let mut trailing = signed.clone();
        trailing.push(0x80);
        assert!(DagBlock::try_from(DagBlockRlp::new(&trailing)).is_err());

        for (position, replacement) in [(4, &[0x80][..]), (5, &[0xc1, 0xb8]), (6, &[0xc0])] {
            let mut stream = RlpStream::new_list(8);
            for (i, field) in Rlp::new(&signed).iter().enumerate() {
                stream.append_raw(
                    if i == position {
                        replacement
                    } else {
                        field.as_raw()
                    },
                    1,
                );
            }
            assert!(DagBlock::try_from(DagBlockRlp::new(&stream.out())).is_err());
        }

        let mut extended = RlpStream::new_list(9);
        for field in Rlp::new(&signed).iter() {
            extended.append_raw(field.as_raw(), 1);
        }
        extended.append_empty_data();
        assert!(DagBlock::try_from(DagBlockRlp::new(&extended.out())).is_err());
    }

    fn compact_dag_block_rlp() -> Vec<u8> {
        let mut stream = RlpStream::new_list(7);
        stream.append(&H256::zero());
        stream.append(&10u64);
        stream.append(&123456789u64);
        stream.append(&vec![1u8, 2, 3]);
        stream.begin_list(0);
        stream.append(&vec![0u8; 65]);
        stream.append(&1000u64);
        stream.out().to_vec()
    }

    #[test]
    fn validates_only_the_selected_compact_block_fields() {
        let compact = compact_dag_block_rlp();
        for (position, replacement) in [(4, &[0xc1, 0xb8][..]), (5, &[0x80])] {
            let mut malformed = RlpStream::new_list(7);
            for (i, field) in Rlp::new(&compact).iter().enumerate() {
                malformed.append_raw(
                    if i == position {
                        replacement
                    } else {
                        field.as_raw()
                    },
                    1,
                );
            }
            let mut bundle = RlpStream::new_list(3);
            bundle.begin_list(0);
            bundle.begin_list(2).begin_list(0).begin_list(0);
            bundle.begin_list(2);
            bundle.append_raw(&compact, 1);
            bundle.append_raw(&malformed.out(), 1);
            let bytes = bundle.out();
            let bundle = FinalizedDagBlockBundleRlp::new(&bytes);
            assert!(bundle.canonical_block_rlp(0).is_ok());
            assert!(bundle.canonical_block_rlp(1).is_err());
        }
    }

    #[test]
    fn finalized_dag_bundle_matches_independent_cpp_blocks() {
        let bundle =
            FinalizedDagBlockBundleRlp::new(include_bytes!("fixtures/dag_bundle_cpp/bundle.rlp"));
        let expected: [&[u8]; 3] = [
            include_bytes!("fixtures/dag_bundle_cpp/block-0.rlp"),
            include_bytes!("fixtures/dag_bundle_cpp/block-1.rlp"),
            include_bytes!("fixtures/dag_bundle_cpp/block-2.rlp"),
        ];
        let mut blocks = bundle.canonical_blocks().unwrap();
        assert_eq!(blocks.len(), expected.len());
        for (position, expected) in expected.into_iter().enumerate() {
            assert_eq!(bundle.canonical_block_rlp(position).unwrap(), expected);
            let reconstructed = blocks.next().unwrap().unwrap();
            assert_eq!(reconstructed, expected, "block position {position}");
            let decoded = DagBlock::try_from(DagBlockRlp::new(&reconstructed)).unwrap();
            assert_eq!(encode_signed_dag_block(&decoded), expected);
        }
        assert!(blocks.next().is_none());
        assert_eq!(
            bundle.canonical_block_rlp(3).unwrap_err().to_string(),
            "finalized DAG block bundle position out of range"
        );
    }

    #[test]
    fn indexed_read_skips_malformed_middle_dag_block() {
        let mut bytes = *include_bytes!("fixtures/dag_bundle_cpp/bundle.rlp");
        // Reproduce the fuzz seed by setting the middle block's first index to 3.
        bytes[109] = 3;
        let bundle = FinalizedDagBlockBundleRlp::new(&bytes);

        assert_eq!(
            bundle.canonical_block_rlp(1).unwrap_err().to_string(),
            "finalized DAG block transaction index out of range"
        );
        assert_eq!(
            bundle.canonical_block_rlp(2).unwrap(),
            include_bytes!("fixtures/dag_bundle_cpp/block-2.rlp").as_slice()
        );
    }

    #[test]
    fn reconstructs_finalized_dag_block_bundle_as_canonical_rlp() {
        let transactions = vec![H256::from_low_u64_be(1), H256::from_low_u64_be(2)];

        let mut bundle = RlpStream::new_list(3);
        bundle.begin_list(transactions.len());
        for hash in &transactions {
            bundle.append(hash);
        }
        bundle.begin_list(1);
        let indexes = [1u32, 0, 1];
        bundle.begin_list(indexes.len());
        for idx in indexes {
            bundle.append(&idx);
        }
        bundle.begin_list(1);
        bundle.append_raw(&compact_dag_block_rlp(), 1);
        let bundle = bundle.out();

        let full_rlp = FinalizedDagBlockBundleRlp::new(&bundle)
            .canonical_block_rlp(0)
            .unwrap();
        let full = Rlp::new(&full_rlp);

        assert_eq!(full.item_count().unwrap(), 8);
        let decoded_transactions: Vec<H256> = full.list_at(5).unwrap();
        assert_eq!(
            decoded_transactions,
            indexes.map(|idx| transactions[idx as usize])
        );
        assert_eq!(full.val_at::<Vec<u8>>(6).unwrap(), vec![0u8; 65]);
        assert_eq!(full.val_at::<u64>(7).unwrap(), 1000u64);
    }
}
