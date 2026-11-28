//! Reads transaction queue views and applies finalization and recovery operations.

use super::*;

impl DagTransactionService {
    /// Returns the transaction owner's durable transaction count.
    pub fn transaction_count(&self) -> Result<u64> {
        self.transaction.transaction_count()
    }

    /// Returns whether native queue or sidecar state knows `hash`.
    pub fn transaction_is_known(&self, hash: [u8; 32]) -> Result<bool> {
        self.transaction.is_transaction_known(hash)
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

    /// Returns the current proposable transaction count.
    pub fn transaction_queue_size(&self) -> Result<usize> {
        self.transaction.queue_size()
    }

    /// Returns current proposable accounts as owned native addresses.
    pub fn transaction_queue_proposable_accounts(&self) -> Result<Vec<H160>> {
        self.transaction.queue_proposable_accounts()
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

    /// Initializes recently-finalized sidecars in one native lock epoch.
    pub fn transaction_initialize_recently_finalized(
        &self,
        period: u64,
        payloads: Vec<TransactionServicePayload>,
    ) -> Result<()> {
        self.transaction
            .initialize_recently_finalized(period, payloads)
    }

    /// Filters finalized hashes entirely inside the native transaction owner.
    ///
    /// The root forwards owned indices/hashes and returns ordered native
    /// actions. Zero hashes or durable lookup failures propagate without a
    /// transaction guard escaping the call.
    pub fn transaction_filter_non_finalized(
        &self,
        requests: Vec<TransactionServiceFinalizedFilterRequest>,
    ) -> Result<crate::transaction::manager::FinalizedTransactionFilterPlan> {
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

    pub(crate) fn transaction_recover_non_finalized_read_only(&self) -> Result<u64> {
        self.transaction.recover_non_finalized_read_only()
    }
}
