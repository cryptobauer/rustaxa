//! Plans durable DAG finalization, sortition state, and successor publication.

use super::*;

/// Native finalization result returned to the retained event adapter.
#[derive(Debug)]
pub struct DagFinalizationReport {
    /// Number of hashes finalized by the transition.
    pub finalized_count: usize,
    /// Expired blocks to remove from the seen-block cache.
    pub expired_hashes: Vec<H256>,
}

/// Normalized finalization sortition request decoded from period data facts.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct DagTransactionSortitionFinalizationRequest {
    /// PBFT period of the just-finalized block.
    pub period: u64,
    /// Canonical pivot and transaction counts decoded from period data.
    pub efficiency_counts: PeriodEfficiencyCounts,
    /// Non-empty PBFT chain size, including the newly-finalized block.
    pub non_empty_pbft_chain_size: u64,
}

/// Sortition-locking commit request carrying the previewed transition.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DagTransactionSortitionFinalizationCommitRequest {
    /// Exact finalized-period facts used for the preceding preview.
    pub finalized_period: DagTransactionSortitionFinalizationRequest,
    /// Expected emitted change; exact mismatch rejects publication.
    pub expected_change: Option<SortitionParamsChange>,
}

/// Lock-coherent live sortition facts returned after a successful commit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DagTransactionSortitionFinalizationCommitResult {
    /// Change emitted and published for the finalized period, when any.
    pub change: Option<SortitionParamsChange>,
    /// Current live VRF upper threshold after publication.
    pub current_threshold_upper: u16,
    /// Number of retained parameter changes after publication.
    pub params_changes_count: u64,
}

pub(crate) struct OwnerDagSuccessor {
    prior_period: u64,
    prior_anchor: H256,
    prior_transaction_count: u64,
    pub(super) dag: crate::dag::DagManagerState,
    pub(super) transactions: crate::transaction::service::PreparedFinalizedTransactionUpdate,
    pub(super) gas_prices: Vec<U256>,
}

fn dag_efficiency_for_period(
    has_pivot: bool,
    unique_transactions: u64,
    total_dag_transaction_refs: u64,
) -> Result<Option<u16>> {
    if has_pivot {
        let unique_transactions = usize::try_from(unique_transactions)
            .context("unique transaction count does not fit usize")?;
        let total_dag_transaction_refs = usize::try_from(total_dag_transaction_refs)
            .context("total DAG transaction reference count does not fit usize")?;
        calculate_dag_efficiency(unique_transactions, total_dag_transaction_refs).map(Some)
    } else {
        Ok(None)
    }
}

impl DagTransactionService {
    /// Stages the next DAG, transaction state and their writes in the certified batch.
    #[allow(
        clippy::too_many_arguments,
        reason = "Preparation checks the owner state and applies the separate DAG and transaction effects."
    )]
    pub(crate) fn prepare_owner_dag_successor(
        &self,
        anchor: H256,
        period: u64,
        snapshot: &crate::pbft_execution_validation::PbftExecutionSnapshot,
        period_data_rlp: &[u8],
        retention_window: u64,
        nonces: Vec<TransactionServiceAccountNonceFact>,
        batch: &mut rustaxa_storage::StorageWriteBatch,
    ) -> Result<OwnerDagSuccessor> {
        let (dag, transaction) = self.lock_dag_and_transaction()?;
        let certified_blocks = snapshot.dag_blocks();
        let mut metadata = std::collections::BTreeMap::new();
        let mut order = Vec::with_capacity(certified_blocks.len());
        for entry in certified_blocks {
            let block = dag_manager_block_from_rlp(&entry.block_rlp)?;
            ensure!(
                block.hash == entry.hash,
                "PRODUCTION_CERTIFIED_DAG_HASH_MISMATCH"
            );
            ensure!(
                metadata
                    .insert(block.hash, (block.level, block.tips.len() as u64))
                    .is_none(),
                "PRODUCTION_CERTIFIED_DAG_DUPLICATE"
            );
            order.push(block.hash);
        }
        let anchor_level = if anchor.is_zero() {
            None
        } else {
            Some(
                metadata
                    .get(&anchor)
                    .context("PRODUCTION_CERTIFIED_DAG_ANCHOR_UNAVAILABLE")?
                    .0,
            )
        };
        let (next_dag, plan) =
            dag.prepare_finalized_order_state(anchor, period, &order, anchor_level)?;
        let facts = crate::transaction::service::finalized_status_facts_for_publication(
            period_data_rlp,
            Some(snapshot),
        )?;
        let finalized = facts.iter().map(|fact| fact.hash).collect::<Vec<_>>();
        let gas_prices = facts
            .iter()
            .map(|fact| {
                rlp::Rlp::new(&fact.tx_rlp)
                    .val_at::<U256>(1)
                    .map_err(anyhow::Error::from)
            })
            .collect::<Result<_>>()?;
        let cleanup = crate::dag::collect_finalization_cleanup_for_batch(
            &transaction.storage,
            &plan.counter_update_hashes,
            &plan.expired_hashes,
            &plan.remaining_hashes,
            &finalized,
            |hash| {
                metadata
                    .get(&hash)
                    .copied()
                    .context("PRODUCTION_CERTIFIED_DAG_METADATA_UNAVAILABLE")
            },
        )?;
        let counter_updates = cleanup
            .counter_updates
            .iter()
            .map(|update| (update.hash, update.level, update.tips_count))
            .collect::<Vec<_>>();
        transaction.storage.dag().append_finalization_cleanup(
            batch,
            &counter_updates,
            &cleanup.expired_hashes,
            &cleanup.remove_transaction_hashes,
        )?;
        let transactions = transaction.prepare_finalized_status(
            period,
            retention_window,
            nonces,
            facts,
            &cleanup.remove_transaction_hashes,
        )?;
        if let Some(count) = transactions.count_write {
            transaction.storage.batch_put_raw(
                batch,
                rustaxa_storage::Column::Status,
                &[rustaxa_storage::StatusField::TrxCount as u8],
                &count.to_le_bytes(),
            )?;
        }
        Ok(OwnerDagSuccessor {
            prior_period: plan.previous_period,
            prior_anchor: plan.previous_anchor,
            prior_transaction_count: transaction.sidecar.transaction_count(),
            dag: next_dag,
            transactions,
            gas_prices,
        })
    }

    pub(crate) fn install_owner_dag_successor(
        &self,
        update: OwnerDagSuccessor,
        sortition: Option<crate::sortition::SortitionParamsManager>,
        scope: &rustaxa_storage::application_control::ApplicationReadScope<'_>,
    ) -> Result<()> {
        let mut dag = self.lock_dag()?;
        let mut sortition_guard = self.lock_sortition()?;
        let mut transactions = self.lock_transaction()?;
        ensure!(
            scope.is_current()
                && dag.state.period() == update.prior_period
                && dag.state.anchor() == update.prior_anchor
                && transactions.sidecar.transaction_count() == update.prior_transaction_count,
            "PRODUCTION_DAG_SUCCESSOR_SOURCE_CHANGED"
        );
        if let Some(sortition) = sortition {
            *sortition_guard = sortition;
        }
        update.transactions.install(&mut transactions);
        transactions
            .gas_price_oracle
            .update_from_gas_prices(update.gas_prices);
        dag.state = update.dag;
        Ok(())
    }

    /// Commits DAG finalization and clears sibling transaction sidecars.
    ///
    /// DAG cleanup owns the complete durable batch. The transaction sibling is
    /// mutated only after that commit succeeds, while both locks remain held in
    /// DAG-then-transaction order. Only retained external event facts escape.
    pub fn apply_finalized_order(
        &self,
        new_anchor: H256,
        new_period: u64,
        finalized_order: Vec<H256>,
    ) -> Result<DagFinalizationReport> {
        let (mut dag, mut transaction) = self.lock_dag_and_transaction()?;
        let committed = dag.apply_finalized_order(new_anchor, new_period, finalized_order)?;
        remove_non_finalized_sidecars_after_dag_commit(
            &mut transaction,
            &committed.remove_transaction_hashes,
        );
        Ok(DagFinalizationReport {
            finalized_count: committed.finalized_count,
            expired_hashes: committed.expired_hashes,
        })
    }

    /// Previews one finalized PBFT period sortition transition without publishing.
    ///
    /// The preview is computed from period-data counts and returned as a typed
    /// optional change. Any malformed counts are rejected before locking or
    /// returning. PBFT manager serialization must keep the previewed sortition
    /// state stable until the matching commit.
    pub fn preview_finalized_period(
        &self,
        request: DagTransactionSortitionFinalizationRequest,
    ) -> Result<Option<SortitionParamsChange>> {
        let dag_efficiency = dag_efficiency_for_period(
            request.efficiency_counts.has_pivot,
            request.efficiency_counts.unique_transactions,
            request.efficiency_counts.total_dag_transaction_refs,
        )?;
        let sortition = self.lock_sortition()?;
        sortition.preview_finalized_period(
            request.period,
            dag_efficiency,
            request.non_empty_pbft_chain_size,
        )
    }

    pub(crate) fn prepare_owner_finalized_sortition(
        &self,
        request: DagTransactionSortitionFinalizationRequest,
    ) -> Result<(
        crate::sortition::SortitionParamsManager,
        Option<SortitionParamsChange>,
    )> {
        let efficiency = dag_efficiency_for_period(
            request.efficiency_counts.has_pivot,
            request.efficiency_counts.unique_transactions,
            request.efficiency_counts.total_dag_transaction_refs,
        )?;
        let mut next = self.lock_sortition()?.clone();
        let change = next.record_finalized_period(
            request.period,
            efficiency,
            request.non_empty_pbft_chain_size,
        )?;
        Ok((next, change))
    }

    /// Commits one finalized PBFT period sortition transition and publishes live state.
    ///
    /// The method acquires the sortition lock once, clones live state for
    /// validation, and publishes to live state only after matching the expected
    /// change. A mismatch leaves state untouched and returns
    /// `PBFT_FINALIZE_SORTITION_CHANGE_MISMATCH`. The PBFT finalization cursor
    /// must invoke a successful commit at most once: a no-change retry could
    /// otherwise advance hidden efficiency-window state while still producing
    /// `None`, matching the legacy preview/commit contract.
    pub fn commit_finalized_period_with_live_snapshot(
        &self,
        request: DagTransactionSortitionFinalizationCommitRequest,
    ) -> Result<DagTransactionSortitionFinalizationCommitResult> {
        let finalized_period = request.finalized_period;
        let dag_efficiency = dag_efficiency_for_period(
            finalized_period.efficiency_counts.has_pivot,
            finalized_period.efficiency_counts.unique_transactions,
            finalized_period
                .efficiency_counts
                .total_dag_transaction_refs,
        )?;
        let mut sortition = self.lock_sortition()?;
        let mut updated = sortition.clone();
        let actual = updated.record_finalized_period(
            finalized_period.period,
            dag_efficiency,
            finalized_period.non_empty_pbft_chain_size,
        )?;
        ensure!(
            actual == request.expected_change,
            "PBFT_FINALIZE_SORTITION_CHANGE_MISMATCH"
        );
        let params = updated.current_params();
        let params_changes_count = updated.params_changes().len() as u64;
        *sortition = updated;
        Ok(DagTransactionSortitionFinalizationCommitResult {
            change: actual,
            current_threshold_upper: params.vrf.threshold_upper,
            params_changes_count,
        })
    }
}
