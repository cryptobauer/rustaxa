//! Updates queue indexes and expires non-proposable transactions.

use super::*;

impl TransactionQueue {
    /// Insert an entry and report any demotions or evictions. Overflow
    /// evictions also remove hashes from the known cache.
    pub fn insert(
        &mut self,
        entry: TransactionQueueEntry,
        proposable: bool,
    ) -> Result<TransactionQueueInsertOutcome> {
        ensure!(
            !entry.hash.is_zero(),
            "transaction queue entry hash cannot be zero"
        );
        if self.contains(entry.hash) {
            return Ok(TransactionQueueInsertOutcome {
                status: TransactionQueueInsertStatus::Known,
                ..Default::default()
            });
        }

        if self.data_size > self.max_data_size {
            return Ok(TransactionQueueInsertOutcome {
                status: TransactionQueueInsertStatus::Overflow,
                ..Default::default()
            });
        }

        let outcome = if proposable {
            self.insert_proposable(entry)
        } else {
            self.insert_non_proposable(entry)
        }?;

        if matches!(
            outcome.status,
            TransactionQueueInsertStatus::Inserted
                | TransactionQueueInsertStatus::InsertedNonProposable
        ) && let Some(inserted_hash) = outcome.inserted_hash
        {
            self.mark_transaction_known(inserted_hash);
        }
        for hash in &outcome.overflow_removed_hashes {
            self.forget_transaction_known(*hash);
        }
        Ok(outcome)
    }

    /// Removes a transaction by hash from any queue index.
    pub fn erase(&mut self, hash: H256) -> bool {
        self.erase_plan(hash).removed
    }

    /// Remove an entry from the queue indexes. Its known hash can remain cached.
    pub fn erase_plan(&mut self, hash: H256) -> TransactionQueueEraseOutcome {
        let Some(stored) = self.entries.remove(&hash) else {
            return TransactionQueueEraseOutcome {
                removed: false,
                removed_proposable: false,
                removed_entry: None,
            };
        };
        self.data_size = self.data_size.saturating_sub(stored.entry.data_size);
        if stored.proposable {
            self.remove_proposable_indexes(&stored.entry);
        } else {
            self.non_proposable_transactions.remove(&hash);
        }
        TransactionQueueEraseOutcome {
            removed: true,
            removed_proposable: stored.proposable,
            removed_entry: Some(stored.entry),
        }
    }

    /// Attempts to demote one transaction to non-proposable.
    pub fn demote(&mut self, hash: H256, last_block_number: u64) -> TransactionQueueDemoteOutcome {
        let Some(mut stored) = self.entries.remove(&hash) else {
            return TransactionQueueDemoteOutcome {
                status: TransactionQueueDemoteStatus::NotFound,
                entry: None,
            };
        };

        if !stored.proposable {
            let entry = stored.entry.clone();
            self.entries.insert(hash, stored);
            return TransactionQueueDemoteOutcome {
                status: TransactionQueueDemoteStatus::AlreadyNonProposable,
                entry: Some(entry),
            };
        }

        self.remove_proposable_indexes(&stored.entry);
        stored.entry.last_block_number = last_block_number;
        stored.proposable = false;
        self.non_proposable_transactions
            .insert(hash, stored.entry.last_block_number);
        let entry = stored.entry.clone();
        self.entries.insert(hash, stored);
        TransactionQueueDemoteOutcome {
            status: TransactionQueueDemoteStatus::Demoted,
            entry: Some(entry),
        }
    }

    /// Removes expired non-proposer transactions for a newly finalized block number.
    pub fn block_finalized(&mut self, block_number: u64) -> Vec<H256> {
        self.block_finalized_plan(block_number).removed_hashes
    }

    /// Remove entries and forget their hashes only after the expiry limit
    /// has passed. An entry at the limit survives this block.
    pub fn block_finalized_plan(&mut self, block_number: u64) -> TransactionQueuePurgeOutcome {
        let expired = self
            .non_proposable_transactions
            .iter()
            .filter_map(|(hash, last_block_number)| {
                (last_block_number + self.non_proposable_expiry_limit < block_number)
                    .then_some(*hash)
            })
            .collect::<Vec<_>>();
        for hash in &expired {
            self.erase(*hash);
            self.forget_transaction_known(*hash);
        }
        TransactionQueuePurgeOutcome {
            removed_hashes: expired,
        }
    }

    /// Removes proposer transactions whose nonce is lower than the finalized account nonce.
    pub fn purge_account(&mut self, sender: H160, account_nonce: U256) -> Vec<H256> {
        self.purge_account_plan(sender, account_nonce)
            .removed_hashes
    }

    /// Removes proposer transactions for `sender` below `account_nonce` and returns a mutation plan.
    pub fn purge_account_plan(
        &mut self,
        sender: H160,
        account_nonce: U256,
    ) -> TransactionQueuePurgeOutcome {
        let removed = self
            .purge_account_hashes(sender, account_nonce)
            .collect::<Vec<_>>();
        for hash in &removed {
            self.erase(*hash);
        }
        TransactionQueuePurgeOutcome {
            removed_hashes: removed,
        }
    }

    pub(in crate::transaction) fn purge_account_hashes(
        &self,
        sender: H160,
        account_nonce: U256,
    ) -> impl Iterator<Item = H256> + '_ {
        self.account_nonce_transactions
            .get(&sender)
            .into_iter()
            .flat_map(move |nonces| nonces.range(..account_nonce).map(|(_, hash)| *hash))
    }

    /// Removes proposer transactions for all supplied finalized account nonce facts.
    ///
    /// Facts for accounts missing from the queue are ignored. Duplicate account facts are safe: the first fact removes
    /// the matching live transactions and later duplicate facts find no already-removed hashes. Normal purge preserves
    /// the transaction-known cache so recently purged hashes remain known, matching legacy queue behavior.
    pub fn purge_accounts_plan(
        &mut self,
        facts: &[TransactionQueueAccountNonceFact],
    ) -> TransactionQueuePurgeOutcome {
        let mut removed_hashes = Vec::new();
        for fact in facts {
            if !fact.account_found {
                continue;
            }
            removed_hashes.extend(
                self.purge_account_plan(fact.sender, fact.account_nonce)
                    .removed_hashes,
            );
        }
        TransactionQueuePurgeOutcome { removed_hashes }
    }

    fn insert_proposable(
        &mut self,
        entry: TransactionQueueEntry,
    ) -> Result<TransactionQueueInsertOutcome> {
        let account = self.account_nonce_transactions.get(&entry.sender);
        if account.is_some_and(|entries| {
            entries.len() as u64 == self.max_single_account_transactions_size
        }) {
            return Ok(TransactionQueueInsertOutcome {
                status: TransactionQueueInsertStatus::Overflow,
                ..Default::default()
            });
        }

        let mut outcome = TransactionQueueInsertOutcome {
            status: TransactionQueueInsertStatus::Inserted,
            inserted_hash: Some(entry.hash),
            ..Default::default()
        };

        let existing_hash = account
            .and_then(|transactions| transactions.get(&entry.nonce))
            .copied();
        if let Some(existing_hash) = existing_hash {
            let existing_gas_price = self.entries[&existing_hash].entry.gas_price;
            if entry.gas_price > existing_gas_price {
                self.demote_proposable(existing_hash, entry.last_block_number)?;
                outcome.demoted_hashes.push(existing_hash);
                self.add_proposable(entry)?;
            } else {
                self.add_non_proposable(entry)?;
            }
        } else {
            self.add_proposable(entry)?;
        }

        if self.size() > self.max_size {
            let queue_size = self.size();
            let ordered = self.ordered_hashes(queue_size);
            let mut removed_count = 0_u64;
            for hash in ordered.into_iter().rev() {
                self.erase(hash);
                outcome.overflow_removed_hashes.push(hash);
                removed_count += 1;
                if removed_count >= queue_size / 100 {
                    break;
                }
            }
            if let Some(inserted_hash) = outcome.inserted_hash
                && !self.contains(inserted_hash)
            {
                outcome.status = TransactionQueueInsertStatus::Overflow;
            }
        }
        Ok(outcome)
    }

    fn insert_non_proposable(
        &mut self,
        entry: TransactionQueueEntry,
    ) -> Result<TransactionQueueInsertOutcome> {
        if self.non_proposable_transactions.len() as u64 <= self.max_non_proposable_size {
            let hash = entry.hash;
            self.add_non_proposable(entry)?;
            Ok(TransactionQueueInsertOutcome {
                status: TransactionQueueInsertStatus::InsertedNonProposable,
                inserted_hash: Some(hash),
                ..Default::default()
            })
        } else {
            Ok(TransactionQueueInsertOutcome {
                status: TransactionQueueInsertStatus::Overflow,
                ..Default::default()
            })
        }
    }

    fn add_proposable(&mut self, entry: TransactionQueueEntry) -> Result<()> {
        let std::collections::hash_map::Entry::Vacant(slot) = self.entries.entry(entry.hash) else {
            anyhow::bail!("transaction queue proposable hash already exists");
        };
        self.data_size = self.data_size.saturating_add(entry.data_size);
        *self
            .queue_transactions_gas_prices
            .entry(Reverse(entry.gas_price))
            .or_default() += entry.gas;
        // A replacement or a late lower nonce can invalidate an earlier scan.
        for progress in &mut self.gossip_progress {
            if progress
                .through(&entry.sender)
                .is_some_and(|nonce| entry.nonce <= nonce)
            {
                progress.forget(&entry.sender);
            }
        }
        self.account_nonce_transactions
            .entry(entry.sender)
            .or_default()
            .insert(entry.nonce, entry.hash);
        slot.insert(StoredTransaction {
            entry,
            proposable: true,
            signed_decode: false,
        });
        Ok(())
    }

    fn add_non_proposable(&mut self, entry: TransactionQueueEntry) -> Result<()> {
        let std::collections::hash_map::Entry::Vacant(slot) = self.entries.entry(entry.hash) else {
            anyhow::bail!("transaction queue non-proposer hash already exists");
        };
        self.data_size = self.data_size.saturating_add(entry.data_size);
        self.non_proposable_transactions
            .insert(entry.hash, entry.last_block_number);
        slot.insert(StoredTransaction {
            entry,
            proposable: false,
            signed_decode: false,
        });
        Ok(())
    }

    fn demote_proposable(&mut self, hash: H256, last_block_number: u64) -> Result<()> {
        let Some(mut stored) = self.entries.remove(&hash) else {
            return Ok(());
        };
        ensure!(
            stored.proposable,
            "only proposer transactions can be demoted"
        );
        self.remove_proposable_indexes(&stored.entry);
        stored.entry.last_block_number = last_block_number;
        stored.proposable = false;
        self.non_proposable_transactions
            .insert(hash, stored.entry.last_block_number);
        self.entries.insert(hash, stored);
        Ok(())
    }

    fn remove_proposable_indexes(&mut self, entry: &TransactionQueueEntry) {
        if let Some(transactions) = self.account_nonce_transactions.get_mut(&entry.sender) {
            transactions.remove(&entry.nonce);
            if transactions.is_empty() {
                self.account_nonce_transactions.remove(&entry.sender);
                for progress in &mut self.gossip_progress {
                    progress.forget(&entry.sender);
                }
            }
        }
        if let Some(gas) = self
            .queue_transactions_gas_prices
            .get_mut(&Reverse(entry.gas_price))
        {
            *gas = gas.saturating_sub(entry.gas);
            if *gas == 0 {
                self.queue_transactions_gas_prices
                    .remove(&Reverse(entry.gas_price));
            }
        }
    }
}
