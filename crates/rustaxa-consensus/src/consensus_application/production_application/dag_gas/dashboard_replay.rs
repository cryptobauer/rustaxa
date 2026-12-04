//! Selects canonical replay inputs before releasing the publication read scope.

use super::*;
use rustaxa_storage::{StorageCoordinationError, StoredTransactionLocation};
use rustaxa_types::codec::rlp::final_chain::{LegacyBlockHeaderRlp, LegacyBlockHeaderRlpInput};
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::concrete_state::ConcreteReadError;
use rustaxa_types::dashboard_replay::{ReplayKey, ReplayStatus};

const MAX_PREFIX: usize = 128;
const MAX_ROW_BYTES: usize = 4 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 4096;
const MAX_TRANSACTION_BYTES: usize = 128 * 1024;
const MAX_RECEIPT_BYTES: usize = 128 * 1024;
const MAX_SEQUENCE_BYTES: usize = 512 * 1024;

#[doc(hidden)]
pub struct DashboardReplayInput {
    pub checkpoint: ConcreteCheckpointReaders,
    pub parent: ConcreteStateIdentity,
    pub period: FinalChainBlockNumber,
    pub block_header: Vec<u8>,
    pub chain_id: u64,
    pub phase: PbftInstructionPhase,
    pub cornus: bool,
    pub slashing_active: bool,
    pub credit_fees: bool,
    pub transactions: Vec<Vec<u8>>,
    pub receipts: Vec<(bool, u64)>,
    block_hashes: Vec<Option<[u8; 32]>>,
}

impl DashboardReplayInput {
    /// Reads a finalized block hash captured with the replay inputs.
    pub fn block_hash(&self, number: FinalChainBlockNumber) -> Option<[u8; 32]> {
        let index = self
            .period
            .as_u64()
            .checked_sub(number.as_u64())?
            .checked_sub(1)?;
        self.block_hashes
            .get(usize::try_from(index).ok()?)
            .copied()
            .flatten()
    }

    pub fn is_protocol_native(&self, address: [u8; 20]) -> bool {
        address == DPOS_CONTRACT_ADDRESS
            || (self.slashing_active && address == SLASHING_CONTRACT_ADDRESS)
    }
}

impl BoundConsensusApplication {
    /// Pins the canonical replay sequence and preceding concrete state.
    #[doc(hidden)]
    pub fn prepare_dashboard_replay(
        &self,
        key: ReplayKey,
        keep_running: &(dyn Fn() -> bool + Sync),
    ) -> Result<std::result::Result<DashboardReplayInput, ReplayStatus>> {
        let selected = self.dashboard_replay_input(key, keep_running);
        if !keep_running() {
            return Ok(Err(ReplayStatus::Cancelled));
        }
        match selected {
            Ok(input) => Ok(Ok(input)),
            Err(error) => match error.downcast::<SelectionError>() {
                Ok(SelectionError(status)) => Ok(Err(status)),
                Err(error)
                    if matches!(
                        error.downcast_ref::<StorageCoordinationError>(),
                        Some(StorageCoordinationError::ReadUnavailable)
                    ) =>
                {
                    Ok(Err(ReplayStatus::Busy))
                }
                Err(error)
                    if matches!(
                        error.downcast_ref::<ConcreteReadError>(),
                        Some(
                            ConcreteReadError::Pruned(_) | ConcreteReadError::HistoryUnavailable(_)
                        )
                    ) =>
                {
                    Ok(Err(ReplayStatus::Unavailable))
                }
                Err(error) => Err(error),
            },
        }
    }

    fn dashboard_replay_input(
        &self,
        key: ReplayKey,
        keep_running: &(dyn Fn() -> bool + Sync),
    ) -> Result<DashboardReplayInput> {
        check_running(keep_running)?;
        let index = key.index as usize;
        if index > MAX_PREFIX {
            return reject(ReplayStatus::Unsupported);
        }
        let action = self.source.read()?;
        action.validate(self)?;
        let storage = &self.core.storage;
        let chain = &self.core.final_chain;
        let location = bounded_row(storage, Column::TrxPeriod, &key.transaction_hash, 32)?
            .ok_or(SelectionError(ReplayStatus::Unavailable))?;
        let location = StoredTransactionLocation::decode(&location)?;
        let committed = read_committed_identity(storage)?;
        let period = FinalChainBlockNumber::new(location.period);
        ensure!(
            chain.last_block_number_typed()? == committed.period,
            "DASHBOARD_REPLAY_HEAD_MISMATCH"
        );
        if location.position != key.index || period > committed.period || period.is_genesis() {
            return reject(ReplayStatus::Unavailable);
        }
        let number_key = location.period.to_le_bytes();
        if bounded_row(storage, Column::FinalChainBlkHashByNumber, &number_key, 32)?.as_deref()
            != Some(&key.block_hash)
            || bounded_row(
                storage,
                Column::FinalChainBlkNumberByHash,
                &key.block_hash,
                8,
            )?
            .as_deref()
                != Some(&number_key)
        {
            return reject(ReplayStatus::Unavailable);
        }
        if location.is_system
            || self.source.schedule.correction_stage(period) != CorrectionStage::Historical
        {
            return reject(ReplayStatus::Unsupported);
        }

        let data = required_row(storage, Column::PeriodData, &number_key, MAX_ROW_BYTES)?;
        let data = rlp::Rlp::new(&data);
        let pbft = data.at(0)?;
        if pbft.as_raw().len() > MAX_HEADER_BYTES {
            return reject(ReplayStatus::Unsupported);
        }
        let stored_header = required_row(
            storage,
            Column::FinalChainBlkByNumber,
            &number_key,
            MAX_HEADER_BYTES,
        )?;
        let header = LegacyBlockHeaderRlp::try_from(
            LegacyBlockHeaderRlpInput::new(
                StoredBlockHeaderRlp::new(&stored_header),
                chain.block_gas_limit().as_u64(),
                chain.genesis_timestamp(),
            )
            .block_number(period)
            .signed_pbft_block(SignedPbftBlockRlp::new(pbft.as_raw())),
        )?;
        ensure!(
            header.hash()?.0 == key.block_hash,
            "DASHBOARD_REPLAY_HEADER_HASH_MISMATCH"
        );

        let ordered = data.at(3)?;
        ensure!(ordered.is_list(), "DASHBOARD_REPLAY_TRANSACTION_SEQUENCE");
        let mut transactions = Vec::with_capacity(index + 1);
        let mut total_bytes = 0;
        for position in 0..=index {
            check_running(keep_running)?;
            let bytes = ordered.at(position)?.as_raw();
            total_bytes += bytes.len();
            if bytes.len() > MAX_TRANSACTION_BYTES || total_bytes > MAX_SEQUENCE_BYTES {
                return reject(ReplayStatus::Unsupported);
            }
            transactions.push(bytes.to_vec());
        }
        ensure!(
            rustaxa_types::keccak256(&transactions[index]).0 == key.transaction_hash,
            "DASHBOARD_REPLAY_TRANSACTION_HASH_MISMATCH"
        );

        let receipt_rows = bounded_row(
            storage,
            Column::FinalChainReceiptByPeriod,
            &number_key,
            MAX_ROW_BYTES,
        )?
        .unwrap_or_default();
        let receipts =
            replay_receipts(&receipt_rows, &transactions, keep_running, |hash, limit| {
                required_row(storage, Column::FinalChainReceiptByTrxHash, hash, limit)
            })?;

        check_running(keep_running)?;
        let parent_period = FinalChainBlockNumber::new(location.period - 1);
        let parent_header = required_row(
            storage,
            Column::FinalChainBlkByNumber,
            &parent_period.as_u64().to_le_bytes(),
            MAX_HEADER_BYTES,
        )?;
        let parent_header =
            StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&parent_header))?;
        let parent = ConcreteStateIdentity {
            period: parent_period,
            state_root: parent_header.state_root.0,
        };
        let parent_hash = required_row(
            storage,
            Column::FinalChainBlkHashByNumber,
            &parent_period.as_u64().to_le_bytes(),
            32,
        )?;
        ensure!(
            rlp::Rlp::new(header.as_bytes())
                .val_at::<ethereum_types::H256>(1)?
                .as_bytes()
                == parent_hash,
            "DASHBOARD_REPLAY_PARENT_HASH_MISMATCH"
        );
        let checkpoint =
            self.source
                .concrete_state
                .open_checkpoint(&action.guard, committed, parent)?;
        check_running(keep_running)?;
        let dpos_code_empty = !matches!(
            checkpoint.account_at(parent, DPOS_CONTRACT_ADDRESS)?,
            ConcreteRead::Present(record) if record.account.code_size > 0
        );
        if !chain
            .native_code_updates(period, dpos_code_empty)
            .is_empty()
        {
            return reject(ReplayStatus::Unsupported);
        }
        // Missing hashes in pruned history are harmless unless execution reads them.
        let block_hashes = (1..=location.period.min(256))
            .map(|distance| {
                check_running(keep_running)?;
                bounded_row(
                    storage,
                    Column::FinalChainBlkHashByNumber,
                    &(location.period - distance).to_le_bytes(),
                    32,
                )?
                .map(|bytes| {
                    bytes
                        .try_into()
                        .map_err(|_| anyhow::anyhow!("DASHBOARD_REPLAY_BLOCK_HASH_WIDTH"))
                })
                .transpose()
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(DashboardReplayInput {
            checkpoint,
            parent,
            period,
            block_header: header.into_vec(),
            chain_id: self.source.schedule.chain_id(),
            phase: chain.pbft_execution_instruction_phase(period),
            cornus: chain.pbft_execution_cornus(period),
            slashing_active: chain
                .native_contract_kind(period, SLASHING_CONTRACT_ADDRESS)
                .is_some(),
            credit_fees: chain.pre_magnolia_fee_reward_period(period),
            transactions,
            receipts,
            block_hashes,
        })
    }
}

fn replay_receipts(
    period_row: &[u8],
    transactions: &[Vec<u8>],
    keep_running: &(dyn Fn() -> bool + Sync),
    mut by_hash: impl FnMut(&[u8], usize) -> Result<Vec<u8>>,
) -> Result<Vec<(bool, u64)>> {
    // Imported periods can have receipts only in the transaction hash index.
    let mut payload = match period_row {
        [] | [0x80] => &[][..],
        _ => {
            let list = rlp::Rlp::new(period_row);
            ensure!(list.is_list(), "DASHBOARD_REPLAY_RECEIPT_LIST");
            ensure!(
                list.payload_info()?.total() == period_row.len(),
                "DASHBOARD_REPLAY_RECEIPT_LIST"
            );
            list.data()?
        }
    };
    let mut receipts = Vec::with_capacity(transactions.len());
    let mut remaining = MAX_ROW_BYTES;
    for transaction in transactions {
        check_running(keep_running)?;
        let fallback;
        let receipt = if payload.is_empty() {
            let hash = rustaxa_types::keccak256(transaction);
            fallback = by_hash(hash.as_bytes(), remaining.min(MAX_RECEIPT_BYTES))?;
            rlp::Rlp::new(&fallback)
        } else {
            let size = rlp::Rlp::new(payload).payload_info()?.total();
            let (row, rest) = payload.split_at(size);
            payload = rest;
            rlp::Rlp::new(row)
        };
        let size = receipt.as_raw().len();
        if size > MAX_RECEIPT_BYTES || size > remaining {
            return reject(ReplayStatus::Unsupported);
        }
        remaining -= size;
        ensure!(receipt.item_count()? == 5, "DASHBOARD_REPLAY_RECEIPT_SHAPE");
        let status = receipt.val_at::<u8>(0)?;
        ensure!(status <= 1, "DASHBOARD_REPLAY_RECEIPT_STATUS");
        receipts.push((status == 1, receipt.val_at::<u64>(1)?));
    }
    Ok(receipts)
}

#[derive(Debug)]
struct SelectionError(ReplayStatus);

impl std::fmt::Display for SelectionError {
    fn fmt(&self, display: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(display, "dashboard replay selection: {}", self.0.label())
    }
}

impl std::error::Error for SelectionError {}

fn reject<T>(status: ReplayStatus) -> Result<T> {
    Err(SelectionError(status).into())
}

fn check_running(keep_running: &(dyn Fn() -> bool + Sync)) -> Result<()> {
    if keep_running() {
        Ok(())
    } else {
        reject(ReplayStatus::Cancelled)
    }
}

fn bounded_row(
    storage: &Storage,
    column: Column,
    key: &[u8],
    limit: usize,
) -> Result<Option<Vec<u8>>> {
    storage.with_pinned_raw(column, key, |row| match row {
        Some(bytes) if bytes.len() > limit => reject(ReplayStatus::Unsupported),
        Some(bytes) => Ok(Some(bytes.to_vec())),
        None => Ok(None),
    })?
}

fn required_row(storage: &Storage, column: Column, key: &[u8], limit: usize) -> Result<Vec<u8>> {
    bounded_row(storage, column, key, limit)?
        .ok_or_else(|| SelectionError(ReplayStatus::Unavailable).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_selects_the_same_prefix_and_target_receipts_in_both_layouts() {
        let transactions = [vec![1], vec![2]];
        let rows = [
            [0xc5, 0x80, 17, 0x80, 0x80, 0xc0],
            [0xc5, 1, 43, 0x80, 0x80, 0xc0],
        ];
        let mut list = rlp::RlpStream::new_list(2);
        for row in &rows {
            list.append_raw(row, 1);
        }
        let list = list.out();
        let expected = replay_receipts(&list, &transactions, &|| true, |_, _| {
            panic!("unexpected hash lookup")
        })
        .unwrap();
        assert_eq!(expected, [(false, 17), (true, 43)]);
        for empty in [&[][..], &[0x80], &[0xc0]] {
            let mut index = 0;
            let receipts = replay_receipts(empty, &transactions, &|| true, |hash, _| {
                assert_eq!(
                    hash,
                    rustaxa_types::keccak256(&transactions[index]).as_bytes()
                );
                let row = rows[index].to_vec();
                index += 1;
                Ok(row)
            })
            .unwrap();
            assert_eq!(index, 2);
            assert_eq!(receipts, expected);
        }
    }

    #[test]
    fn replay_rejects_malformed_period_data_before_hash_lookup() {
        for row in [&[1][..], &[0xc2, 0xc1], &[0xc1, 0xc2], &[0xc0, 0x01]] {
            assert!(
                replay_receipts(row, &[vec![1]], &|| true, |_, _| panic!(
                    "unexpected hash lookup"
                ))
                .is_err()
            );
        }
    }
}
