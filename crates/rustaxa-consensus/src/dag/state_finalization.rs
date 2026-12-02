//! Advances finalized DAG anchors and expires dependent graph entries.

use super::*;

impl DagManagerState {
    /// Applies one finalized DAG order update and transitions to the next
    /// period/anchor.
    ///
    /// Inputs:
    /// - `new_anchor`: anchor hash for the new period (must be nonzero).
    /// - `new_period`: expected to be exactly `period + 1`.
    /// - `finalized_order`: hashes finalized by this period.
    /// - `new_anchor_level`: storage-resolved level for `new_anchor`.
    ///
    /// Output:
    /// - a deterministic finalization plan containing the legacy-compatible
    ///   finalized count and side-effect hashes for the runtime boundary.
    ///
    /// Behavior:
    /// - updates `old_anchor`, `anchor`, and `period`
    /// - removes finalized blocks from level indexes and block metadata
    /// - advances expiry level from the anchor level
    /// - removes non-finalized blocks that expired directly or through an
    ///   expired pivot/tip dependency
    /// - rebuilds DAG graphs and frontier from remaining non-finalized blocks
    pub fn set_finalized_order(
        &mut self,
        new_anchor: H256,
        new_period: u64,
        finalized_order: &[H256],
        new_anchor_level: u64,
    ) -> Result<DagManagerFinalizationPlan> {
        ensure!(new_anchor != H256::zero(), "new anchor must be nonzero");
        ensure!(
            new_period == self.period.saturating_add(1),
            "DAG_MANAGER_FINALIZATION_INVALID_PERIOD: expected {}, got {}",
            self.period.saturating_add(1),
            new_period
        );

        let previous_non_finalized = self
            .non_finalized_blocks
            .values()
            .flatten()
            .copied()
            .collect::<BTreeSet<_>>();

        let previous_period = self.period;
        let previous_anchor = self.anchor;

        let mut finalized = BTreeSet::new();
        let mut counter_update_hashes = Vec::new();
        for hash in finalized_order {
            if finalized.insert(*hash) && !previous_non_finalized.contains(hash) {
                counter_update_hashes.push(*hash);
            }
        }
        ensure!(
            finalized.contains(&new_anchor),
            "DAG_MANAGER_FINALIZATION_ANCHOR_NOT_IN_ORDER: anchor {:?} missing from finalized order",
            new_anchor
        );

        for hash in &finalized {
            self.remove_non_finalized_block_metadata(*hash);
        }
        if new_anchor_level > u64::from(self.dag_expiry_limit) {
            self.dag_expiry_level = new_anchor_level - u64::from(self.dag_expiry_limit);
        }

        let remaining_hashes = self
            .non_finalized_blocks
            .values()
            .flatten()
            .copied()
            .collect::<Vec<_>>();
        let mut remaining_set = BTreeSet::new();
        for hash in &remaining_hashes {
            remaining_set.insert(*hash);
        }

        let mut references = BTreeMap::new();
        for hash in &remaining_hashes {
            let Some(block) = self.blocks.get(hash) else {
                continue;
            };
            for ref_hash in std::iter::once(block.pivot).chain(block.tips.iter().copied()) {
                if remaining_set.contains(&ref_hash) {
                    references
                        .entry(ref_hash)
                        .or_insert_with(BTreeSet::new)
                        .insert(*hash);
                }
            }
        }

        let mut expired = BTreeSet::new();
        let mut expired_hashes = Vec::new();
        let mut queue = VecDeque::new();
        for hash in remaining_hashes.iter() {
            let Some(block) = self.blocks.get(hash) else {
                continue;
            };
            if block.level < self.dag_expiry_level {
                expired.insert(*hash);
                queue.push_back(*hash);
                expired_hashes.push(*hash);
            }
        }
        while let Some(expired_hash) = queue.pop_front() {
            if let Some(dependents) = references.get(&expired_hash) {
                for dependent in dependents {
                    if expired.insert(*dependent) {
                        queue.push_back(*dependent);
                        expired_hashes.push(*dependent);
                    }
                }
            }
        }
        for hash in &expired_hashes {
            self.remove_non_finalized_block_metadata(*hash);
        }

        self.old_anchor = self.anchor;
        self.anchor = new_anchor;
        self.period = new_period;
        self.block_levels.clear();
        self.block_levels.insert(self.anchor, new_anchor_level);
        for block in self.blocks.values() {
            self.block_levels.insert(block.hash, block.level);
        }
        self.rebuild_graphs_from_records()?;
        self.refresh_non_finalized_min_difficulty();
        self.frontier = self.compute_frontier();
        let remaining_hashes = self
            .non_finalized_blocks
            .values()
            .flatten()
            .copied()
            .collect::<Vec<_>>();

        Ok(DagManagerFinalizationPlan {
            previous_period,
            new_period,
            previous_anchor,
            current_anchor: new_anchor,
            finalized_count: finalized.len(),
            dag_expiry_level: self.dag_expiry_level,
            counter_update_hashes,
            expired_hashes,
            remaining_hashes,
        })
    }

    /// Advances the finalized period for an empty PBFT block.
    ///
    /// Inputs:
    /// - `new_period`: expected to be exactly `period + 1`.
    ///
    /// Behavior:
    /// - updates only the latest period, preserving current and previous
    ///   anchors because a null-anchor PBFT block does not finalize a new DAG
    ///   anchor in the legacy manager.
    ///
    /// Errors:
    /// - returns an error when the transition is not exactly sequential.
    pub fn advance_empty_period(&mut self, new_period: u64) -> Result<()> {
        ensure!(
            new_period == self.period.saturating_add(1),
            "invalid period transition: expected {}, got {}",
            self.period.saturating_add(1),
            new_period
        );
        self.period = new_period;
        Ok(())
    }

    fn remove_non_finalized_block_metadata(&mut self, hash: H256) {
        self.blocks.remove(&hash);
        if let Some(level) = self.block_levels.remove(&hash) {
            let remove_level_entry = self
                .non_finalized_blocks
                .get_mut(&level)
                .map(|hashes| {
                    hashes.remove(&hash);
                    hashes.is_empty()
                })
                .unwrap_or(false);
            if remove_level_entry {
                self.non_finalized_blocks.remove(&level);
            }
        }
    }

    fn rebuild_graphs_from_records(&mut self) -> Result<()> {
        self.total_dag.clear();
        self.pivot_tree.clear();
        self.total_dag
            .add_vertex_edges(self.anchor, H256::zero(), &[]);
        self.pivot_tree
            .add_vertex_edges(self.anchor, H256::zero(), &[]);

        for hash in self.non_finalized_blocks.values().flatten() {
            let block = self.blocks.get(hash).with_context(|| {
                format!("missing non-finalized block metadata for hash {hash:?}")
            })?;
            self.total_dag
                .add_vertex_edges(block.hash, block.pivot, &block.tips);
            self.pivot_tree
                .add_vertex_edges(block.hash, block.pivot, &[]);
        }
        Ok(())
    }
}
