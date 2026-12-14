//! Resolve finalized DAG references within a single execution capture.

use crate::pbft_execution_inputs::{MAXIMUM_TRANSACTION_HASHES, exact_input_rlp};
use anyhow::Result;
use rlp::Rlp;

/// One period from the caller's read snapshot. DAG order can revisit earlier
/// positions, so retain the slices already traversed, bounded by the input limit.
pub(super) struct FinalizedTransactions<'a> {
    transactions: Rlp<'a>,
    items: Vec<&'a [u8]>,
}

impl<'a> FinalizedTransactions<'a> {
    pub(super) fn new(period_data: &'a [u8]) -> Result<Self> {
        Ok(Self {
            transactions: exact_input_rlp(period_data)?.at(3)?,
            items: Vec::new(),
        })
    }

    pub(super) fn count(&self) -> Result<u32> {
        Ok(u32::try_from(self.transactions.item_count()?)?)
    }

    pub(super) fn regular(&mut self, position: u32) -> Result<Vec<u8>> {
        let index = position as usize;
        if u64::from(position) >= MAXIMUM_TRANSACTION_HASHES {
            return Ok(self.transactions.at(index)?.as_raw().to_vec());
        }
        // Rlp caches its last offset. Advance only to the requested position,
        // without requiring a valid suffix for an earlier transaction.
        while self.items.len() <= index {
            self.items
                .push(self.transactions.at(self.items.len())?.as_raw());
        }
        Ok(self.items[index].to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rlp::RlpStream;

    fn period(list: &[u8]) -> Vec<u8> {
        let mut stream = RlpStream::new_list(4);
        stream.append(&0u8).append(&0u8).append(&0u8);
        stream.append_raw(list, 1);
        stream.out().to_vec()
    }

    #[test]
    fn shuffled_positions_match_independent_reads_including_malformed_rows() {
        for list in [
            &[0xc5, 0x80, 0x01, 0xc2, 0x01, 0x02][..],
            &[0xc2, 0x01, 0x82],
            &[0x80],
            &[0xc0],
        ] {
            let row = period(list);
            for pos in [0, 1, 2, 3, u32::MAX] {
                let mut view = FinalizedTransactions::new(&row).unwrap();
                let expected = Rlp::new(list).at(pos as usize).map(|r| r.as_raw().to_vec());
                assert_eq!(
                    view.regular(pos).map_err(|e| e.to_string()),
                    expected.map_err(|e| e.to_string())
                );
            }
        }
        let row = period(&[0xc3, 1, 2, 3]);
        let mut view = FinalizedTransactions::new(&row).unwrap();
        for pos in [2, 0, 1, 0] {
            assert_eq!(view.regular(pos).unwrap(), vec![pos as u8 + 1]);
            assert_eq!(view.count().unwrap(), 3);
        }
        let mut corrupt = row;
        corrupt.push(0);
        assert!(FinalizedTransactions::new(&corrupt).is_err());
    }

    #[test]
    fn high_positions_remain_accessible_without_allocating_an_unbounded_index() {
        let n = MAXIMUM_TRANSACTION_HASHES as usize;
        let mut list = RlpStream::new_list(n + 1);
        for _ in 0..n {
            list.append(&0u8);
        }
        list.append(&7u8);
        let row = period(&list.out());
        let mut view = FinalizedTransactions::new(&row).unwrap();
        assert_eq!(view.regular(n as u32).unwrap(), [7]);
        assert!(view.items.is_empty());
        assert_eq!(view.regular(0).unwrap(), [0x80]);
    }
}
