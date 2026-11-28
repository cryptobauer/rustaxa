//! Provides synchronized application operations over transaction state.

use super::*;

impl TransactionService {
    /// Restores and publishes the complete transaction runtime.
    ///
    /// The durable transaction count and any enabled finalized-block gas-price
    /// history are restored before the mutex-owning service is constructed.
    /// Missing count metadata retains storage's canonical zero behavior.
    /// Light/full-node missing-history behavior is delegated unchanged to the
    /// gas oracle. Any validation, storage, or decode error publishes no owner.
    pub fn restore(storage: Arc<Storage>, config: TransactionServiceConfig) -> Result<Self> {
        Ok(Self {
            state: Mutex::new(TransactionServiceState::restore(storage, config)?),
        })
    }

    /// Locks the complete transaction serialization domain.
    ///
    /// The returned guard exposes native state only to short-lived Rust
    /// adapters. A poisoned lock returns the stable transaction-lock identifier.
    pub fn lock(&self) -> Result<TransactionServiceGuard<'_>> {
        Ok(TransactionServiceGuard(self.state.lock().map_err(
            |_| anyhow!(DAG_TRANSACTION_SERVICE_TRANSACTION_LOCK_POISONED),
        )?))
    }

    /// Returns the queue-aware gas-price bid from one native lock epoch.
    ///
    /// The returned value is an owned big-endian scalar. A poisoned transaction
    /// lock returns the stable native lock error and no state reference escapes.
    pub fn gas_price_bid(&self) -> Result<[u8; 32]> {
        Ok(self.lock()?.gas_price_bid())
    }

    /// Plans one gas-estimation request under the native transaction lock.
    ///
    /// The returned enum makes the declared, cached, and external-EVM paths
    /// mutually exclusive. The lock is released before the caller executes EVM
    /// work, and no cache reference escapes.
    pub fn plan_gas_estimation(
        &self,
        request: TransactionServiceGasEstimationRequest,
    ) -> Result<TransactionServiceGasEstimationPlan> {
        self.lock()?.plan_gas_estimation(request)
    }

    /// Returns the durable transaction count from one native lock epoch.
    pub fn transaction_count(&self) -> Result<u64> {
        Ok(self.lock()?.transaction_count())
    }

    /// Persists and publishes transactions accepted from one DAG block.
    ///
    /// Filtering, finalized-storage lookup, transaction-count authority, the
    /// durable write batch, and live queue/sidecar publication execute under
    /// one native transaction lock. Live state is prevalidated on clones and
    /// is published only after a successful storage commit. Empty or fully
    /// filtered input performs no write. Any planning, validation, storage, or
    /// lock error leaves live state unpublished.
    pub fn save_dag_transactions(
        &self,
        facts: Vec<DagTransactionSaveInput>,
    ) -> Result<DagTransactionSaveOutcome> {
        self.save_dag_transactions_with_committer(facts, |storage, batch| {
            storage.commit_write_batch_with_sync(batch, false)
        })
    }

    pub(super) fn save_dag_transactions_with_committer(
        &self,
        facts: Vec<DagTransactionSaveInput>,
        commit: impl FnOnce(&Storage, StorageWriteBatch) -> Result<()>,
    ) -> Result<DagTransactionSaveOutcome> {
        let mut runtime = self.lock()?;
        let prepared = prepare_dag_transactions(&runtime, facts)?;
        let publication = prepare_dag_transaction_publication(&runtime, &prepared)?;
        if !prepared.accepted_payloads.is_empty() {
            let mut batch = runtime.storage.create_write_batch();
            append_prepared_dag_transactions(&runtime.storage, &mut batch, &prepared)?;
            commit(&runtime.storage, batch).context("TM_DAG_TX_BATCH_COMMIT")?;
        }
        Ok(publish_dag_transactions(&mut runtime, publication))
    }

    /// Returns whether the queue or sidecar knows `hash`.
    ///
    /// Queue-known and sidecar membership are evaluated while holding the same
    /// transaction lock. Sidecar validation failures are returned unchanged.
    pub fn is_transaction_known(&self, hash: [u8; 32]) -> Result<bool> {
        self.lock()?.is_transaction_known(hash)
    }

    /// Returns the current non-finalized sidecar cardinality.
    pub fn non_finalized_size(&self) -> Result<usize> {
        Ok(self.lock()?.non_finalized_size())
    }

    /// Returns queue-only transaction views in request order.
    ///
    /// Missing entries are explicit empty views. All payloads are owned before
    /// the native lock is released.
    pub fn queue_transaction_views(
        &self,
        requests: Vec<TransactionServiceTransactionViewRequest>,
    ) -> Result<Vec<TransactionServiceTransactionView>> {
        Ok(self.lock()?.queue_transaction_views(requests))
    }

    /// Returns non-finalized sidecar transaction views in request order.
    pub fn non_finalized_transaction_views(
        &self,
        requests: Vec<TransactionServiceTransactionViewRequest>,
    ) -> Result<Vec<TransactionServiceTransactionView>> {
        self.lock()?.non_finalized_transaction_views(requests)
    }

    /// Returns bounded transaction views using queue, sidecar, then storage precedence.
    ///
    /// Storage access remains inside the transaction lock so the returned owned
    /// views describe one serialization epoch.
    pub fn transaction_views(
        &self,
        requests: Vec<TransactionServiceTransactionViewRequest>,
        max_count: u64,
    ) -> Result<TransactionServiceTransactionViewPlan> {
        self.lock()?.lookup_transaction_views(requests, max_count)
    }

    /// Returns proposal-period views with permissive optional account-nonce facts.
    ///
    /// Missing nonce facts preserve the public compatibility lookup semantics;
    /// this method deliberately does not use the verifier's fact-required path.
    pub fn proposal_transaction_views(
        &self,
        proposal_period: u64,
        requests: Vec<TransactionServiceTransactionViewRequest>,
        account_nonce_facts: Vec<TransactionServiceAccountNonceFact>,
        max_count: u64,
    ) -> Result<TransactionServiceTransactionViewPlan> {
        self.lock()?
            .lookup_proposal_transaction_views_with_account_nonce_facts(
                proposal_period,
                requests,
                account_nonce_facts,
                max_count,
            )
    }

    /// Returns proposer transaction groups ordered by sender and nonce.
    pub fn queue_transaction_groups(&self) -> Result<Vec<Vec<TransactionQueueEntry>>> {
        Ok(self.lock()?.queue_transaction_groups())
    }

    /// Returns the current proposable transaction count.
    pub fn queue_size(&self) -> Result<usize> {
        Ok(self.lock()?.queue_size())
    }

    /// Returns the current ordered proposable-account set.
    pub fn queue_proposable_accounts(&self) -> Result<Vec<H160>> {
        Ok(self.lock()?.queue_proposable_accounts())
    }

    /// Returns whether the queue drop-observation window remains active.
    pub fn queue_transactions_dropped(&self) -> Result<bool> {
        Ok(self.lock()?.queue_transactions_dropped())
    }

    /// Returns whether non-proposable queue state reached its configured bound.
    pub fn queue_non_proposable_over_limit(&self) -> Result<bool> {
        Ok(self.lock()?.queue_non_proposable_over_limit())
    }

    /// Returns the minimum big-endian gas price for inclusion under `limit`.
    pub fn queue_min_gas_price_for_block_inclusion(&self, limit: u64) -> Result<[u8; 32]> {
        Ok(self.lock()?.queue_min_gas_price_for_block_inclusion(limit))
    }

    /// Updates finalized-block gas-price history in one native lock epoch.
    ///
    /// Empty input and pool-mode owners retain the gas oracle's no-op
    /// semantics. No state reference escapes the operation.
    pub fn update_gas_prices(&self, gas_prices: Vec<U256>) -> Result<()> {
        self.lock()?.update_gas_prices(gas_prices);
        Ok(())
    }

    /// Starts the compatibility transaction pack under native lock ownership.
    ///
    /// Candidate selection, cache reads, payload validation, demotions, and
    /// cursor publication are atomic with respect to transaction state. The
    /// returned owned requests cross the unlocked external-EVM interval.
    pub fn prepare_compatibility_pack(
        &self,
        request: TransactionServiceCompatibilityPackRequest,
    ) -> Result<TransactionServiceCompatibilityPackPrepared> {
        self.lock()?.prepare_proposer_pack_for_owner(
            TransactionPackingOwner::Compatibility,
            request.weight_limit,
            request.min_transaction_gas,
            request.proposal_period,
            request.estimate_gas_limit,
            request.last_block_number,
            request.total_shards,
            request.node_shard,
            request.shard_period_interval,
        )
    }

    /// Finalizes the active compatibility pack from ordered external estimates.
    ///
    /// Owner, count, and hash mismatches retain the matching cursor without
    /// publishing queue or cache state.
    pub fn finalize_compatibility_pack(
        &self,
        estimates: Vec<TransactionServicePackEstimate>,
    ) -> Result<TransactionServiceCompatibilityPackFinalized> {
        self.lock()?.finalize_proposer_pack_for_owner(
            TransactionPackingOwner::Compatibility,
            estimates
                .into_iter()
                .map(|estimate| TransactionPackingEstimate {
                    hash: estimate.hash,
                    gas_used: estimate.gas_used,
                    last_block_number: estimate.last_block_number,
                    result_rlp: estimate.result_rlp,
                })
                .collect(),
        )
    }

    /// Aborts only an active compatibility-owned packing cursor.
    pub fn abort_compatibility_pack(&self) -> Result<bool> {
        self.lock()?
            .abort_proposer_pack(TransactionPackingOwner::Compatibility)
    }

    /// Stores one opaque external EVM result in the native estimation cache.
    pub fn store_gas_estimation(
        &self,
        result: TransactionServiceGasEstimationResult,
    ) -> Result<bool> {
        self.lock()?.store_gas_estimation(result)
    }

    /// Inserts canonical payloads and moves them to recently-finalized state.
    ///
    /// All payload mutations occur while the transaction owner is locked;
    /// malformed sidecar state returns without exposing a guard.
    pub fn initialize_recently_finalized(
        &self,
        period: u64,
        payloads: Vec<TransactionServicePayload>,
    ) -> Result<()> {
        self.lock()?.initialize_recently_finalized(period, payloads)
    }

    /// Removes selected non-finalized payloads durably before live publication.
    ///
    /// Zero hashes fail before storage mutation. Storage failure leaves the
    /// native sidecar unchanged.
    pub fn remove_non_finalized(&self, hashes: Vec<H256>) -> Result<u64> {
        self.lock()?.remove_non_finalized(hashes)
    }

    /// Applies finalized-block expiry to non-proposable queue state.
    pub fn queue_block_finalized(&self, block_number: u64) -> Result<Vec<H256>> {
        Ok(self.lock()?.queue_block_finalized(block_number))
    }

    /// Filters finalized hashes using sidecar and durable state in one lock epoch.
    ///
    /// Input order and caller indices are preserved for every non-finalized
    /// action. Recent-sidecar hits precede storage checks; zero hashes or
    /// storage failures return an error without exposing a state guard.
    pub fn filter_non_finalized(
        &self,
        requests: Vec<TransactionServiceFinalizedFilterRequest>,
    ) -> Result<FinalizedTransactionFilterPlan> {
        self.lock()?.filter_non_finalized(requests)
    }

    /// Returns the first finalized transaction using supplied FinalChain nonce facts.
    ///
    /// Verification short-circuits in input order. Recent-sidecar hits do not
    /// consult storage, and durable lookup occurs only when the supplied sender
    /// nonce covers the transaction nonce. Zero hashes and storage failures
    /// return an error.
    pub fn verify_not_finalized(
        &self,
        facts: Vec<TransactionServiceVerifyNotFinalizedFact>,
    ) -> Result<TransactionServiceVerifyNotFinalizedOutcome> {
        self.lock()?.verify_not_finalized(facts)
    }

    /// Rebuilds live non-finalized sidecars from durable native storage.
    ///
    /// Stale finalized rows are removed by the storage loader before survivor
    /// envelopes are decoded, cost-checked, and hash/sender-validated. All
    /// survivors publish atomically from a cloned sidecar; validation failure
    /// preserves the prior live sidecar and returns a stable contextual error.
    pub fn recover_non_finalized(&self) -> Result<u64> {
        self.lock()?.recover_non_finalized()
    }

    /// Restores pending payloads without a database cleanup write.
    pub(crate) fn recover_non_finalized_read_only(&self) -> Result<u64> {
        self.lock()?.recover_non_finalized_read_only()
    }

    /// Executes one validated admission under the native transaction lock.
    ///
    /// The caller supplies only decoded envelope and retained FinalChain facts.
    /// Rust validates carrier identity, plans queue eligibility, mutates the
    /// queue, and selects the public status and shell-event fact atomically.
    pub fn execute_admission(
        &self,
        fact: TransactionServiceValidatedAdmissionFact,
        final_chain_fact: TransactionServiceFinalChainAdmissionFact,
        entry: TransactionQueueEntry,
    ) -> Result<TransactionServiceAdmissionReport> {
        self.lock()?
            .execute_admission(fact, final_chain_fact, entry)
    }

    /// Executes public known-fast-path, verification, and admission behavior.
    ///
    /// Known state is checked before verification to preserve legacy error
    /// precedence. Verification rejection does not mutate the queue. All
    /// returned data is owned before the native transaction lock is released.
    pub fn execute_public_admission(
        &self,
        verify_fact: TransactionManagerVerifyTransactionFact,
        admission_fact: TransactionServiceValidatedAdmissionFact,
        final_chain_fact: TransactionServiceFinalChainAdmissionFact,
        entry: TransactionQueueEntry,
    ) -> Result<TransactionServicePublicAdmissionReport> {
        self.lock()?
            .execute_public_admission(verify_fact, admission_fact, final_chain_fact, entry)
    }

    /// Persists and publishes finalized transaction status plus periodic queue purge.
    ///
    /// Count persistence precedes all live publication. The complete status
    /// transition and account-nonce purge occur under one native transaction
    /// lock, and the returned owned hashes are logging/effect facts only.
    pub fn update_finalized_status(
        &self,
        period: u64,
        retention_window: u64,
        account_nonce_facts: Vec<TransactionServiceAccountNonceFact>,
        facts: Vec<TransactionServiceFinalizedStatusFact>,
    ) -> Result<TransactionServiceFinalizedStatusReport> {
        self.lock()?
            .update_finalized_status(period, retention_window, account_nonce_facts, facts)
    }

    /// Applies finalized status directly from canonical legacy `PeriodData`.
    ///
    /// Canonical transaction facts are decoded before acquiring the native
    /// transaction lock. The mutation then uses the same storage-first,
    /// sidecar, queue, account-purge, and count semantics as
    /// [`Self::update_finalized_status`].
    pub fn update_finalized_status_from_period_data(
        &self,
        period: u64,
        retention_window: u64,
        account_nonce_facts: Vec<TransactionServiceAccountNonceFact>,
        period_data_rlp: &[u8],
    ) -> Result<TransactionServiceFinalizedStatusReport> {
        let facts = finalized_status_facts_from_period_data(period_data_rlp)?;
        self.update_finalized_status(period, retention_window, account_nonce_facts, facts)
    }
}
