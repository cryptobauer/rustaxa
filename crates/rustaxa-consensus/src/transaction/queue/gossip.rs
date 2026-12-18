//! Skip a nonce prefix only while every participating session still knows it.

use super::*;
use std::sync::Arc;

/// One transport knowledge set. Removing a hash invalidates any queue
/// progress based on this set. A replacement session starts with a new set.
#[derive(Default)]
pub struct PeerKnowledge {
    hashes: HashSet<[u8; 32]>,
    generation: Arc<()>,
}

impl PeerKnowledge {
    /// Tests exact membership in this session.
    pub fn contains(&self, hash: &[u8; 32]) -> bool {
        self.hashes.contains(hash)
    }

    /// Records a known object. Returns true for a new hash.
    pub fn insert(&mut self, hash: [u8; 32]) -> bool {
        self.hashes.insert(hash)
    }

    /// Invalidates shared progress once per eviction batch.
    pub fn remove(&mut self, hash: &[u8; 32]) {
        if self.hashes.remove(hash) {
            Arc::make_mut(&mut self.generation);
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct GossipProgress {
    generations: Vec<Arc<()>>,
    through: HashMap<H160, U256>,
}

impl GossipProgress {
    pub(super) fn refresh(&mut self, peers: &[&PeerKnowledge]) {
        if peers.len() != self.generations.len()
            || peers
                .iter()
                .zip(&self.generations)
                .any(|(p, g)| !Arc::ptr_eq(&p.generation, g))
        {
            self.through.clear();
            self.generations = peers.iter().map(|p| p.generation.clone()).collect();
        }
    }

    pub(super) fn through(&self, sender: &H160) -> Option<U256> {
        self.through.get(sender).copied()
    }

    pub(super) fn forget(&mut self, sender: &H160) {
        self.through.remove(sender);
    }

    /// The first unknown nonce stays eligible for retry until the transport
    /// confirms knowledge. Preparing a packet never advances past it.
    pub(super) fn trim(
        &mut self,
        group: &mut Vec<&TransactionQueueEntry>,
        peers: &[&PeerKnowledge],
    ) -> bool {
        let count = group
            .iter()
            .take_while(|e| peers.iter().all(|p| p.contains(&e.hash.0)))
            .count();
        if count != 0 {
            let last = group[count - 1];
            self.through.insert(last.sender, last.nonce);
            group.drain(..count);
        }
        !group.is_empty()
    }
}

#[cfg(test)]
mod tests;
