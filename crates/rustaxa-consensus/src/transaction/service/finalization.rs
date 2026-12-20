//! Plans storage-first finalized status changes and decodes canonical transaction facts.

use super::*;

/// Canonical payload fact for finalized-status publication.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionServiceFinalizedStatusFact {
    /// Caller-owned position used to preserve payload/action identity.
    pub input_index: u64,
    /// Canonical transaction hash.
    pub hash: H256,
    /// Canonical transaction RLP retained in the recently-finalized sidecar.
    pub tx_rlp: Vec<u8>,
}

/// Native effects produced after finalized-status persistence and publication.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionServiceFinalizedStatusReport {
    /// Hashes removed from the non-finalized sidecar.
    pub removed_non_finalized: Vec<H256>,
    /// Hashes erased directly from the live queue.
    pub queue_erased: Vec<H256>,
    /// Hashes purged because their account nonce finalized.
    pub finalized_account_purged: Vec<H256>,
    /// Number of accepted finalized payloads.
    pub accepted_count: u64,
}

/// Decodes canonical finalized transaction facts from one legacy `PeriodData` payload.
///
/// The transaction list is read from the canonical period-data position and
/// each raw transaction item is inspected with the shared legacy envelope
/// decoder. Outputs preserve input order and canonical bytes while deriving
/// hashes natively. Malformed period data or transaction RLP returns an error
/// before transaction state is locked or mutated.
pub fn finalized_status_facts_from_period_data(
    period_data_rlp: &[u8],
) -> Result<Vec<TransactionServiceFinalizedStatusFact>> {
    finalized_status_facts_for_publication(period_data_rlp, None)
}

pub(crate) fn finalized_status_facts_for_publication(
    period_data_rlp: &[u8],
    checked: Option<&crate::pbft_execution_validation::PbftExecutionSnapshot>,
) -> Result<Vec<TransactionServiceFinalizedStatusFact>> {
    let period_data = Rlp::new(period_data_rlp);
    let transactions = period_data
        .at(TRANSACTIONS_POS_IN_PERIOD_DATA)
        .context("TM_FINALIZED_STATUS_PERIOD_DATA_TRANSACTIONS")?;
    finalized_status_facts_from_rlp_list(transactions, checked)
}

/// Decodes canonical finalized transaction facts from one RLP transaction list.
///
/// Supply the transaction list alone when the full period data is unavailable.
/// Malformed transaction RLP fails before any state change.
pub fn finalized_status_facts_from_transaction_list_rlp(
    transaction_list_rlp: &[u8],
) -> Result<Vec<TransactionServiceFinalizedStatusFact>> {
    finalized_status_facts_from_rlp_list(Rlp::new(transaction_list_rlp), None)
}

fn finalized_status_facts_from_rlp_list(
    transactions: Rlp<'_>,
    checked: Option<&crate::pbft_execution_validation::PbftExecutionSnapshot>,
) -> Result<Vec<TransactionServiceFinalizedStatusFact>> {
    let count = transactions
        .item_count()
        .context("TM_FINALIZED_STATUS_PERIOD_DATA_TRANSACTION_COUNT")?;
    (0..count)
        .map(|index| {
            let tx_rlp = transactions
                .at(index)
                .with_context(|| format!("TM_FINALIZED_STATUS_TRANSACTION_AT_{index}"))?
                .as_raw()
                .to_vec();
            let hash = match checked
                .and_then(|snapshot| snapshot.matching_transaction(index, &tx_rlp))
            {
                Some(envelope) => envelope.hash,
                None => {
                    LegacyTransactionEnvelope::decode(&tx_rlp)
                        .with_context(|| format!("TM_FINALIZED_STATUS_TRANSACTION_DECODE_{index}"))?
                        .hash
                }
            };
            Ok(TransactionServiceFinalizedStatusFact {
                input_index: index as u64,
                hash,
                tx_rlp,
            })
        })
        .collect()
}

impl TransactionServiceState {
    pub(super) fn update_finalized_status(
        &mut self,
        period: u64,
        retention_window: u64,
        account_nonce_facts: Vec<TransactionServiceAccountNonceFact>,
        facts: Vec<TransactionServiceFinalizedStatusFact>,
    ) -> Result<TransactionServiceFinalizedStatusReport> {
        let update = self.prepare_finalized_status(
            period,
            retention_window,
            account_nonce_facts,
            facts,
            &[],
        )?;
        if let Some(count) = update.count_write {
            save_transaction_count(self.storage.as_ref(), count)
                .context("TM_FINALIZED_STATUS_TRXCOUNT_WRITE")?;
        }
        Ok(update.install(self))
    }

    pub(crate) fn prepare_finalized_status(
        &self,
        period: u64,
        retention_window: u64,
        account_nonce_facts: Vec<TransactionServiceAccountNonceFact>,
        facts: Vec<TransactionServiceFinalizedStatusFact>,
        expired: &[H256],
    ) -> Result<PreparedFinalizedTransactionUpdate> {
        let plan: FinalizedTransactionStatusPlan = plan_finalized_transactions_status(
            facts
                .iter()
                .map(|fact| FinalizedTransactionStatusFact {
                    input_index: fact.input_index,
                    hash: fact.hash,
                    in_non_finalized_cache: self.sidecar.contains_non_finalized(fact.hash),
                })
                .collect(),
            self.sidecar.transaction_count(),
            period,
            retention_window,
        )?;
        let validated_facts = plan
            .accepted_transactions
            .iter()
            .map(|action| {
                let fact = facts
                    .get(action.input_index as usize)
                    .context("TM_RUNTIME_FINALIZED_STATUS_INPUT_INDEX")?;
                ensure!(
                    fact.hash == action.hash,
                    "TM_RUNTIME_FINALIZED_STATUS_HASH_MISMATCH"
                );
                Ok(fact)
            })
            .collect::<Result<Vec<_>>>()?;
        let count_write =
            (!plan.accepted_transactions.is_empty()).then_some(plan.target_transaction_count);
        let mut finalized = Vec::with_capacity(validated_facts.len());
        let mut sidecar = self.sidecar.clone();
        for hash in expired {
            sidecar.remove_non_finalized(*hash);
        }
        if let Some(stale_period) = plan.stale_period {
            sidecar.evict_recently_finalized_stale_period(stale_period);
        }

        let mut removed_non_finalized = Vec::new();
        for (action, fact) in plan.accepted_transactions.iter().zip(validated_facts) {
            sidecar
                .insert_recently_finalized_bytes(period, fact.hash, &fact.tx_rlp)
                .context("TM_RUNTIME_FINALIZED_STATUS_INSERT")?;
            finalized.push(fact.hash);
            if action.removed_non_finalized {
                removed_non_finalized.push(fact.hash);
            }
        }
        sidecar.set_transaction_count(plan.target_transaction_count);

        let finalized_account_purged = if plan.purge_transactions {
            let supplied: HashMap<_, _> = account_nonce_facts
                .into_iter()
                .map(|fact| (H160::from(fact.sender), fact))
                .collect();
            let direct: std::collections::HashSet<_> = finalized.iter().copied().collect();
            let mut purged = Vec::new();
            for sender in self.queue.proposable_accounts() {
                if let Some(fact) = supplied.get(&sender).filter(|fact| fact.account_found) {
                    let nonce = U256::from_big_endian(&fact.account_nonce);
                    purged.extend(
                        self.queue
                            .purge_account_hashes(sender, nonce)
                            .filter(|hash| !direct.contains(hash)),
                    );
                }
            }
            purged
        } else {
            Vec::new()
        };

        Ok(PreparedFinalizedTransactionUpdate {
            finalized,
            sidecar,
            count_write,
            report: TransactionServiceFinalizedStatusReport {
                removed_non_finalized,
                queue_erased: Vec::with_capacity(plan.accepted_transactions.len()),
                finalized_account_purged,
                accepted_count: plan.accepted_transactions.len() as u64,
            },
        })
    }
}

impl PreparedFinalizedTransactionUpdate {
    /// The service lock or the production publication guard excludes intervening
    /// queue writes. Apply only infallible index changes after persistence.
    pub(crate) fn install(
        mut self,
        state: &mut TransactionServiceState,
    ) -> TransactionServiceFinalizedStatusReport {
        for hash in self.finalized {
            state.queue.mark_transaction_known(hash);
            if state.queue.erase(hash) {
                self.report.queue_erased.push(hash);
            }
        }
        for hash in &self.report.finalized_account_purged {
            state.queue.erase(*hash);
        }
        state.sidecar = self.sidecar;
        state.pool_evictions.stale_nonce = state
            .pool_evictions
            .stale_nonce
            .saturating_add(self.report.finalized_account_purged.len() as u64);
        self.report
    }
}
