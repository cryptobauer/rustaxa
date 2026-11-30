//! Database reports in the order used by the storage diagnostic tool.

use super::*;

mod chain;
mod indexes;
mod producers;
mod recovery;
mod sortition;
mod summary;

pub(super) fn report(storage: &Storage) -> Result<()> {
    let chain = chain::report(storage)?;
    let recovery = recovery::report(storage, chain.last_period, &chain.target_anchors)?;
    let all_nonfinalized: recovery::BlocksByHash<'_> = recovery
        .blocks_by_level
        .values()
        .flat_map(|blocks| blocks.iter().map(|(hash, block)| (*hash, block)))
        .collect();
    recovery::report_pivot(
        storage,
        chain.last_anchor,
        recovery.target_anchor,
        recovery.target_anchor_level,
        &recovery.blocks_by_level,
        &all_nonfinalized,
    )?;
    sortition::report(
        storage,
        recovery.target_anchor,
        recovery.target_anchor_level,
        &recovery.blocks_by_level,
        &all_nonfinalized,
    )?;
    let levels = indexes::report(
        storage,
        chain.last_period,
        chain.last_anchor,
        &chain.target_anchors,
        &recovery.blocks_by_level,
    )?;
    summary::report(storage, &chain, recovery.total_nonfinalized, &levels)?;
    producers::report(
        storage,
        recovery.target_anchor,
        recovery.target_anchor_level,
        &recovery.blocks_by_level,
        &all_nonfinalized,
    )
}
