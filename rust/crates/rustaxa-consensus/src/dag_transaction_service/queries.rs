//! Reads canonical DAG blocks, references, frontier and live indexes.

use super::*;

/// Root used when reading a deterministic GHOST path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DagGhostPathRoot {
    /// Begin at one explicit DAG block.
    Block(H256),
    /// Begin at the current finalized anchor.
    CurrentAnchor,
}

/// Native graph projection requested for diagnostic GraphViz rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DagGraphView {
    /// Render the complete live DAG.
    Complete,
    /// Render only the selected pivot tree.
    PivotTree,
}

/// Pair of finalized DAG anchors observed under one native lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DagAnchors {
    /// Previous finalized anchor.
    pub old: H256,
    /// Current finalized anchor.
    pub current: H256,
}

/// Lock-consistent status of the native DAG graph and finalization head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DagRuntimeStatus {
    /// Number of vertices in the live in-memory graph.
    pub vertex_count: u64,
    /// Number of directed edges in the live in-memory graph.
    pub edge_count: u64,
    /// Highest level represented by the live graph.
    pub max_level: u64,
    /// Latest finalized PBFT period reflected by DAG state.
    pub period: u64,
    /// Previous and current finalized DAG anchors.
    pub anchors: DagAnchors,
    /// Lowest currently retained DAG level.
    pub expiry_level: u64,
    /// Number of non-empty non-finalized DAG levels.
    pub non_finalized_levels: u64,
    /// Total live non-finalized DAG blocks.
    pub non_finalized_blocks: u64,
}

/// Non-finalized hashes stored at one DAG level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DagLevelHashes {
    /// DAG level shared by every returned hash.
    pub level: u64,
    /// Deterministically ordered hashes at this level.
    pub hashes: Vec<H256>,
}

/// Complete non-finalized level index observed under one native lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DagNonFinalizedIndex {
    /// Ascending level entries containing ordered block hashes.
    pub levels: Vec<DagLevelHashes>,
}

/// Compact non-finalized pressure facts observed under one native lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DagNonFinalizedSummary {
    /// Number of non-empty levels.
    pub levels: u64,
    /// Total number of non-finalized blocks.
    pub blocks: u64,
}

impl DagTransactionService {
    /// Validates a candidate level against pivot and tip metadata.
    ///
    /// Live graph metadata is preferred and canonical storage is the fallback.
    /// Missing references are returned in deterministic pivot-then-tip order as
    /// a successful rejection result. Lock, storage, or decode failures return
    /// an error and no native guard escapes the call.
    pub fn dag_validate_references(
        &self,
        block_level: u64,
        pivot: H256,
        tips: Vec<H256>,
    ) -> Result<DagPivotTipsValidation> {
        self.dag
            .runtime_validate_pivot_tips(block_level, pivot, tips)
    }

    /// Builds one lock-consistent non-finalized synchronization snapshot.
    ///
    /// `known_hashes` are excluded before canonical block and transaction
    /// payloads are loaded. Block order and first-seen transaction order are
    /// preserved; missing transactions remain explicit successful lookups.
    /// Lock, storage, or decode failures abort the complete snapshot.
    pub fn dag_non_finalized_sync(
        &self,
        known_hashes: Vec<H256>,
    ) -> Result<DagRuntimeNonFinalizedSyncPayload> {
        self.dag.runtime_non_finalized_sync_payload(known_hashes)
    }

    /// Computes deterministic DAG order for one anchor.
    ///
    /// Unknown or non-orderable anchors return `None`; a known empty order is
    /// `Some(Vec::new())`. The returned hashes are owned and the native lock is
    /// released before return.
    pub fn dag_order(&self, anchor: H256) -> Result<Option<Vec<H256>>> {
        self.dag.runtime_compute_order(anchor)
    }

    /// Loads one canonical DAG block for an exact FinalChain execution leaf.
    ///
    /// Startup replay uses this task only for the PBFT pivot anchor. Missing
    /// rows stay explicit; no DAG guard or storage handle crosses the caller.
    pub(crate) fn canonical_dag_block_rlp(&self, hash: H256) -> Result<Option<Vec<u8>>> {
        let storage = {
            let dag = self.lock_dag()?;
            Arc::clone(&dag.storage)
        };
        storage
            .dag()
            .by_hash_rlp_optional(hash)
            .context("CONSENSUS_STARTUP_ANCHOR_DAG_BLOCK_LOAD")
    }

    /// Resolves the exact non-finalized transaction payloads referenced by one canonical DAG block.
    ///
    /// The supplied block bytes must match native storage. Transactions retain block order; a missing
    /// non-finalized payload aborts the operation so transport never publishes a partial DAG packet.
    pub(crate) fn dag_block_egress_transactions(
        &self,
        hash: H256,
        block_rlp: &[u8],
    ) -> Result<Vec<TransactionGossipEntry>> {
        let canonical = self
            .canonical_dag_block_rlp(hash)?
            .ok_or_else(|| anyhow::anyhow!("NETWORK_EGRESS_DAG_BLOCK_MISSING"))?;
        ensure!(
            canonical == block_rlp,
            "NETWORK_EGRESS_DAG_BLOCK_IDENTITY_MISMATCH"
        );
        let hashes = dag_block_transaction_hashes(block_rlp)?;
        let requests = hashes
            .iter()
            .enumerate()
            .map(
                |(input_index, hash)| TransactionServiceTransactionViewRequest {
                    input_index: input_index as u64,
                    hash: hash.to_fixed_bytes(),
                },
            )
            .collect();
        let views = self.transaction.non_finalized_transaction_views(requests)?;
        hashes
            .into_iter()
            .zip(views)
            .map(|(hash, view)| {
                ensure!(view.found, "NETWORK_EGRESS_DAG_TRANSACTION_MISSING");
                Ok(TransactionGossipEntry {
                    hash,
                    transaction_rlp: view.tx_rlp,
                })
            })
            .collect()
    }

    /// Returns an owned pivot-and-tips frontier from one native lock epoch.
    ///
    /// Tip order is the canonical order maintained by `DagManagerState`.
    /// Poisoned lock state returns the stable native DAG lock error.
    pub fn dag_frontier(&self) -> Result<DagFrontier> {
        self.dag.runtime_frontier()
    }

    /// Returns a GHOST path rooted at an explicit block or current anchor.
    ///
    /// The complete path is owned by the caller after the native lock is
    /// released. Unknown explicit roots preserve `DagManagerState` semantics
    /// and return an empty path rather than a storage error.
    pub fn dag_ghost_path(&self, root: DagGhostPathRoot) -> Result<Vec<H256>> {
        match root {
            DagGhostPathRoot::Block(source) => self.dag.runtime_ghost_path(source),
            DagGhostPathRoot::CurrentAnchor => self.dag.runtime_anchor_ghost_path(),
        }
    }

    pub(crate) const fn dag_genesis_hash(&self) -> H256 {
        self.dag.genesis_hash()
    }

    /// Renders one deterministic diagnostic graph projection.
    ///
    /// The selected complete or pivot-tree view is rendered while holding the
    /// native lock and returned as owned GraphViz text. The task performs no
    /// storage writes; poisoned lock state is returned as an error.
    pub fn dag_graphviz(&self, view: DagGraphView) -> Result<String> {
        self.dag
            .runtime_graphviz_dot(matches!(view, DagGraphView::PivotTree))
    }

    /// Returns graph, finalization, anchor, and expiry facts from one lock epoch.
    ///
    /// Counts are widened to stable `u64` domain values. Conversion overflow is
    /// reported as an error and no partial status is returned.
    pub fn dag_runtime_status(&self) -> Result<DagRuntimeStatus> {
        let dag = self.lock_dag()?;
        let (old, current) = dag.state.anchors();
        let (non_finalized_levels, non_finalized_blocks) = dag.state.non_finalized_blocks_size();
        Ok(DagRuntimeStatus {
            vertex_count: u64::try_from(dag.state.vertex_count())
                .context("DAG_RUNTIME_VERTEX_COUNT_OVERFLOW")?,
            edge_count: u64::try_from(dag.state.edge_count())
                .context("DAG_RUNTIME_EDGE_COUNT_OVERFLOW")?,
            max_level: dag.state.max_level(),
            period: dag.state.period(),
            anchors: DagAnchors { old, current },
            expiry_level: dag.state.dag_expiry_level(),
            non_finalized_levels: u64::try_from(non_finalized_levels)
                .context("DAG_RUNTIME_LEVEL_COUNT_OVERFLOW")?,
            non_finalized_blocks: u64::try_from(non_finalized_blocks)
                .context("DAG_RUNTIME_BLOCK_COUNT_OVERFLOW")?,
        })
    }

    /// Returns the complete ordered non-finalized level index from one lock epoch.
    pub fn dag_non_finalized_index(&self) -> Result<DagNonFinalizedIndex> {
        let dag = self.lock_dag()?;
        Ok(DagNonFinalizedIndex {
            levels: dag
                .state
                .non_finalized_blocks()
                .iter()
                .map(|(level, hashes)| DagLevelHashes {
                    level: *level,
                    hashes: hashes.iter().copied().collect(),
                })
                .collect(),
        })
    }

    /// Returns non-finalized pressure counters from one lock epoch.
    pub fn dag_non_finalized_summary(&self) -> Result<DagNonFinalizedSummary> {
        let dag = self.lock_dag()?;
        let (levels, blocks) = dag.state.non_finalized_blocks_size();
        Ok(DagNonFinalizedSummary {
            levels: u64::try_from(levels).context("DAG_RUNTIME_LEVEL_COUNT_OVERFLOW")?,
            blocks: u64::try_from(blocks).context("DAG_RUNTIME_BLOCK_COUNT_OVERFLOW")?,
        })
    }

    /// Checks block membership in live state or canonical storage.
    ///
    /// Live graph membership returns immediately. Missing storage entries return
    /// `false`; lock or storage failures return an error.
    pub fn dag_is_block_known(&self, hash: H256) -> Result<bool> {
        self.dag.runtime_is_block_known(hash)
    }

    /// Loads one canonical DAG block payload from native storage.
    ///
    /// Missing blocks return `found = false` with an empty payload. Storage or
    /// decode failures return an error.
    pub fn dag_load_block(&self, hash: H256) -> Result<DagBlockStorageLookup> {
        self.dag.runtime_load_block(hash)
    }

    /// Selects proposer tips from storage-backed candidate metadata.
    ///
    /// The native planner owns sender recovery, proposer grouping, level order,
    /// gas and maximum-tip limits, and missing-tip accounting. It returns owned
    /// selected hashes; malformed payloads or storage failures are errors.
    pub fn dag_select_proposer_tips(
        &self,
        input: DagProposerStorageTipSelectionInput,
    ) -> Result<DagProposerTipSelection> {
        self.dag.runtime_plan_proposer_tip_selection(input)
    }

    /// Resolves the canonical PBFT block hash for one finalized period.
    ///
    /// Missing period data returns `found = false`; malformed period data,
    /// storage failures, and lock poison are errors.
    pub fn dag_period_block_hash(&self, period: u64) -> Result<DagHashStorageLookup> {
        self.dag.runtime_period_block_hash(period)
    }

    /// Reads persisted DAG block and edge counters from canonical storage.
    ///
    /// Both counters are returned from one storage read task. Lock or storage
    /// failures return an error and no partial counters are exposed.
    pub fn dag_persistence_counters(&self) -> Result<DagPersistenceCounters> {
        self.dag.runtime_persistence_counters()
    }
}
