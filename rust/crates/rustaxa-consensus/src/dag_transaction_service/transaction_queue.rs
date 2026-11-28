//! Reads native queue views and applies lifecycle, gas, and compatibility pack operations.

use super::*;

impl DagTransactionService {
    /// Returns the native declared, cached, or external-EVM gas-estimation decision.
    pub fn transaction_plan_gas_estimation(
        &self,
        request: TransactionServiceGasEstimationRequest,
    ) -> Result<TransactionServiceGasEstimationPlan> {
        self.transaction.plan_gas_estimation(request)
    }

    /// Returns the transaction owner's durable transaction count.
    pub fn transaction_count(&self) -> Result<u64> {
        self.transaction.transaction_count()
    }

    /// Returns whether native queue or sidecar state knows `hash`.
    pub fn transaction_is_known(&self, hash: [u8; 32]) -> Result<bool> {
        self.transaction.is_transaction_known(hash)
    }

    /// Returns the current non-finalized sidecar cardinality.
    pub fn transaction_non_finalized_size(&self) -> Result<usize> {
        self.transaction.non_finalized_size()
    }

    /// Returns queue-only transaction views in request order.
    pub fn transaction_queue_views(
        &self,
        requests: Vec<TransactionServiceTransactionViewRequest>,
    ) -> Result<Vec<TransactionServiceTransactionView>> {
        self.transaction.queue_transaction_views(requests)
    }

    /// Returns non-finalized sidecar views in request order.
    pub fn transaction_non_finalized_views(
        &self,
        requests: Vec<TransactionServiceTransactionViewRequest>,
    ) -> Result<Vec<TransactionServiceTransactionView>> {
        self.transaction.non_finalized_transaction_views(requests)
    }

    /// Returns bounded transaction views using native source precedence.
    pub fn transaction_views(
        &self,
        requests: Vec<TransactionServiceTransactionViewRequest>,
        max_count: u64,
    ) -> Result<TransactionServiceTransactionViewPlan> {
        self.transaction.transaction_views(requests, max_count)
    }

    /// Returns proposal-period transaction views with optional nonce facts.
    pub fn proposal_transaction_views(
        &self,
        proposal_period: u64,
        requests: Vec<TransactionServiceTransactionViewRequest>,
        account_nonce_facts: Vec<TransactionServiceAccountNonceFact>,
        max_count: u64,
    ) -> Result<TransactionServiceTransactionViewPlan> {
        self.transaction.proposal_transaction_views(
            proposal_period,
            requests,
            account_nonce_facts,
            max_count,
        )
    }

    /// Returns proposer transaction groups ordered by sender and nonce.
    pub fn transaction_queue_groups(&self) -> Result<Vec<Vec<TransactionQueueEntry>>> {
        self.transaction.queue_transaction_groups()
    }

    /// Returns the current proposable transaction count.
    pub fn transaction_queue_size(&self) -> Result<usize> {
        self.transaction.queue_size()
    }

    /// Returns current proposable accounts as owned native addresses.
    pub fn transaction_queue_proposable_accounts(&self) -> Result<Vec<H160>> {
        self.transaction.queue_proposable_accounts()
    }

    /// Returns whether the queue drop-observation window is active.
    pub fn transaction_queue_dropped(&self) -> Result<bool> {
        self.transaction.queue_transactions_dropped()
    }

    /// Returns whether non-proposable queue state reached its configured bound.
    pub fn transaction_queue_non_proposable_over_limit(&self) -> Result<bool> {
        self.transaction.queue_non_proposable_over_limit()
    }

    /// Returns the minimum gas price for inclusion under `limit`.
    pub fn transaction_queue_min_gas_price(&self, limit: u64) -> Result<[u8; 32]> {
        self.transaction
            .queue_min_gas_price_for_block_inclusion(limit)
    }

    /// Updates finalized gas-price facts inside the native transaction owner.
    pub fn transaction_update_gas_prices(&self, gas_prices: Vec<U256>) -> Result<()> {
        self.transaction.update_gas_prices(gas_prices)
    }

    /// Applies finalized status and periodic account purge in the native owner.
    pub fn transaction_update_finalized_status(
        &self,
        period: u64,
        retention_window: u64,
        account_nonce_facts: Vec<TransactionServiceAccountNonceFact>,
        facts: Vec<TransactionServiceFinalizedStatusFact>,
    ) -> Result<TransactionServiceFinalizedStatusReport> {
        self.transaction.update_finalized_status(
            period,
            retention_window,
            account_nonce_facts,
            facts,
        )
    }

    /// Applies finalized transaction status from canonical legacy `PeriodData`.
    ///
    /// The composed transaction owner decodes ordered canonical transaction
    /// facts, persists the status/count updates, mutates sidecars and queue
    /// state, and performs periodic account-nonce purge. Decode or mutation
    /// errors leave PBFT cursor advancement to the caller.
    pub fn transaction_update_finalized_status_from_period_data(
        &self,
        period: u64,
        retention_window: u64,
        account_nonce_facts: Vec<TransactionServiceAccountNonceFact>,
        period_data_rlp: &[u8],
    ) -> Result<TransactionServiceFinalizedStatusReport> {
        self.transaction.update_finalized_status_from_period_data(
            period,
            retention_window,
            account_nonce_facts,
            period_data_rlp,
        )
    }

    /// Starts one compatibility packing cursor and returns unlocked EVM requests.
    pub fn transaction_prepare_compatibility_pack(
        &self,
        request: TransactionServiceCompatibilityPackRequest,
    ) -> Result<TransactionServiceCompatibilityPackPrepared> {
        self.transaction.prepare_compatibility_pack(request)
    }

    /// Finalizes the active compatibility packing cursor.
    pub fn transaction_finalize_compatibility_pack(
        &self,
        estimates: Vec<TransactionServicePackEstimate>,
    ) -> Result<TransactionServiceCompatibilityPackFinalized> {
        self.transaction.finalize_compatibility_pack(estimates)
    }

    /// Aborts only an active compatibility packing cursor.
    pub fn transaction_abort_compatibility_pack(&self) -> Result<bool> {
        self.transaction.abort_compatibility_pack()
    }

    /// Stores one opaque external gas-estimation result.
    pub fn transaction_store_gas_estimation(
        &self,
        result: TransactionServiceGasEstimationResult,
    ) -> Result<bool> {
        self.transaction.store_gas_estimation(result)
    }

    /// Initializes recently-finalized sidecars in one native lock epoch.
    pub fn transaction_initialize_recently_finalized(
        &self,
        period: u64,
        payloads: Vec<TransactionServicePayload>,
    ) -> Result<()> {
        self.transaction
            .initialize_recently_finalized(period, payloads)
    }

    /// Removes selected non-finalized payloads durably before live publication.
    pub fn transaction_remove_non_finalized(&self, hashes: Vec<H256>) -> Result<u64> {
        self.transaction.remove_non_finalized(hashes)
    }

    /// Applies finalized-block expiry to native non-proposable queue state.
    pub fn transaction_queue_block_finalized(&self, block_number: u64) -> Result<Vec<H256>> {
        self.transaction.queue_block_finalized(block_number)
    }

    /// Filters finalized hashes entirely inside the native transaction owner.
    ///
    /// The root forwards owned indices/hashes and returns ordered native
    /// actions. Zero hashes or durable lookup failures propagate without a
    /// transaction guard escaping the call.
    pub fn transaction_filter_non_finalized(
        &self,
        requests: Vec<TransactionServiceFinalizedFilterRequest>,
    ) -> Result<crate::transaction_manager::FinalizedTransactionFilterPlan> {
        self.transaction.filter_non_finalized(requests)
    }

    /// Verifies finalized status with externally supplied sender nonce facts.
    ///
    /// The first recent-sidecar or nonce-gated durable hit is returned with its
    /// source tag. Empty/all-passing input returns the native none outcome;
    /// malformed hashes and storage failures propagate.
    pub fn transaction_verify_not_finalized(
        &self,
        facts: Vec<TransactionServiceVerifyNotFinalizedFact>,
    ) -> Result<TransactionServiceVerifyNotFinalizedOutcome> {
        self.transaction.verify_not_finalized(facts)
    }

    /// Restores non-finalized sidecars from native durable storage.
    ///
    /// The transaction owner removes stale finalized rows, validates every
    /// survivor envelope, and publishes live sidecar state atomically. The
    /// returned count is the number of recovered survivors; validation or
    /// storage errors leave prior live sidecar state intact.
    pub fn transaction_recover_non_finalized(&self) -> Result<u64> {
        self.transaction.recover_non_finalized()
    }

    pub(crate) fn transaction_recover_non_finalized_read_only(&self) -> Result<u64> {
        self.transaction.recover_non_finalized_read_only()
    }

    /// Persists and publishes one standalone DAG-block transaction set.
    ///
    /// The transaction sibling owns locking, durable batching, and post-commit
    /// publication. Facts are owned native values, so no guard or state
    /// reference crosses the application-root boundary.
    pub fn transaction_save_dag_transactions(
        &self,
        facts: Vec<crate::transaction_service::DagTransactionSaveInput>,
    ) -> Result<crate::transaction_service::DagTransactionSaveOutcome> {
        self.transaction.save_dag_transactions(facts)
    }
}
