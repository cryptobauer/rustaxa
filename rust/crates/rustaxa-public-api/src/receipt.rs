//! Decodes finalized transaction receipts for the public wire services.

use anyhow::{ensure, Result};
use ethereum_types::{H160, H256};
use rlp::Rlp;
use rustaxa_types::codec::rlp::list_item_count;

/// A finalized transaction result decoded from the legacy receipt RLP.
pub(crate) struct Receipt {
    pub status: u8,
    pub gas_used: u64,
    pub cumulative_gas_used: u64,
    pub logs: Vec<LogEntry>,
    pub created_contract: Option<[u8; 20]>,
}

/// A receipt log with its topics and unindexed data in canonical order.
pub(crate) struct LogEntry {
    pub address: [u8; 20],
    pub topics: Vec<[u8; 32]>,
    pub data: Vec<u8>,
}

/// Returns a receipt or an error for malformed receipt or log fields.
pub(crate) fn decode_receipt(raw: &[u8]) -> Result<Receipt> {
    let receipt = Rlp::new(raw);
    ensure!(
        list_item_count(&receipt)? == 5,
        "Invalid transaction receipt field count"
    );
    let log_list = receipt.at(3)?;
    let mut logs = Vec::with_capacity(list_item_count(&log_list)?);
    for log in log_list.iter() {
        ensure!(
            list_item_count(&log)? == 3,
            "Invalid transaction log field count"
        );
        let address = log.val_at::<H160>(0)?.0;
        let topics = log.at(1)?;
        let topics = (0..list_item_count(&topics)?)
            .map(|index| topics.val_at::<H256>(index).map(|hash| hash.0))
            .collect::<Result<Vec<_>, _>>()?;
        logs.push(LogEntry {
            address,
            topics,
            data: log.val_at(2)?,
        });
    }
    let address = receipt.at(4)?;
    // Legacy optional fields accept both empty data and an empty list.
    let created_contract = if address.is_empty() {
        None
    } else {
        ensure!(address.is_data(), "Invalid created contract address");
        Some(address.data()?.try_into()?)
    };
    Ok(Receipt {
        status: receipt.val_at(0)?,
        gas_used: receipt.val_at(1)?,
        cumulative_gas_used: receipt.val_at(2)?,
        logs,
        created_contract,
    })
}
