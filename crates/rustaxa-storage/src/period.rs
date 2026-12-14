//! Encoded period data, receipt lists and the index from PBFT block hash to period.

use anyhow::Result;
use ethereum_types::H256;
use std::sync::Arc;

use crate::db::{DbReader, DbWriter};
use crate::{Column, StorageError};

pub struct PeriodRepository<D: DbReader> {
    db: Arc<D>,
}

/// Skip common canonical lists in a fresh, exactly framed list.
/// For any other framing, use the original decoder from the start so that
/// invalid prefixes, truncated lists and position errors keep their exact meaning.
pub(crate) fn item_at<'a>(
    list: &rlp::Rlp<'a>,
    index: usize,
) -> Result<&'a [u8], rlp::DecoderError> {
    let fallback = || list.at(index).map(|value| value.as_raw());
    if !list.is_list() || index == 0 {
        return fallback();
    }
    let Ok(mut bytes) = list.data() else {
        return fallback();
    };
    for _ in 0..index {
        let size = match bytes {
            [tag @ 0xc0..=0xf7, ..] => 1 + usize::from(*tag - 0xc0),
            [0xf8, n @ 56..=255, ..] => 2 + usize::from(*n),
            [0xf9, a @ 1..=255, b, ..] => 3 + usize::from(u16::from_be_bytes([*a, *b])),
            _ => return fallback(),
        };
        let Some(next) = bytes.get(size..) else {
            return fallback();
        };
        bytes = next;
    }
    let info = rlp::Rlp::new(bytes).payload_info()?;
    Ok(&bytes[..info.total()])
}

impl<D: DbReader> PeriodRepository<D> {
    /// Creates a period repository over the shared database handle.
    pub fn new(db: Arc<D>) -> Self {
        PeriodRepository { db }
    }

    /// Returns serialized period payload bytes, or empty bytes when missing.
    pub fn data_raw(&self, period: u64) -> Result<Vec<u8>> {
        Ok(self
            .db
            .get(Column::PeriodData, &period.to_le_bytes())?
            .map(|value| value.as_ref().to_vec())
            .unwrap_or_default())
    }

    /// Resolves finalized period number for a PBFT block hash.
    pub fn by_pbft_hash(&self, pbft_hash: H256) -> Result<Option<u64>> {
        match self.db.get(Column::PbftBlockPeriod, pbft_hash.as_bytes())? {
            Some(value) => {
                let value = value.as_ref();
                if value.len() != std::mem::size_of::<u64>() {
                    return Err(StorageError::Read(format!(
                        "Invalid pbft_block_period value size: expected {}, got {}",
                        std::mem::size_of::<u64>(),
                        value.len()
                    ))
                    .into());
                }

                let mut period_bytes = [0u8; 8];
                period_bytes.copy_from_slice(value);
                Ok(Some(u64::from_le_bytes(period_bytes)))
            }
            None => Ok(None),
        }
    }

    /// Borrows one encoded receipt list for a single query. Missing rows
    /// return None. Release the slice when the query has copied its results.
    pub fn receipt_row(&self, period: u64) -> Result<Option<impl AsRef<[u8]> + '_>> {
        self.db
            .get(Column::FinalChainReceiptByPeriod, &period.to_le_bytes())
    }

    /// Returns serialized final-chain receipts for a period, or empty bytes
    /// when no receipts are stored.
    pub fn receipt(&self, period: u64) -> Result<Vec<u8>> {
        Ok(self
            .receipt_row(period)?
            .map(|value| value.as_ref().to_vec())
            .unwrap_or_default())
    }

    /// Copies one encoded receipt from a period list. Missing rows and positions
    /// return no receipt so callers can check the legacy hash index.
    pub fn receipt_at(&self, period: u64, position: u32) -> Result<Option<Vec<u8>>> {
        let Some(row) = self.receipt_row(period)? else {
            return Ok(None);
        };
        let bytes = row.as_ref();
        if bytes.is_empty() {
            return Ok(None);
        }
        let list = rlp::Rlp::new(bytes);
        let index = position as usize;
        if list.is_list()
            && list
                .payload_info()
                .is_ok_and(|info| info.total() == bytes.len())
        {
            // The counted iterator stops at the first malformed or missing item.
            return Ok(item_at(&list, index).ok().map(<[u8]>::to_vec));
        }
        // Preserve the counted decoder's errors for invalid framing and trailing bytes.
        if index >= list.item_count()? {
            return Ok(None);
        }
        Ok(Some(list.at(index)?.as_raw().to_vec()))
    }
}

impl<D: DbReader + DbWriter> PeriodRepository<D> {
    /// Stores serialized period payload keyed by period number.
    pub fn write(&self, period: u64, period_data_rlp: &[u8]) -> Result<()> {
        self.db
            .put(Column::PeriodData, &period.to_le_bytes(), period_data_rlp)
    }

    /// Stages the supplied period RLP unchanged under the little-endian period key.
    pub fn write_in_batch(
        &self,
        batch: &mut D::Batch,
        period: u64,
        period_data_rlp: &[u8],
    ) -> Result<()> {
        self.db.batch_put(
            batch,
            Column::PeriodData,
            &period.to_le_bytes(),
            period_data_rlp,
        )
    }

    /// Stores finalized PBFT hash-to-period index entry.
    pub fn write_pbft_period(&self, pbft_block_hash: H256, period: u64) -> Result<()> {
        self.db.put(
            Column::PbftBlockPeriod,
            pbft_block_hash.as_bytes(),
            &period.to_le_bytes(),
        )
    }

    /// Stages the little-endian period number under the finalized PBFT block hash.
    pub fn write_pbft_period_in_batch(
        &self,
        batch: &mut D::Batch,
        pbft_block_hash: H256,
        period: u64,
    ) -> Result<()> {
        self.db.batch_put(
            batch,
            Column::PbftBlockPeriod,
            pbft_block_hash.as_bytes(),
            &period.to_le_bytes(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_backend::MemoryStore;

    #[test]
    fn test_period_data_raw_found() {
        let db = Arc::new(MemoryStore::default());
        let repo = PeriodRepository::new(db.clone());

        let period = 77u64;
        let expected = vec![0xC1, 0xAA, 0xBB];
        db.seed(Column::PeriodData, &period.to_le_bytes(), &expected);

        let result = repo.data_raw(period).unwrap();
        assert_eq!(result, expected);
    }

    #[test]
    fn test_period_data_raw_missing() {
        let db = Arc::new(MemoryStore::default());
        let repo = PeriodRepository::new(db);

        let result = repo.data_raw(11).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn test_period_data_batch_write_waits_for_commit() {
        let db = Arc::new(MemoryStore::default());
        let repo = PeriodRepository::new(db.clone());
        let period = 78u64;

        let mut batch = DbWriter::create_batch(db.as_ref());
        repo.write_in_batch(&mut batch, period, &[0xC1, 0xCC])
            .unwrap();

        assert!(repo.data_raw(period).unwrap().is_empty());

        DbWriter::commit_batch(db.as_ref(), batch).unwrap();

        assert_eq!(repo.data_raw(period).unwrap(), vec![0xC1, 0xCC]);
    }

    #[test]
    fn test_block_receipt_found() {
        let db = Arc::new(MemoryStore::default());
        let repo = PeriodRepository::new(db.clone());

        let period = 88u64;
        let expected = vec![0xC2, 0xAA, 0xBB];
        db.seed(
            Column::FinalChainReceiptByPeriod,
            &period.to_le_bytes(),
            &expected,
        );

        assert!(repo.receipt_row(period + 1).unwrap().is_none());
        assert_eq!(
            repo.receipt_row(period).unwrap().unwrap().as_ref(),
            expected
        );
        let result = repo.receipt(period).unwrap();
        assert_eq!(result, expected);
    }

    #[test]
    fn receipt_position_matches_counted_list_and_preserves_missing_rows() {
        let db = Arc::new(MemoryStore::default());
        let repo = PeriodRepository::new(db.clone());
        assert_eq!(repo.receipt_at(1, 0).unwrap(), None);
        for bytes in [
            &[][..],
            &[0xc0],
            &[0xc3, 0xc0, 0xc1, 0x01],
            &[0xc2, 0x01, 0x82],
            &[0xc3, 0x01],
            &[0xc1, 0x01, 0x02],
            &[0xf8],
            &[0x80],
        ] {
            db.seed(
                Column::FinalChainReceiptByPeriod,
                &1_u64.to_le_bytes(),
                bytes,
            );
            for index in [0, 1, 2, u32::MAX] {
                let expected = (|| -> Result<Option<Vec<u8>>> {
                    let list = rlp::Rlp::new(bytes);
                    if bytes.is_empty() || index as usize >= list.item_count()? {
                        return Ok(None);
                    }
                    Ok(Some(list.at(index as usize)?.as_raw().to_vec()))
                })();
                assert_eq!(
                    repo.receipt_at(1, index).map_err(|error| error.to_string()),
                    expected.map_err(|error| error.to_string())
                );
            }
        }
    }

    #[test]
    fn test_block_receipt_missing() {
        let db = Arc::new(MemoryStore::default());
        let repo = PeriodRepository::new(db);

        let result = repo.receipt(12).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn test_mock_period_store_exist() {
        let db = MemoryStore::default();
        let key = 3u64.to_le_bytes();

        assert!(!db.exist(Column::PeriodData, &key).unwrap());
        db.seed(Column::PeriodData, &key, &[0xAA]);
        assert!(db.exist(Column::PeriodData, &key).unwrap());
        assert!(!db.exist(Column::PbftBlockPeriod, &key).unwrap());
    }

    #[test]
    fn test_period_from_pbft_hash_found() {
        let db = Arc::new(MemoryStore::default());
        let repo = PeriodRepository::new(db.clone());

        let hash = H256::from_low_u64_be(42);
        let period = 1234u64;
        db.seed(
            Column::PbftBlockPeriod,
            hash.as_bytes(),
            &period.to_le_bytes(),
        );

        let result = repo.by_pbft_hash(hash).unwrap();
        assert_eq!(result, Some(period));
    }

    #[test]
    fn test_period_from_pbft_hash_missing() {
        let db = Arc::new(MemoryStore::default());
        let repo = PeriodRepository::new(db);

        let result = repo.by_pbft_hash(H256::from_low_u64_be(1)).unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn test_pbft_period_batch_write_waits_for_commit() {
        let db = Arc::new(MemoryStore::default());
        let repo = PeriodRepository::new(db.clone());
        let hash = H256::from_low_u64_be(43);

        let mut batch = DbWriter::create_batch(db.as_ref());
        repo.write_pbft_period_in_batch(&mut batch, hash, 1235)
            .unwrap();

        assert_eq!(repo.by_pbft_hash(hash).unwrap(), None);

        DbWriter::commit_batch(db.as_ref(), batch).unwrap();

        assert_eq!(repo.by_pbft_hash(hash).unwrap(), Some(1235));
    }

    #[test]
    fn test_period_from_pbft_hash_invalid_length() {
        let db = Arc::new(MemoryStore::default());
        let repo = PeriodRepository::new(db.clone());

        let hash = H256::from_low_u64_be(2);
        db.seed(Column::PbftBlockPeriod, hash.as_bytes(), &[1, 2, 3]);

        let err = repo.by_pbft_hash(hash).unwrap_err().to_string();
        assert!(err.contains("Invalid pbft_block_period value size"));
    }

    #[test]
    fn indexed_item_preserves_decoder_errors_and_bytes() {
        let mut cases = vec![
            vec![1],
            vec![0xc0],
            vec![0xf8, 2, 1, 2],
            vec![0xf9, 0, 56],
            vec![0xf8, 56],
            vec![0xf7, 1],
        ];
        for length in [55, 56, 103, 255, 256, 320, 65535, 65536] {
            let mut value = rlp::RlpStream::new_list(length);
            for _ in 0..length {
                value.append(&1u8);
            }
            cases.push(value.out().to_vec());
        }
        for bytes in cases {
            let mut list = rlp::RlpStream::new_list(4);
            let mut first = vec![0xf8, 56];
            first.extend([1; 56]);
            let mut second = vec![0xf9, 1, 0];
            second.extend([1; 256]);
            list.append_raw(&first, 1).append_raw(&second, 1);
            list.append_raw(&bytes, 1).append(&1u8);
            let encoded = list.out();
            for index in [0, 1, 2, 3, 4, u32::MAX as usize] {
                let expected = rlp::Rlp::new(&encoded).at(index).map(|v| v.as_raw());
                assert_eq!(item_at(&rlp::Rlp::new(&encoded), index), expected);
            }
        }
    }
}
