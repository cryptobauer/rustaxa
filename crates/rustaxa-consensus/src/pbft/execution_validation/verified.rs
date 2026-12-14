//! Reuse signed transaction facts across preparations on one parent.

use super::*;
use std::{collections::HashMap, sync::Mutex};

/// One batch per application. A reader takes an immutable reference before
/// decoding, so it never holds the mutex across verification or execution.
#[derive(Default)]
pub(crate) struct PreviousTransactions(Mutex<Option<VerifiedBatch>>);

#[derive(Clone)]
pub(crate) struct VerifiedBatch {
    prior: ConcreteStateIdentity,
    parent: [u8; 32],
    epoch: u64,
    generation: u64,
    chain: u64,
    transactions: Arc<Vec<LegacyTransactionEnvelope>>,
}

impl PreviousTransactions {
    pub(crate) fn load(&self) -> Option<VerifiedBatch> {
        self.0.lock().ok()?.clone()
    }

    pub(crate) fn replace(&self, batch: Option<VerifiedBatch>) {
        if let Ok(mut slot) = self.0.lock() {
            let previous = std::mem::replace(&mut *slot, batch);
            drop(slot);
            drop(previous);
        }
    }
}

impl VerifiedBatch {
    pub(crate) fn from_request(request: &PbftExecutionRequest) -> Option<Self> {
        // Charge retained capacity, including decoded calldata and Vec slack.
        const LIMIT: usize = 16 * 1024 * 1024;
        let transactions = &request.snapshot().transactions;
        let mut remaining = LIMIT.checked_sub(
            transactions
                .capacity()
                .checked_mul(size_of::<LegacyTransactionEnvelope>())?,
        )?;
        for tx in transactions.iter() {
            remaining = remaining
                .checked_sub(tx.rlp.capacity())?
                .checked_sub(tx.data.capacity())?;
        }
        let facts = request.context().facts();
        Some(Self {
            prior: facts.prior,
            parent: facts.previous_pbft_hash,
            epoch: facts.state_api_epoch,
            generation: facts.concrete_generation,
            chain: facts.schedule.chain_id(),
            transactions: Arc::clone(transactions),
        })
    }

    pub(super) fn index(
        &self,
        context: &PbftExecutionContext,
    ) -> HashMap<H256, &LegacyTransactionEnvelope> {
        let facts = context.facts();
        if self.prior != facts.prior
            || self.parent != facts.previous_pbft_hash
            || self.epoch != facts.state_api_epoch
            || self.generation != facts.concrete_generation
            || self.chain != facts.schedule.chain_id()
        {
            return HashMap::new();
        }
        self.transactions.iter().map(|tx| (tx.hash, tx)).collect()
    }
}
