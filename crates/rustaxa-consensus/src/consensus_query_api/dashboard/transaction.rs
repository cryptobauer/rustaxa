//! Page through regular and system transactions and bound the log data shown per receipt.

use super::*;
use rustaxa_storage::StoredTransactionLocation;
use rustaxa_types::transaction::LegacyTransactionEnvelope;

const TRANSACTIONS_POS_IN_PERIOD_DATA: usize = 3;
const MAX_LOG_TOPICS: usize = 4;
const MAX_LOG_DATA_BYTES: usize = 1024;

impl ConsensusQueryApi {
    pub(super) fn dashboard_execution(
        &self,
        period: u64,
        page: Page,
        published: u64,
    ) -> Result<DashboardDetail> {
        self.with_dashboard_period(period, published, |data, pbft, _| {
            let Some((hash, gas_used)) = self.dashboard_execution_header(period, &pbft)? else {
                return Ok(empty(DetailStatus::Unavailable));
            };
            let system_hashes = self
                .storage
                .transaction()
                .period_system_hashes_rlp(period)?;
            if system_hashes.len() > MAX_TRANSACTION_BYTES {
                return Ok(empty(DetailStatus::TooLarge));
            }
            let transactions = ExecutionTransactions::new(&data, &system_hashes)?;
            let (window, next_offset) = page_range(page, transactions.len());
            let mut items = Vec::with_capacity(window.len());
            for index in window {
                let (hash, system) = transactions.hash(index)?;
                let Some(location) = self.dashboard_transaction_location(hash)? else {
                    return Ok(empty(DetailStatus::Unavailable));
                };
                ensure!(
                    location
                        == StoredTransactionLocation {
                            period,
                            position: u32::try_from(index)?,
                            is_system: system,
                        },
                    "DASHBOARD_EXECUTION_TRANSACTION_LOCATION_MISMATCH"
                );
                items.push(json!({
                    "hash": hex_data(hash.as_bytes()),
                    "index": index.to_string(),
                    "system": system,
                }));
            }
            Ok((
                DetailStatus::Available,
                json!({
                    "period": period.to_string(),
                    "number": period.to_string(),
                    "hash": hex_data(hash.as_bytes()),
                    "gas_used": gas_used.to_string(),
                    "items": items,
                    "next_offset": next_offset,
                }),
            ))
        })
    }

    pub(super) fn dashboard_transaction(
        &self,
        hash: H256,
        page: Page,
        published: u64,
    ) -> Result<DashboardDetail> {
        let Some(location) = self.dashboard_transaction_location(hash)? else {
            return Ok(empty(if self.storage.transaction().exists(hash)? {
                DetailStatus::Pending
            } else {
                DetailStatus::Unknown
            }));
        };
        let StoredTransactionLocation {
            period,
            position,
            is_system,
        } = location;
        self.with_dashboard_period(period, published, |data, pbft, _| {
            let Some((block_hash, _)) = self.dashboard_execution_header(period, &pbft)? else {
                return Ok(empty(DetailStatus::Unavailable));
            };
            let index = position as usize;
            let transaction = if is_system {
                let system_hashes = self
                    .storage
                    .transaction()
                    .period_system_hashes_rlp(period)?;
                if system_hashes.len() > MAX_TRANSACTION_BYTES {
                    return Ok(empty(DetailStatus::TooLarge));
                }
                let transactions = ExecutionTransactions::new(&data, &system_hashes)?;
                ensure!(
                    transactions.system_hash(index)? == hash,
                    "DASHBOARD_SYSTEM_TRANSACTION_INDEX_MISMATCH"
                );
                let Some(bytes) = self.storage.transaction().system_rlp(hash)? else {
                    return Ok(empty(DetailStatus::Unavailable));
                };
                if bytes.len() > MAX_TRANSACTION_BYTES {
                    return Ok(empty(DetailStatus::TooLarge));
                }
                LegacyTransactionEnvelope::decode_system(&bytes)?
            } else {
                let regular = data.at(TRANSACTIONS_POS_IN_PERIOD_DATA)?;
                let bytes = regular.at(index)?.as_raw();
                if bytes.len() > MAX_TRANSACTION_BYTES {
                    return Ok(empty(DetailStatus::TooLarge));
                }
                LegacyTransactionEnvelope::decode(bytes)?
            };
            ensure!(
                transaction.hash == hash,
                "DASHBOARD_TRANSACTION_HASH_MISMATCH"
            );

            // Use the same positional receipt as public RPC. Imported history
            // can lack the period row while retaining a receipt by hash.
            let rows = self.storage.period().receipt(period)?;
            if rows.len() > MAX_RECEIPT_BYTES {
                return Ok(empty(DetailStatus::TooLarge));
            }
            let rows = Rlp::new(&rows);
            if !rows.is_null() && !rows.is_empty() {
                match rows.at(index) {
                    Ok(receipt) => {
                        return project_transaction(
                            transaction,
                            &receipt,
                            page,
                            location,
                            block_hash,
                        );
                    }
                    Err(rlp::DecoderError::RlpIsTooShort) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            let Some(receipt) = self.storage.final_chain().receipt_by_trx_hash(hash)? else {
                return Ok(empty(DetailStatus::Unavailable));
            };
            if receipt.len() > MAX_RECEIPT_BYTES {
                return Ok(empty(DetailStatus::TooLarge));
            }
            project_transaction(transaction, &Rlp::new(&receipt), page, location, block_hash)
        })
    }

    fn dashboard_transaction_location(
        &self,
        hash: H256,
    ) -> Result<Option<StoredTransactionLocation>> {
        self.storage
            .transaction()
            .location_rlp(hash)?
            .map(|bytes| StoredTransactionLocation::decode(&bytes).map_err(Into::into))
            .transpose()
    }
}

struct ExecutionTransactions<'a> {
    regular: Rlp<'a>,
    system: Rlp<'a>,
    regular_count: usize,
    system_count: usize,
}

impl<'a> ExecutionTransactions<'a> {
    fn new(data: &Rlp<'a>, system_hashes: &'a [u8]) -> Result<Self> {
        let regular = data.at(TRANSACTIONS_POS_IN_PERIOD_DATA)?;
        let system = Rlp::new(system_hashes);
        let regular_count = list_item_count(&regular)?;
        let system_count = if system_hashes.is_empty() {
            0
        } else {
            list_item_count(&system)?
        };
        Ok(Self {
            regular,
            system,
            regular_count,
            system_count,
        })
    }

    fn len(&self) -> usize {
        self.regular_count + self.system_count
    }

    fn hash(&self, index: usize) -> Result<(H256, bool)> {
        if index < self.regular_count {
            Ok((keccak256(self.regular_bytes(index)?), false))
        } else {
            Ok((self.system_hash(index)?, true))
        }
    }

    fn regular_bytes(&self, index: usize) -> Result<&'a [u8]> {
        ensure!(
            index < self.regular_count,
            "DASHBOARD_REGULAR_TRANSACTION_INDEX"
        );
        Ok(self.regular.at(index)?.as_raw())
    }

    fn system_hash(&self, index: usize) -> Result<H256> {
        let position = index
            .checked_sub(self.regular_count)
            .context("DASHBOARD_SYSTEM_TRANSACTION_INDEX")?;
        ensure!(
            position < self.system_count,
            "DASHBOARD_SYSTEM_TRANSACTION_INDEX"
        );
        Ok(self.system.val_at(position)?)
    }
}

fn project_transaction(
    transaction: LegacyTransactionEnvelope,
    receipt: &Rlp<'_>,
    page: Page,
    location: StoredTransactionLocation,
    block_hash: H256,
) -> Result<DashboardDetail> {
    ensure!(list_item_count(receipt)? == 5, "DASHBOARD_RECEIPT_SHAPE");
    let logs = receipt.at(3)?;
    let log_count = list_item_count(&logs)?;
    let (window, next_offset) = page_range(page, log_count);
    let items = window
        .map(|index| log_details(&logs.at(index)?, index))
        .collect::<Result<Vec<_>>>()?;
    let contract = receipt.at(4)?;
    let contract_address = if contract.is_empty() {
        None
    } else {
        Some(hex_data(contract.as_val::<H160>()?.as_bytes()))
    };
    let status = receipt.val_at::<u8>(0)?;
    ensure!(status <= 1, "DASHBOARD_RECEIPT_STATUS");
    let selector = transaction
        .receiver
        .and(transaction.data.get(..4))
        .map(hex_data);
    Ok((
        DetailStatus::Available,
        json!({
            "hash": hex_data(transaction.hash.as_bytes()),
            "period": location.period.to_string(),
            "block_hash": hex_data(block_hash.as_bytes()),
            "index": location.position.to_string(),
            "system": location.is_system,
            "from": transaction.sender.map(|sender| hex_data(sender.as_bytes())),
            "to": transaction.receiver.map(|receiver| hex_data(receiver.as_bytes())),
            "value_wei": transaction.value.to_string(),
            "selector": selector,
            "success": status == 1,
            "gas_used": receipt.val_at::<u64>(1)?.to_string(),
            "contract_address": contract_address,
            "items": items,
            "next_offset": next_offset,
        }),
    ))
}

fn log_details(log: &Rlp<'_>, index: usize) -> Result<Value> {
    ensure!(list_item_count(log)? == 3, "DASHBOARD_LOG_SHAPE");
    let address = log.val_at::<H160>(0)?;
    let topics = log.at(1)?;
    let topic_count = list_item_count(&topics)?;
    ensure!(topic_count <= MAX_LOG_TOPICS, "DASHBOARD_LOG_TOPIC_COUNT");
    let topics = (0..topic_count)
        .map(|index| Ok(hex_data(topics.val_at::<H256>(index)?.as_bytes())))
        .collect::<Result<Vec<_>>>()?;
    let data = log.at(2)?;
    ensure!(data.is_data(), "DASHBOARD_LOG_DATA_SHAPE");
    let data = data.data()?;
    let displayed_bytes = data.len().min(MAX_LOG_DATA_BYTES);
    Ok(json!({
        "index": index.to_string(),
        "address": hex_data(address.as_bytes()),
        "topics": topics,
        "data": hex_data(&data[..displayed_bytes]),
        "omitted_data_bytes": data.len() - displayed_bytes,
    }))
}
