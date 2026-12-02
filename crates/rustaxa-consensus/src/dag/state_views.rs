//! Reads authoritative DAG frontier, counters and block indexes.

use super::*;

impl DagManagerState {
    /// Returns true when the total DAG mirror contains `hash`.
    pub fn has_vertex(&self, hash: H256) -> bool {
        self.total_dag.has_vertex(hash)
    }

    /// Returns reference metadata for pivot/tip validation from Rust state.
    pub fn reference_metadata(&self, hash: H256) -> DagReferenceMetadata {
        match self.block_levels.get(&hash).copied() {
            Some(level) if self.total_dag.has_vertex(hash) => DagReferenceMetadata {
                hash,
                found: true,
                level,
            },
            _ => DagReferenceMetadata {
                hash,
                found: false,
                level: 0,
            },
        }
    }

    /// Returns non-finalized block hashes in deterministic order, excluding hashes
    /// already known by the caller.
    ///
    /// Output order is ascending block level, then ascending hash within each
    /// level. `known_hashes` is treated as a set and may include duplicates
    /// without changing output.
    pub fn select_non_finalized_hashes_excluding_known(&self, known_hashes: &[H256]) -> Vec<H256> {
        let known = known_hashes.iter().copied().collect::<BTreeSet<_>>();
        self.non_finalized_blocks
            .values()
            .flat_map(|level_blocks| level_blocks.iter())
            .filter(|hash| !known.contains(hash))
            .copied()
            .collect()
    }

    /// Validates pivot/tip availability and level for a block using Rust state.
    pub fn validate_pivot_tips(
        &self,
        block_level: u64,
        pivot: H256,
        tips: &[H256],
    ) -> DagPivotTipsValidation {
        let pivot = self.reference_metadata(pivot);
        let tips = tips
            .iter()
            .map(|tip| self.reference_metadata(*tip))
            .collect::<Vec<_>>();
        validate_pivot_tips_metadata(block_level, pivot, &tips)
    }

    /// Computes DAG order for `anchor` from the Rust non-finalized index.
    pub fn compute_order(&self, anchor: H256) -> Option<Vec<H256>> {
        self.total_dag
            .compute_order(anchor, &self.non_finalized_blocks)
    }

    /// Returns the pivot ghost path from an explicit source.
    pub fn ghost_path(&self, source: H256) -> Vec<H256> {
        self.pivot_tree.ghost_path(source)
    }

    /// Returns the pivot ghost path from the current anchor.
    pub fn anchor_ghost_path(&self) -> Vec<H256> {
        self.pivot_tree.ghost_path(self.anchor)
    }

    /// Returns the cached frontier derived from current Rust graph state.
    pub fn frontier(&self) -> &DagFrontier {
        &self.frontier
    }

    /// Returns graph facts needed by the DAG proposer before live transaction selection.
    ///
    /// Output fields are derived from the Rust DAG mirror so the proposer does not perform C++ `DagBlock` lookups for
    /// frontier level, anchor, or non-finalized pressure checks. Missing frontier metadata intentionally maps to level
    /// `0`, matching the legacy proposer fallback and allowing callers to reject later through existing validation.
    pub fn proposer_frontier_facts(&self) -> DagProposerFrontierFacts {
        let mut max_frontier_level = self.reference_metadata(self.frontier.pivot).level;
        for tip in &self.frontier.tips {
            max_frontier_level = max_frontier_level.max(self.reference_metadata(*tip).level);
        }
        let (_, non_finalized_block_count) = self.non_finalized_blocks_size();

        DagProposerFrontierFacts {
            frontier: self.frontier.clone(),
            propose_level: max_frontier_level.saturating_add(1),
            anchor: self.anchor,
            non_finalized_block_count,
            non_finalized_min_difficulty: self.non_finalized_min_difficulty,
        }
    }

    /// Returns graphviz output for the total DAG when `pivot_tree == false`,
    /// otherwise for the pivot tree.
    pub fn graphviz_dot(&self, pivot_tree: bool) -> String {
        if pivot_tree {
            self.pivot_tree.graphviz_dot()
        } else {
            self.total_dag.graphviz_dot()
        }
    }

    /// Returns the persisted old/current anchors mirrored in Rust state.
    pub fn anchors(&self) -> (H256, H256) {
        (self.old_anchor, self.anchor)
    }

    /// Returns the current anchor hash.
    pub fn anchor(&self) -> H256 {
        self.anchor
    }

    /// Returns the previous anchor hash.
    pub fn old_anchor(&self) -> H256 {
        self.old_anchor
    }

    /// Returns the latest finalized PBFT period mirrored in Rust state.
    pub fn period(&self) -> u64 {
        self.period
    }

    /// Returns the max non-finalized DAG level mirrored in Rust state.
    pub fn max_level(&self) -> u64 {
        self.max_level
    }

    /// Returns the configured DAG expiry limit.
    pub fn dag_expiry_limit(&self) -> u32 {
        self.dag_expiry_limit
    }

    /// Returns the currently active DAG expiry level.
    pub fn dag_expiry_level(&self) -> u64 {
        self.dag_expiry_level
    }

    /// Alias accessor for current DAG expiry level.
    pub fn expiry_level(&self) -> u64 {
        self.dag_expiry_level
    }

    /// Returns the current non-finalized minimum difficulty.
    pub fn non_finalized_min_difficulty(&self) -> u32 {
        self.non_finalized_min_difficulty
    }

    /// Optional minimum difficulty for non-finalized blocks.
    pub fn min_difficulty(&self) -> Option<u32> {
        (self.non_finalized_min_difficulty != u32::MAX).then_some(self.non_finalized_min_difficulty)
    }

    /// Returns total graph vertex count.
    pub fn vertex_count(&self) -> usize {
        self.total_dag.vertex_count()
    }

    /// Returns total graph edge count.
    pub fn edge_count(&self) -> usize {
        self.total_dag.edge_count()
    }

    /// Returns non-finalized levels and hashes in deterministic order.
    pub fn non_finalized_blocks(&self) -> &BTreeMap<u64, BTreeSet<H256>> {
        &self.non_finalized_blocks
    }

    /// Per-block level lookup map for current anchor and non-finalized blocks.
    pub fn block_levels(&self) -> &BTreeMap<H256, u64> {
        &self.block_levels
    }

    /// Read-only access to total DAG mirror.
    pub fn total_dag(&self) -> &DagGraph {
        &self.total_dag
    }

    /// Read-only access to pivot-tree DAG mirror.
    pub fn pivot_tree(&self) -> &DagGraph {
        &self.pivot_tree
    }

    /// Returns `(number of levels, number of blocks)` for non-finalized state.
    pub fn non_finalized_blocks_size(&self) -> (usize, usize) {
        (
            self.non_finalized_blocks.len(),
            self.non_finalized_blocks.values().map(BTreeSet::len).sum(),
        )
    }
}
