//! Decode period counts and calculate DAG efficiency.

use super::*;

/// Computes DAG efficiency as `unique / total` in fixed-point percent units.
///
/// Returns `100.00%` when `total_dag_transaction_refs == 0`.
///
/// Errors when `unique_transactions > total_dag_transaction_refs`.
pub fn calculate_dag_efficiency(
    unique_transactions: usize,
    total_dag_transaction_refs: usize,
) -> Result<u16> {
    ensure!(
        unique_transactions <= total_dag_transaction_refs,
        "unique transactions ({unique_transactions}) exceed total DAG transaction references ({total_dag_transaction_refs})"
    );

    if total_dag_transaction_refs == 0 {
        return Ok(HUNDRED_PERCENT);
    }

    Ok((unique_transactions as u128 * u128::from(HUNDRED_PERCENT)
        / total_dag_transaction_refs as u128) as u16)
}

/// Counts period transactions and all DAG transaction references. The
/// period transaction list is assumed to contain unique entries.
pub fn decode_period_efficiency_counts(period_data_rlp: &[u8]) -> Result<PeriodEfficiencyCounts> {
    let period = Rlp::new(period_data_rlp);
    let pbft_block = period
        .at(PBFT_BLOCK_POS_IN_PERIOD_DATA)
        .context("SORTITION_PERIOD_DATA_PBFT_BLOCK")?;
    let pivot: H256 = pbft_block
        .val_at(PBFT_PIVOT_DAG_BLOCK_HASH_POS)
        .context("SORTITION_PERIOD_DATA_PIVOT")?;
    let transactions = period
        .at(TRANSACTIONS_POS_IN_PERIOD_DATA)
        .context("SORTITION_PERIOD_DATA_TRANSACTIONS")?;
    let unique_transactions = u64::try_from(transactions.item_count()?)
        .context("SORTITION_PERIOD_DATA_TRANSACTION_COUNT")?;

    let dag_blocks = period
        .at(DAG_BLOCKS_POS_IN_PERIOD_DATA)
        .context("SORTITION_PERIOD_DATA_DAG_BLOCKS")?;
    let total_dag_transaction_refs = if dag_blocks.is_empty() {
        0
    } else {
        let transaction_indexes = dag_blocks
            .at(FINALIZED_DAG_BUNDLE_TRANSACTION_INDEXES_POS)
            .context("SORTITION_PERIOD_DATA_DAG_INDEXES")?;
        let mut total = 0_u64;
        for block_indexes in transaction_indexes.iter() {
            total += u64::try_from(block_indexes.item_count()?)
                .context("SORTITION_PERIOD_DATA_DAG_INDEX_COUNT")?;
        }
        total
    };

    Ok(PeriodEfficiencyCounts {
        has_pivot: pivot != H256::zero(),
        unique_transactions,
        total_dag_transaction_refs,
    })
}
