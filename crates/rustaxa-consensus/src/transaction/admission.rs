//! Short-lived signed facts from successful admission. State-dependent
//! checks and authorization always belong to the current execution attempt.

use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;

use ethereum_types::H256;
use rustaxa_types::LegacyTransactionEnvelope;

// About 21 seconds at 1536 admissions per second. Keep only small envelopes
// with no calldata so the entry count also bounds retained payload bytes.
const LIMIT: usize = 32_768;
const MAX_BYTES: usize = 192;

// Only regular signed decoding can produce this type. System transactions
// can have identical wire bytes but use different sender rules.
pub(crate) struct SignedAdmission(Box<LegacyTransactionEnvelope>);

// The retained envelope owns the index key. Equality here selects a candidate.
// A hit still requires the complete signed bytes in lookup.
impl std::borrow::Borrow<H256> for SignedAdmission {
    fn borrow(&self) -> &H256 {
        &self.0.hash
    }
}
impl std::hash::Hash for SignedAdmission {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash.hash(state);
    }
}
impl PartialEq for SignedAdmission {
    fn eq(&self, other: &Self) -> bool {
        self.0.hash == other.0.hash
    }
}
impl Eq for SignedAdmission {}

impl SignedAdmission {
    pub(crate) fn decode(
        bytes: Vec<u8>,
    ) -> anyhow::Result<(LegacyTransactionEnvelope, Option<Self>)> {
        Ok(Self::from_signed(LegacyTransactionEnvelope::decode_owned(
            bytes,
        )?))
    }

    pub(crate) fn decode_packet(
        bytes: &[u8],
    ) -> anyhow::Result<(LegacyTransactionEnvelope, Option<Self>)> {
        Ok(Self::from_signed(LegacyTransactionEnvelope::decode(bytes)?))
    }

    fn from_signed(tx: LegacyTransactionEnvelope) -> (LegacyTransactionEnvelope, Option<Self>) {
        let proof = (tx.signature_valid
            && tx.sender.is_some()
            && tx.data.is_empty()
            && tx.rlp.len() <= MAX_BYTES)
            .then(|| Self(Box::new(tx.clone())));
        (tx, proof)
    }
}

#[derive(Default)]
struct Entries {
    order: VecDeque<H256>,
    by_hash: HashSet<SignedAdmission>,
}

impl Entries {
    fn insert(&mut self, proof: SignedAdmission, limit: usize) {
        let hash = proof.0.hash;
        if self.by_hash.contains(&hash) {
            return;
        }
        if self.order.len() == limit
            && let Some(old) = self.order.pop_front()
        {
            self.by_hash.remove(&old);
        }
        self.order.push_back(hash);
        self.by_hash.insert(proof);
    }
}

#[derive(Default)]
pub(crate) struct AdmittedTransactions(Mutex<Entries>);

impl AdmittedTransactions {
    pub(crate) fn remember(&self, proof: SignedAdmission) {
        if let Ok(mut entries) = self.0.lock() {
            entries.insert(proof, LIMIT);
        }
    }

    pub(crate) fn lookup(&self, hash: H256, bytes: &[u8]) -> Option<LegacyTransactionEnvelope> {
        let entries = self.0.lock().ok()?;
        let tx = &entries.by_hash.get(&hash)?.0;
        (tx.rlp == bytes).then(|| (**tx).clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustaxa_types::transaction::{LegacyTransactionInput, LegacyTransactionSigner};

    #[test]
    fn admitted_bytes_are_exact_and_bounded() -> anyhow::Result<()> {
        let signer = LegacyTransactionSigner::new(&[1; 32])?;
        let signed = |nonce: u64, data: Vec<u8>| {
            signer.sign(&LegacyTransactionInput {
                nonce: nonce.into(),
                gas_price: 1.into(),
                value: 1.into(),
                gas: 100_000,
                data,
                receiver: Some(ethereum_types::H160::repeat_byte(1)),
                chain_id: 841,
            })
        };
        let cache = AdmittedTransactions::default();
        let a = signed(1, vec![])?;
        let b = signed(2, vec![])?;
        let (tx, proof) = SignedAdmission::decode(a.clone())?;
        assert!(cache.lookup(tx.hash, &a).is_none());
        cache.remember(proof.unwrap());
        assert_eq!(cache.lookup(tx.hash, &a).as_ref(), Some(&tx));
        assert!(cache.lookup(tx.hash, &b).is_none());
        assert!(cache.lookup(H256::zero(), &a).is_none());
        assert!(SignedAdmission::decode(signed(3, vec![1])?)?.1.is_none());
        assert!(SignedAdmission::decode(vec![0x80]).is_err());
        let mut entries = cache.0.lock().unwrap();
        entries.insert(SignedAdmission::decode(a.clone())?.1.unwrap(), 1);
        assert_eq!(entries.order.len(), 1);
        assert!(entries.by_hash.contains(&tx.hash));
        for raw in [a.clone(), b] {
            entries.insert(SignedAdmission::decode(raw)?.1.unwrap(), 1);
        }
        assert_eq!(entries.order.len(), 1);
        assert_eq!(entries.by_hash.len(), 1);
        drop(entries);
        assert!(cache.lookup(tx.hash, &a).is_none());
        Ok(())
    }
}
