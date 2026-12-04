//! Bounded projections for the local dashboard.

use super::*;
use anyhow::ensure;
use num_bigint::{BigInt, BigUint};
use rustaxa_types::codec::rlp::list_item_count;
use rustaxa_types::dashboard::{DetailRequest, DetailStatus, Page};
use serde_json::{Value, json};
use std::ops::Range;

mod dag;
mod period;
mod transaction;

const MAX_PERIOD_BYTES: usize = 32 * 1024 * 1024;
const MAX_DAG_PAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_RECEIPT_BYTES: usize = 16 * 1024 * 1024;
const MAX_TRANSACTION_BYTES: usize = 4 * 1024 * 1024;

pub(crate) type DashboardDetail = (DetailStatus, Value);

pub(crate) enum BalanceSide {
    Present(BigUint),
    Absent,
    Unavailable,
}

impl BalanceSide {
    fn balance(&self) -> Option<BigInt> {
        match self {
            Self::Present(balance) => Some(BigInt::from(balance.clone())),
            Self::Absent => Some(BigInt::from(0)),
            Self::Unavailable => None,
        }
    }

    fn detail(&self) -> Value {
        match self {
            Self::Present(balance) => {
                json!({"status": "present", "balance_wei": balance.to_string()})
            }
            Self::Absent => json!({"status": "absent", "balance_wei": "0"}),
            Self::Unavailable => json!({"status": "unavailable"}),
        }
    }
}

pub(crate) fn balance_details(
    period: u64,
    address: [u8; 20],
    before: BalanceSide,
    after: BalanceSide,
) -> DashboardDetail {
    let status = match after {
        BalanceSide::Present(_) | BalanceSide::Absent => DetailStatus::Available,
        BalanceSide::Unavailable => DetailStatus::Unavailable,
    };
    let net_change = before
        .balance()
        .zip(after.balance())
        .map(|(before, after)| (after - before).to_string());
    (
        status,
        json!({
            "address": hex_data(&address),
            "period": period.to_string(),
            "previous_period": period.checked_sub(1).map(|period| period.to_string()),
            "before": before.detail(),
            "after": after.detail(),
            "net_change_wei": net_change,
        }),
    )
}

impl ConsensusQueryApi {
    pub(crate) fn dashboard_detail(
        &self,
        request: DetailRequest,
        published: u64,
    ) -> Result<DashboardDetail> {
        match request {
            DetailRequest::Dag { hash, page } => {
                validate_page(page)?;
                self.dashboard_dag(H256(hash), page, published)
            }
            DetailRequest::Transaction { hash, page } => {
                validate_page(page)?;
                self.dashboard_transaction(H256(hash), page, published)
            }
            DetailRequest::Period { period, target } => {
                self.dashboard_period(period, target.map(H256), published)
            }
            DetailRequest::PeriodDag { period, page } => {
                validate_page(page)?;
                self.dashboard_period_dag(period, page, published)
            }
            DetailRequest::Execution { period, page } => {
                validate_page(page)?;
                self.dashboard_execution(period, page, published)
            }
            DetailRequest::Certificate { period, page } => {
                validate_page(page)?;
                self.dashboard_certificate(period, page, published)
            }
            DetailRequest::Balance { .. } => {
                anyhow::bail!("DASHBOARD_BALANCE_REQUIRES_STATE_OWNER")
            }
        }
    }
}

fn validate_page(page: Page) -> Result<()> {
    ensure!(page.is_valid(), "DASHBOARD_INVALID_PAGE");
    Ok(())
}

fn page_range(page: Page, count: usize) -> (Range<usize>, Option<usize>) {
    let start = page.offset.min(count);
    let end = (start + page.limit).min(count);
    (start..end, (end < count).then_some(end))
}

fn empty(status: DetailStatus) -> DashboardDetail {
    (status, Value::Null)
}

fn hex_data(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(2 + bytes.len() * 2);
    output.push_str("0x");
    for &byte in bytes {
        output.push(char::from(HEX[usize::from(byte >> 4)]));
        output.push(char::from(HEX[usize::from(byte & 15)]));
    }
    output
}

#[cfg(test)]
mod tests;
