//! The fingerprint selects a slot. Reuse requires identical block bytes
//! and proof inputs, including the proposal period and sortition parameters.

use crate::sortition::SortitionParams;
use ethereum_types::H256;
use std::sync::Mutex;

const SLOT_COUNT: usize = 128;
const MAX_BLOCK_BYTES: usize = 2_048;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ProofInputs {
    pub(super) block_level: u64,
    pub(super) proposal_period: u64,
    pub(super) proposal_period_hash: H256,
    pub(super) sortition_params: SortitionParams,
    pub(super) vote_count: u64,
    pub(super) max_vote_count: u64,
    pub(super) vrf_public_key: [u8; 32],
}

struct VerifiedProof {
    block_rlp: Box<[u8]>,
    inputs: ProofInputs,
}

/// Retains at most 256 KiB of exact block bytes in fixed slots for this service.
pub(in crate::dag_transaction_service) struct ProofCache {
    slots: Mutex<[Option<VerifiedProof>; SLOT_COUNT]>,
}

impl Default for ProofCache {
    fn default() -> Self {
        Self {
            slots: Mutex::new(std::array::from_fn(|_| None)),
        }
    }
}

impl ProofCache {
    pub(super) fn contains(
        &self,
        fingerprint: [u8; 32],
        block_rlp: &[u8],
        inputs: &ProofInputs,
    ) -> bool {
        if block_rlp.len() > MAX_BLOCK_BYTES {
            return false;
        }
        let slots = self.slots.lock().unwrap_or_else(|error| error.into_inner());
        slots[slot_index(fingerprint)]
            .as_ref()
            .is_some_and(|entry| entry.inputs == *inputs && entry.block_rlp.as_ref() == block_rlp)
    }

    pub(super) fn remember(&self, fingerprint: [u8; 32], block_rlp: Vec<u8>, inputs: ProofInputs) {
        if block_rlp.len() > MAX_BLOCK_BYTES {
            return;
        }
        let entry = VerifiedProof {
            block_rlp: block_rlp.into_boxed_slice(),
            inputs,
        };
        let evicted = self.slots.lock().unwrap_or_else(|error| error.into_inner())
            [slot_index(fingerprint)]
        .replace(entry);
        drop(evicted);
    }
}

fn slot_index(fingerprint: [u8; 32]) -> usize {
    usize::from(fingerprint[0]) % SLOT_COUNT
}

#[cfg(test)]
mod tests;
