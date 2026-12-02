//! Restores transaction sidecars and prunes stale queue entries.

use super::*;

impl TransactionServiceState {
    pub(super) fn initialize_recently_finalized(
        &mut self,
        period: u64,
        payloads: Vec<TransactionServicePayload>,
    ) -> Result<()> {
        let mut next_sidecar = self.sidecar.clone();
        let mut hashes = Vec::with_capacity(payloads.len());
        for payload in payloads {
            next_sidecar
                .insert_non_finalized(payload.hash, payload.transaction_rlp)
                .context("TM_RUNTIME_RECENT_FINALIZED_INIT_INSERT")?;
            hashes.push(payload.hash);
        }
        next_sidecar
            .apply_finalized_transition(period, hashes)
            .context("TM_RUNTIME_RECENT_FINALIZED_INIT_TRANSITION")?;
        self.sidecar = next_sidecar;
        Ok(())
    }

    pub(super) fn remove_non_finalized(&mut self, hashes: Vec<H256>) -> Result<u64> {
        let mut existing = Vec::with_capacity(hashes.len());
        for hash in hashes {
            ensure!(
                !hash.is_zero(),
                "runtime sidecar removal hash cannot be zero"
            );
            if self.sidecar.contains_non_finalized(hash) {
                existing.push(hash);
            }
        }
        remove_non_finalized_transactions(&self.storage, existing.clone())
            .context("TM_RUNTIME_REMOVE_NON_FINALIZED_STORAGE")?;
        Ok(existing
            .into_iter()
            .filter(|hash| self.sidecar.remove_non_finalized(*hash))
            .count() as u64)
    }

    pub(super) fn queue_block_finalized(&mut self, block_number: u64) -> Vec<H256> {
        self.queue.block_finalized(block_number)
    }

    pub(super) fn filter_non_finalized(
        &self,
        requests: Vec<TransactionServiceFinalizedFilterRequest>,
    ) -> Result<FinalizedTransactionFilterPlan> {
        plan_exclude_finalized_transactions(
            requests
                .into_iter()
                .map(|request| FinalizedTransactionFilterFact {
                    input_index: request.input_index,
                    hash: request.hash,
                    in_recently_finalized_cache: self
                        .sidecar
                        .contains_recently_finalized(request.hash),
                })
                .collect(),
            |hash| transaction_finalized(&self.storage, hash).context("TM_FILTER_FINALIZED_LOOKUP"),
        )
    }

    pub(super) fn verify_not_finalized(
        &self,
        facts: Vec<TransactionServiceVerifyNotFinalizedFact>,
    ) -> Result<TransactionServiceVerifyNotFinalizedOutcome> {
        let plan = plan_verify_not_finalized_transactions(
            facts
                .into_iter()
                .map(|fact| VerifyNotFinalizedTransactionFact {
                    input_index: fact.input_index,
                    hash: fact.hash,
                    transaction_nonce: fact.transaction_nonce,
                    sender_account_nonce: fact.sender_account_nonce,
                    in_recently_finalized_cache: self
                        .sidecar
                        .contains_recently_finalized(fact.hash),
                })
                .collect(),
            |hash| transaction_finalized(&self.storage, hash).context("TM_VERIFY_FINALIZED_LOOKUP"),
        )?;
        let Some(finalized) = plan.finalized else {
            return Ok(TransactionServiceVerifyNotFinalizedOutcome {
                is_finalized: false,
                input_index: 0,
                hash: H256::zero(),
                source: TM_VERIFY_NOT_FINALIZED_SOURCE_NONE,
            });
        };
        let source = if self.sidecar.contains_recently_finalized(finalized.hash) {
            TM_VERIFY_NOT_FINALIZED_SOURCE_RECENT_SIDECAR
        } else {
            TM_VERIFY_NOT_FINALIZED_SOURCE_STORAGE
        };
        Ok(TransactionServiceVerifyNotFinalizedOutcome {
            is_finalized: true,
            input_index: finalized.input_index,
            hash: finalized.hash,
            source,
        })
    }

    pub(super) fn recover_non_finalized(&mut self) -> Result<u64> {
        let entries = load_non_finalized_recovery_entries(&self.storage)
            .context("TM_NONFINALIZED_RECOVERY_STORAGE")?;
        self.restore_non_finalized_entries(entries)
    }

    pub(super) fn recover_non_finalized_read_only(&mut self) -> Result<u64> {
        let entries =
            crate::transaction::storage::read_non_finalized_recovery_entries(&self.storage)
                .context("TM_NONFINALIZED_RECOVERY_STORAGE")?;
        self.restore_non_finalized_entries(entries)
    }

    fn restore_non_finalized_entries(
        &mut self,
        entries: Vec<crate::transaction::storage::NonFinalizedTransactionRecoveryEntry>,
    ) -> Result<u64> {
        let mut recovered = Vec::with_capacity(entries.len());
        for entry in entries {
            if entry.finalized {
                continue;
            }
            let envelope = LegacyTransactionEnvelope::decode(&entry.trx_rlp)
                .context("TM_NONFINALIZED_RECOVERY_ENVELOPE_INSPECT")?;
            envelope
                .cost()
                .context("TM_NONFINALIZED_RECOVERY_ENVELOPE_INSPECT")?;
            ensure!(
                envelope.hash == entry.hash,
                "TM_NONFINALIZED_RECOVERY_HASH_MISMATCH"
            );
            ensure!(
                envelope.sender.is_some(),
                "TM_NONFINALIZED_RECOVERY_SENDER_MISSING"
            );
            recovered.push(TransactionManagerSidecarRecoveryEntry {
                hash: entry.hash,
                finalized: false,
                trx_rlp: entry.trx_rlp,
            });
        }
        let mut next_sidecar = self.sidecar.clone();
        let inserted = next_sidecar
            .insert_recovery_entries(recovered)
            .context("TM_RUNTIME_RECOVERY_INSERT")?;
        self.sidecar = next_sidecar;
        Ok(inserted as u64)
    }
}
