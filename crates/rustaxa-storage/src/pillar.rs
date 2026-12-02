use anyhow::Result;
use std::sync::Arc;

use crate::Column;
use crate::SINGLE_VALUE_KEY;
use crate::db::{DbReader, DbWriter};

pub struct PillarRepository<D: DbReader> {
    db: Arc<D>,
}

impl<D: DbReader> PillarRepository<D> {
    /// Creates a pillar repository over the shared database handle.
    pub fn new(db: Arc<D>) -> Self {
        PillarRepository { db }
    }

    /// Returns serialized pillar block payload for a period when available.
    /// C++ mapping: `DbStorage::getPillarBlock(PbftPeriod) const`.
    pub fn rlp(&self, period: u64) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::PillarBlock, &period.to_le_bytes())?
            .map(|value| value.as_ref().to_vec())
            .filter(|value| !value.is_empty()))
    }

    /// Returns the newest serialized pillar block payload in storage.
    /// C++ mapping: `DbStorage::getLatestPillarBlock() const`.
    pub fn latest_rlp(&self) -> Result<Option<Vec<u8>>> {
        // Pillar periods use the numeric column comparator. Ignore empty rows
        // and invalid keys at the tip. Return any read error before the result.
        for item in self.db.iter_rev(Column::PillarBlock) {
            let (key, value) = item?;
            if key.len() == 8 && !value.is_empty() {
                return Ok(Some(value.into_vec()));
            }
        }
        Ok(None)
    }

    /// Returns serialized local pillar vote payload for current pillar state.
    /// C++ mapping: `DbStorage::getOwnPillarBlockVote() const`.
    pub fn own_vote_rlp(&self) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::CurrentPillarBlockOwnVote, &SINGLE_VALUE_KEY)?
            .map(|value| value.as_ref().to_vec())
            .filter(|value| !value.is_empty()))
    }

    /// Returns serialized current pillar-chain state payload.
    /// C++ mapping: `DbStorage::getCurrentPillarBlockData() const`.
    pub fn current_data_rlp(&self) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::CurrentPillarBlockData, &SINGLE_VALUE_KEY)?
            .map(|value| value.as_ref().to_vec())
            .filter(|value| !value.is_empty()))
    }
}

impl<D: DbReader + DbWriter> PillarRepository<D> {
    /// Stores serialized pillar block payload for its period.
    /// C++ mapping: `DbStorage::savePillarBlock(const std::shared_ptr<pillar_chain::PillarBlock>&)`.
    pub fn write(&self, period: u64, pillar_block_rlp: &[u8]) -> Result<()> {
        self.db
            .put(Column::PillarBlock, &period.to_le_bytes(), pillar_block_rlp)
    }

    /// Stores serialized local pillar vote payload.
    /// C++ mapping: `DbStorage::saveOwnPillarBlockVote(const std::shared_ptr<PillarVote>&)`.
    pub fn write_own_vote(&self, vote_rlp: &[u8]) -> Result<()> {
        self.db.put(
            Column::CurrentPillarBlockOwnVote,
            &SINGLE_VALUE_KEY,
            vote_rlp,
        )
    }

    /// Stores serialized current pillar-chain state payload.
    /// C++ mapping: `DbStorage::saveCurrentPillarBlockData(const pillar_chain::CurrentPillarBlockDataDb&)`.
    pub fn write_current_data(&self, data_rlp: &[u8]) -> Result<()> {
        self.db
            .put(Column::CurrentPillarBlockData, &SINGLE_VALUE_KEY, data_rlp)
    }
}

impl crate::Storage {
    /// Stages a new pillar anchor and removes the previous anchor's local vote.
    pub fn stage_current_pillar_data(
        &self,
        batch: &mut crate::StorageWriteBatch,
        data: &[u8],
    ) -> Result<()> {
        self.batch_put_raw(
            batch,
            Column::CurrentPillarBlockData,
            &SINGLE_VALUE_KEY,
            data,
        )?;
        self.batch_delete_raw(batch, Column::CurrentPillarBlockOwnVote, &SINGLE_VALUE_KEY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_backend::MemoryStore;

    #[test]
    fn test_pillar_block_rlp() {
        let db = Arc::new(MemoryStore::default());
        let repo = PillarRepository::new(db.clone());
        let period = 8u64;
        let block = vec![0xCA, 0x01];

        assert_eq!(repo.rlp(period).unwrap(), None);

        db.seed(Column::PillarBlock, &period.to_le_bytes(), &block);
        assert_eq!(repo.rlp(period).unwrap(), Some(block));
    }

    #[test]
    fn test_latest_pillar_block_rlp() {
        let db = Arc::new(MemoryStore::default());
        let repo = PillarRepository::new(db.clone());
        assert_eq!(repo.latest_rlp().unwrap(), None);

        db.seed(Column::PillarBlock, &1u64.to_le_bytes(), &[0xA1]);
        db.seed(Column::PillarBlock, &5u64.to_le_bytes(), &[0xA5]);
        db.seed(Column::PillarBlock, &3u64.to_le_bytes(), &[0xA3]);

        assert_eq!(repo.latest_rlp().unwrap(), Some(vec![0xA5]));
    }

    #[test]
    fn latest_pillar_block_rlp_uses_numerically_correct_period_order() {
        let db = Arc::new(MemoryStore::default());
        let repo = PillarRepository::new(db.clone());
        assert_eq!(repo.latest_rlp().unwrap(), None);

        db.seed(Column::PillarBlock, &254u64.to_le_bytes(), &[0xA0]);
        db.seed(Column::PillarBlock, &255u64.to_le_bytes(), &[0xA1]);
        db.seed(Column::PillarBlock, &256u64.to_le_bytes(), &[0xA2]);
        assert_eq!(repo.latest_rlp().unwrap(), Some(vec![0xA2]));

        db.seed(Column::PillarBlock, &4096u64.to_le_bytes(), &[0xA3]);
        assert_eq!(repo.latest_rlp().unwrap(), Some(vec![0xA3]));
    }

    #[test]
    fn reopened_pillar_tip_skips_empty_rows_in_numeric_order() {
        let path = crate::test_paths::new_path("pillar-tip");
        let config = crate::Config::new(path);
        let storage = crate::Storage::new(config.clone()).unwrap();
        for (period, bytes) in [(255, &[1][..]), (256, &[2]), (4096, &[])] {
            storage.pillar().write(period, bytes).unwrap();
        }
        drop(storage);
        let reopened = crate::Storage::new(config).unwrap();
        assert_eq!(reopened.pillar().latest_rlp().unwrap(), Some(vec![2]));
    }

    #[test]
    fn test_own_pillar_block_vote_rlp() {
        let db = Arc::new(MemoryStore::default());
        let repo = PillarRepository::new(db.clone());
        let vote = vec![0xD1, 0x11];

        assert_eq!(repo.own_vote_rlp().unwrap(), None);

        db.seed(Column::CurrentPillarBlockOwnVote, &SINGLE_VALUE_KEY, &vote);
        assert_eq!(repo.own_vote_rlp().unwrap(), Some(vote));
    }

    #[test]
    fn test_current_pillar_block_data_rlp() {
        let db = Arc::new(MemoryStore::default());
        let repo = PillarRepository::new(db.clone());
        let data = vec![0xC1, 0x42];

        assert_eq!(repo.current_data_rlp().unwrap(), None);

        db.seed(Column::CurrentPillarBlockData, &SINGLE_VALUE_KEY, &data);
        assert_eq!(repo.current_data_rlp().unwrap(), Some(data));
    }
}
