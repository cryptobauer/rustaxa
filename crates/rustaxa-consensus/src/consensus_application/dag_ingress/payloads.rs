//! Resolves exact DAG transaction payloads and plans their gas checks.

use std::collections::HashMap;

use super::*;

pub(in super::super) fn resolve_dag_block_transaction_payloads(
    block_hashes: &[H256],
    supplied: &HashMap<H256, DecodedDagTransaction>,
    native: &HashMap<H256, Vec<u8>>,
) -> Vec<DagAddBlockTransactionPayload> {
    block_hashes
        .iter()
        .filter_map(|hash| {
            supplied
                .get(hash)
                .map(DecodedDagTransaction::transaction_rlp)
                .or_else(|| native.get(hash).map(Vec::as_slice))
                .map(|transaction_rlp| DagAddBlockTransactionPayload {
                    hash: *hash,
                    transaction_rlp: transaction_rlp.to_vec(),
                })
        })
        .collect()
}

pub(in super::super) struct DagVerificationGasPlan<'a> {
    pub(in super::super) direct_gas: u64,
    pub(in super::super) estimate_requests: Vec<crate::DagGasEstimateInput>,
    pub(in super::super) decoded_transactions: Vec<Cow<'a, DecodedDagTransaction>>,
}

/// Splits DAG verification gas work according to the legacy consensus rule.
///
/// Transactions whose declared gas is at most 200,000 contribute that exact
/// value. Only larger transactions cross the concrete-EVM estimation leaf.
/// The returned direct sum preserves checked arithmetic so malformed payloads
/// cannot wrap the consensus comparison.
pub(in super::super) fn plan_dag_verification_gas<'a>(
    transactions: &[DagAddBlockTransactionPayload],
    supplied: &'a HashMap<H256, DecodedDagTransaction>,
    mut decode_native: impl FnMut(usize, &[u8]) -> Result<Cow<'a, DecodedDagTransaction>>,
) -> Result<DagVerificationGasPlan<'a>> {
    const ESTIMATE_GAS_LIMIT: u64 = 200_000;
    let mut direct_gas = 0_u64;
    let mut estimate_requests = Vec::new();
    let mut decoded_transactions = Vec::with_capacity(transactions.len());
    for (position, transaction) in transactions.iter().enumerate() {
        let decoded = match supplied.get(&transaction.hash) {
            Some(attachment)
                if attachment.transaction_rlp() == transaction.transaction_rlp.as_slice() =>
            {
                Cow::Borrowed(attachment)
            }
            _ => decode_native(position, &transaction.transaction_rlp)
                .context("DAG_BLOCK_INGRESS_GAS_TRANSACTION_DECODE")?,
        };
        let gas = decoded.gas();
        decoded_transactions.push(decoded);
        if gas <= ESTIMATE_GAS_LIMIT {
            direct_gas = direct_gas
                .checked_add(gas)
                .context("DAG_BLOCK_INGRESS_GAS_OVERFLOW")?;
        } else {
            estimate_requests.push(crate::DagGasEstimateInput {
                hash: transaction.hash.0,
                transaction_rlp: transaction.transaction_rlp.clone(),
            });
        }
    }
    Ok(DagVerificationGasPlan {
        direct_gas,
        estimate_requests,
        decoded_transactions,
    })
}

impl ConsensusIngressService {
    pub(in super::super) fn verified_dag_envelope(
        &self,
        admission: Option<H256>,
        bytes: &[u8],
    ) -> Option<rustaxa_types::transaction::LegacyTransactionEnvelope> {
        self.transaction_verification_cache
            .lookup(bytes)
            .or_else(|| self.admitted_transactions.lookup(admission?, bytes))
    }

    pub(in super::super) fn dag_transaction(
        &self,
        admission: Option<H256>,
        bytes: &[u8],
        trace: &mut Option<&mut dyn DagIngressTrace>,
    ) -> Result<DecodedDagTransaction> {
        let cached = self.verified_dag_envelope(admission, bytes);
        if let Some(trace) = trace {
            trace.observe_native_transaction_decode(cached.is_some());
        }
        match cached {
            Some(envelope) => Ok(DecodedDagTransaction::from_envelope(envelope)),
            None => DecodedDagTransaction::decode(bytes),
        }
    }

    pub(in super::super) fn native_member<'a>(
        &self,
        previous: Option<&'a [DecodedDagTransaction]>,
        position: usize,
        admission: Option<H256>,
        bytes: &[u8],
        trace: &mut Option<&mut dyn DagIngressTrace>,
    ) -> Result<Cow<'a, DecodedDagTransaction>> {
        if let Some(decoded) = previous.and_then(|batch| batch.get(position))
            && decoded.transaction_rlp() == bytes
        {
            if let Some(trace) = trace {
                trace.observe_native_transaction_decode(true);
            }
            return Ok(Cow::Borrowed(decoded));
        }
        self.dag_transaction(admission, bytes, trace)
            .map(Cow::Owned)
    }
}

struct Batch {
    hash: H256,
    members: Arc<[DecodedDagTransaction]>,
    bytes: usize,
}

/// Keep immutable envelope facts for a small round of interleaved DAG deliveries.
/// The block hash selects a candidate. Each native payload must still match
/// byte for byte after resolution against the current pool and storage.
#[derive(Default)]
pub(in super::super) struct NativeBatch {
    recent: std::sync::Mutex<std::collections::VecDeque<Batch>>,
}

impl NativeBatch {
    pub(in super::super) fn load(&self, hash: H256) -> Option<Arc<[DecodedDagTransaction]>> {
        let recent = self
            .recent
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        recent
            .iter()
            .rev()
            .find(|batch| batch.hash == hash)
            .map(|batch| Arc::clone(&batch.members))
    }

    pub(super) fn remember(&self, hash: H256, decoded: Vec<Cow<'_, DecodedDagTransaction>>) {
        const MAX_MEMBERS: usize = 2048;
        const MAX_BYTES: usize = 1024 * 1024;
        if decoded.is_empty() || decoded.len() > MAX_MEMBERS {
            return;
        }
        let mut remaining = MAX_BYTES;
        for tx in &decoded {
            let Cow::Owned(tx) = tx else {
                return;
            };
            let Some(left) = remaining.checked_sub(tx.transaction_rlp().len()) else {
                return;
            };
            remaining = left;
        }
        let batch = Batch {
            hash,
            bytes: MAX_BYTES - remaining,
            members: decoded.into_iter().map(Cow::into_owned).collect(),
        };
        let mut recent = self
            .recent
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        recent.retain(|entry| entry.hash != hash);
        let mut members =
            batch.members.len() + recent.iter().map(|b| b.members.len()).sum::<usize>();
        let mut bytes = batch.bytes + recent.iter().map(|b| b.bytes).sum::<usize>();
        while recent.len() >= 5 || members > 8192 || bytes > 2 * MAX_BYTES {
            let Some(old) = recent.pop_front() else {
                return;
            };
            members -= old.members.len();
            bytes -= old.bytes;
        }
        recent.push_back(batch);
    }
}

#[test]
fn native_batch_bounds_ownership_and_replaces_only_complete_batches() -> Result<()> {
    use rustaxa_types::transaction::{LegacyTransactionInput, LegacyTransactionSigner};
    let signer = LegacyTransactionSigner::new(&[0x33; 32])?;
    let member = |size| {
        let bytes = signer.sign(&LegacyTransactionInput {
            nonce: 1.into(),
            value: 3.into(),
            gas_price: 2.into(),
            gas: 21_000,
            data: vec![1; size],
            receiver: Some(ethereum_types::H160::repeat_byte(0x44)),
            chain_id: 2999,
        })?;
        DecodedDagTransaction::decode(&bytes)
    };
    let small = member(0)?;
    let cache = NativeBatch::default();
    let a = H256::repeat_byte(1);
    let b = H256::repeat_byte(2);
    cache.remember(a, vec![Cow::Owned(small.clone()); 2048]);
    let previous = cache.load(a).unwrap();
    assert_eq!(previous.len(), 2048);
    cache.remember(b, vec![Cow::Owned(small.clone()); 2049]);
    cache.remember(b, vec![Cow::Owned(member(1024)?); 1024]);
    cache.remember(b, vec![Cow::Borrowed(&small)]);
    assert!(cache.load(b).is_none());
    assert!(Arc::ptr_eq(&previous, &cache.load(a).unwrap()));
    cache.remember(b, vec![Cow::Owned(small.clone())]);
    for i in 3..=5 {
        cache.remember(H256::repeat_byte(i), vec![Cow::Owned(small.clone())]);
    }
    assert!(cache.load(a).is_some());
    cache.remember(H256::repeat_byte(6), vec![Cow::Owned(small.clone())]);
    assert!(cache.load(a).is_none());
    assert_eq!(cache.load(b).unwrap().len(), 1);
    for i in 7..=11 {
        cache.remember(H256::repeat_byte(i), vec![Cow::Owned(small.clone()); 2048]);
    }
    assert!(cache.load(H256::repeat_byte(7)).is_none());
    assert!(cache.load(H256::repeat_byte(8)).is_some());
    let large = member(800)?;
    for i in 12..=14 {
        cache.remember(H256::repeat_byte(i), vec![Cow::Owned(large.clone()); 1024]);
    }
    assert!(cache.load(H256::repeat_byte(12)).is_none());
    assert!(cache.load(H256::repeat_byte(13)).is_some());
    Ok(())
}
