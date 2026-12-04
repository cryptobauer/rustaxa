//! Taraxa DPoS configuration history in the concrete database.

use super::*;

impl ConcreteStateReader {
    /// Reads the latest Taraxa DPoS configuration effective at the requested period.
    /// Column 8 stores update heights as minimal big-endian integers. Lexical key
    /// order changes at byte-width boundaries, so compare the heights numerically.
    /// The query period can exceed the head when delegation delay still selects a finalized root.
    pub fn dpos_config_rlp_at(
        &self,
        period: FinalChainBlockNumber,
    ) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        let mut selected = None;
        for row in self.db.iterator_cf("8", IteratorMode::Start)? {
            let (key, value) =
                row.map_err(|e| diagnostic_io(e, "dpos_config_read", "8", "update_period"))?;
            if key.len() > 8 || key.first() == Some(&0) {
                return Err(ConcreteReadError::Corrupt(
                    "Invalid DPoS configuration update period".into(),
                ));
            }
            let mut bytes = [0; 8];
            bytes[8 - key.len()..].copy_from_slice(&key);
            let height = u64::from_be_bytes(bytes);
            if height <= period.as_u64()
                && selected
                    .as_ref()
                    .is_none_or(|(previous, _)| height > *previous)
            {
                selected = Some((height, value));
            }
        }
        Ok(selected.map(|(_, value)| value.into_vec()))
    }
}
