//! Orders proposable payloads by sender, nonce, and gas price.

use super::*;

impl TransactionQueue {
    /// Returns all accounts that currently own proposer transactions.
    pub fn proposable_accounts(&self) -> Vec<H160> {
        self.account_nonce_transactions.keys().copied().collect()
    }

    /// Returns proposer ordering with per-account nonce gating and deterministic gas-price priority.
    pub fn ordered_hashes(&self, count: u64) -> Vec<H256> {
        self.ordered_hashes_plan(count).hashes
    }

    /// Returns proposer ordering metadata for ordered-read callers.
    pub fn ordered_hashes_plan(&self, count: u64) -> TransactionQueueOrderedHashesPlan {
        let mut iterators = self
            .account_nonce_transactions
            .iter()
            .map(|(sender, transactions)| (*sender, transactions.iter()))
            .collect::<Vec<_>>();
        let mut heads = BTreeSet::<(Reverse<U256>, H160, U256, H256)>::new();

        for (sender, iterator) in &mut iterators {
            if let Some((nonce, hash)) = iterator.next()
                && let Some(entry) = self.entries.get(hash)
            {
                heads.insert((Reverse(entry.entry.gas_price), *sender, *nonce, *hash));
            }
        }

        let mut selected = Vec::new();
        while let Some((_, sender, _, hash)) = heads.pop_first() {
            selected.push(hash);
            if selected.len() == count as usize {
                break;
            }
            if let Some((_, iterator)) = iterators
                .iter_mut()
                .find(|(candidate, _)| *candidate == sender)
                && let Some((next_nonce, next_hash)) = iterator.next()
                && let Some(entry) = self.entries.get(next_hash)
            {
                heads.insert((
                    Reverse(entry.entry.gas_price),
                    sender,
                    *next_nonce,
                    *next_hash,
                ));
            }
        }
        TransactionQueueOrderedHashesPlan {
            hashes: selected,
            requested_count: count,
            complete: self.size() <= count,
        }
    }

    /// Returns proposer transaction hashes grouped per sender and ordered by nonce within each sender.
    pub fn all_transactions_grouped(&self) -> Vec<Vec<H256>> {
        self.account_nonce_transactions
            .values()
            .map(|transactions| transactions.values().copied().collect())
            .collect()
    }

    /// Returns proposer-ordered queued transactions with canonical bytes.
    pub fn ordered_transactions(&self, count: u64) -> Vec<TransactionQueueEntry> {
        self.ordered_hashes(count)
            .into_iter()
            .filter_map(|hash| self.transaction(hash))
            .collect()
    }

    /// Returns proposer transactions grouped per sender and ordered by nonce within each sender.
    pub fn all_transaction_groups(&self) -> Vec<Vec<TransactionQueueEntry>> {
        self.account_nonce_transactions
            .values()
            .map(|transactions| {
                transactions
                    .values()
                    .filter_map(|hash| self.transaction(*hash))
                    .collect()
            })
            .collect()
    }

    /// Returns the minimum gas price needed for inclusion under a gas limit.
    pub fn min_gas_price_for_block_inclusion(&self, limit: u64) -> U256 {
        let mut total_gas = 0_u64;
        for (gas_price, gas) in &self.queue_transactions_gas_prices {
            total_gas = total_gas.saturating_add(*gas);
            if total_gas >= limit {
                return gas_price.0 + U256::one();
            }
        }
        U256::one()
    }
}
