//! Orders proposable payloads by sender, nonce, and gas price.

use super::*;
use std::collections::{BinaryHeap, binary_heap::PeekMut};

impl TransactionQueue {
    /// Returns all accounts that currently own proposer transactions.
    pub fn proposable_accounts(&self) -> Vec<H160> {
        self.account_nonce_transactions.keys().copied().collect()
    }

    /// Select the highest gas price among the lowest remaining nonces for
    /// each sender. Equal prices favor the smaller sender address.
    pub fn ordered_hashes(&self, count: u64) -> Vec<H256> {
        self.ordered_hashes_plan(count).hashes
    }

    /// A zero count scans all entries because the limit is checked after
    /// each insertion. The completion flag still compares the queue size
    /// with the requested count.
    pub fn ordered_hashes_plan(&self, count: u64) -> TransactionQueueOrderedHashesPlan {
        self.order_from(count, 0)
    }

    fn order_from(&self, count: u64, rotation: u32) -> TransactionQueueOrderedHashesPlan {
        let mut iterators = Vec::with_capacity(self.account_nonce_transactions.len());
        let mut heads = Vec::with_capacity(self.account_nonce_transactions.len());
        let accounts = self.account_nonce_transactions.values();
        let len = accounts.len();
        let start = rotation as usize % len.max(1);
        for transactions in accounts.cycle().skip(start).take(len) {
            let mut transactions = transactions.values();
            let account_index = iterators.len();
            if let Some(hash) = transactions.next()
                && let Some(entry) = self.entries.get(hash)
            {
                heads.push((entry.entry.gas_price, Reverse(account_index), *hash));
            }
            iterators.push(transactions);
        }

        let mut heads = BinaryHeap::from(heads);
        let mut selected = Vec::new();
        while let Some(mut head) = heads.peek_mut() {
            let (_, Reverse(account_index), hash) = *head;
            selected.push(hash);
            if selected.len() as u64 == count {
                break;
            }
            if let Some(next_hash) = iterators[account_index].next()
                && let Some(entry) = self.entries.get(next_hash)
            {
                *head = (entry.entry.gas_price, Reverse(account_index), *next_hash);
            } else {
                PeekMut::pop(head);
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
        self.proposal_transactions(count, 0)
    }

    /// Rotate sender ties for local DAG proposals so that concurrent wallets
    /// can cover different nonce chains during queue congestion.
    pub(crate) fn proposal_transactions(
        &self,
        count: u64,
        rotation: u32,
    ) -> Vec<TransactionQueueEntry> {
        self.order_from(count, rotation)
            .hashes
            .into_iter()
            .filter_map(|hash| self.transaction(hash))
            .collect()
    }

    /// Share the periodic gossip budget across senders before peer filtering.
    /// A continuously refilled address prefix must not hide later senders.
    pub(crate) fn gossip_groups(
        &mut self,
        limit: usize,
        second_lane: bool,
        peers: &[&PeerKnowledge],
    ) -> Vec<Vec<&TransactionQueueEntry>> {
        use std::ops::Bound::{Excluded, Unbounded};

        // Each transport lane prepares its own best-effort snapshot.
        // A shared cursor could permanently partition senders between lanes.
        let cursor = &mut self.last_gossip_sender[usize::from(second_lane)];
        let start = cursor.take().map_or(Unbounded, Excluded);
        let progress = &mut self.gossip_progress[usize::from(second_lane)];
        progress.refresh(peers);
        let accounts = &self.account_nonce_transactions;
        let mut pending = VecDeque::new();
        let mut groups = Vec::new();
        let mut remaining = limit;
        for (sender, transactions) in accounts
            .range((start, Unbounded))
            .chain(accounts.iter())
            .take(accounts.len().min(limit))
        {
            if accounts.len() > limit {
                *cursor = Some(*sender);
            }
            let first = progress.through(sender).map_or(Unbounded, Excluded);
            let mut entries = transactions
                .range((first, Unbounded))
                .filter_map(|(_, hash)| self.entries.get(hash).map(|stored| &stored.entry));
            let Some(entry) = entries.next() else {
                continue;
            };
            if transactions.len() > 1 {
                pending.push_back((groups.len(), entries));
            }
            groups.push(vec![entry]);
            remaining -= 1;
        }
        while remaining != 0 {
            let Some((index, mut entries)) = pending.pop_front() else {
                break;
            };
            if let Some(entry) = entries.next() {
                groups[index].push(entry);
                remaining -= 1;
                pending.push_back((index, entries));
            }
        }
        if !peers.is_empty() {
            groups.retain_mut(|group| progress.trim(group, peers));
        }
        groups
    }

    /// Returns proposer transactions grouped per sender and ordered by nonce within each sender.
    pub fn all_transaction_groups(&self) -> Vec<Vec<TransactionQueueEntry>> {
        self.transaction_groups()
            .map(|group| group.cloned().collect())
            .collect()
    }

    pub(crate) fn transaction_groups(
        &self,
    ) -> impl Iterator<Item = impl Iterator<Item = &TransactionQueueEntry>> {
        self.account_nonce_transactions
            .values()
            .map(|transactions| {
                transactions
                    .values()
                    .filter_map(|hash| self.entries.get(hash).map(|stored| &stored.entry))
            })
    }

    /// Returns the minimum gas price needed for inclusion under a gas limit.
    /// The price increment uses the legacy unsigned 256-bit wrap at the maximum price.
    pub fn min_gas_price_for_block_inclusion(&self, limit: u64) -> U256 {
        let mut total_gas = 0_u64;
        for (gas_price, gas) in &self.queue_transactions_gas_prices {
            total_gas = total_gas.saturating_add(*gas);
            if total_gas >= limit {
                return gas_price.0.overflowing_add(U256::one()).0;
            }
        }
        U256::one()
    }
}
