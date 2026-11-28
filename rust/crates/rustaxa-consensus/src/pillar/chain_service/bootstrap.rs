//! Restores the pillar snapshot and derives startup readiness and anchor facts.

use super::*;

/// Durable pillar rows used to reconstruct the C++ manager during startup.
///
/// Missing rows are returned as empty canonical-byte vectors. The period-data
/// row, when needed, is selected from `latest_finalized.period + 1`; malformed
/// restored state and period overflow are returned as errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PillarChainStartupBootstrap {
    pub own_vote_rlp: Vec<u8>,
    pub current_block_data_rlp: Vec<u8>,
    pub latest_pillar_votes_period_data_rlp: Vec<u8>,
}

/// Current-anchor decision enriched with the exact sampled native snapshot.
///
/// The generation lets callers bind later work to the decision. A missing
/// anchor is represented by `current_anchor: None`, while the planner status
/// retains the operation-specific reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillarCurrentAnchorDecisionResult {
    pub plan: PillarCurrentAnchorDecisionPlan,
    pub current_anchor: Option<PillarCurrentAnchor>,
    pub anchor_generation: u64,
}

/// Decodes and validates canonical persisted pillar snapshot rows.
///
/// Production construction uses [`PillarChainService::restore`]. Malformed RLP,
/// noncanonical bytes, and an inconsistent current/latest relationship fail
/// without publishing state.
pub(super) fn decode_pillar_chain_snapshot(
    current_data_rlp: Vec<u8>,
    latest_finalized_block_rlp: Vec<u8>,
    generation: u64,
) -> Result<PillarChainStateSnapshot> {
    let latest_finalized_block = if latest_finalized_block_rlp.is_empty() {
        None
    } else {
        let block = PillarBlock::decode_rlp(&latest_finalized_block_rlp)?;
        ensure!(
            block.encode_rlp() == latest_finalized_block_rlp,
            "latest finalized pillar block must use canonical RLP"
        );
        Some(block)
    };
    if current_data_rlp.is_empty() {
        return Ok(PillarChainStateSnapshot {
            anchor: None,
            current_data_rlp,
            current_block_rlp: Vec::new(),
            latest_finalized_block,
            latest_finalized_block_rlp,
            generation,
        });
    }
    let decoded = CurrentPillarBlockDataDb::decode_rlp(&current_data_rlp)?;
    ensure!(
        decoded.encode_rlp() == current_data_rlp,
        "current pillar block data must use canonical RLP"
    );
    let snapshot = PillarChainStateSnapshot {
        anchor: Some(PillarCurrentAnchor {
            period: decoded.pillar_block.period,
            hash: decoded.pillar_block.hash(),
        }),
        current_block_rlp: decoded.pillar_block.encode_rlp(),
        current_data_rlp,
        latest_finalized_block,
        latest_finalized_block_rlp,
        generation,
    };
    validate_current_latest_relationship(&snapshot)?;
    Ok(snapshot)
}

fn validate_current_latest_relationship(snapshot: &PillarChainStateSnapshot) -> Result<()> {
    let Some(current) = snapshot.anchor else {
        return Ok(());
    };
    let Some(latest) = &snapshot.latest_finalized_block else {
        return Ok(());
    };
    if current.period < latest.period {
        bail!("PILLAR_ANCHOR_LATEST_AHEAD_OF_CURRENT");
    }
    if current.period == latest.period {
        ensure!(
            current.hash == latest.hash(),
            "PILLAR_ANCHOR_CURRENT_LATEST_HASH_MISMATCH"
        );
        return Ok(());
    }
    ensure!(
        CurrentPillarBlockDataDb::decode_rlp(&snapshot.current_data_rlp)?
            .pillar_block
            .previous_pillar_block_hash
            == latest.hash(),
        "PILLAR_ANCHOR_BROKEN_SUCCESSOR_PREVIOUS_HASH"
    );
    Ok(())
}

impl PillarChainService {
    /// Restores native pillar state from shared Rust storage in pending state.
    pub fn restore(storage: Arc<Storage>) -> Result<Self> {
        let current_data_rlp = load_current_pillar_block_data_storage(storage.as_ref())?;
        let latest_finalized_block_rlp = load_latest_pillar_block_storage(storage.as_ref())?;
        let snapshot =
            decode_pillar_chain_snapshot(current_data_rlp, latest_finalized_block_rlp, 0)
                .context("restore current pillar anchor snapshot")?;
        let mut state = PillarChainState {
            storage,
            votes: PillarVotes::new(),
            current_anchor: RwLock::new(snapshot),
            single_vote_preparations: Mutex::new(SingleVotePreparationRegistry::default()),
            pillar_block_finalization_preparations: Mutex::new(HashMap::new()),
            next_pillar_block_finalization_preparation_token: 0,
        };
        {
            let snapshot = state
                .current_anchor
                .read()
                .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
            if let Some(latest) = &snapshot.latest_finalized_block {
                state.votes.erase_votes(latest.period.saturating_add(1));
            }
        }
        Ok(Self {
            state: Arc::new(Mutex::new(state)),
            readiness: PbftServiceReadiness::pending(),
        })
    }

    /// Reports whether startup restoration/replay has been published complete.
    pub fn is_ready(&self) -> bool {
        self.readiness.is_ready()
    }

    /// Publishes the monotonic pillar bootstrap transition.
    pub fn mark_ready(&self) {
        self.readiness.mark_ready();
    }

    /// Completes startup bootstrap after proving the pending state is lockable.
    ///
    /// This preserves the durable-before-publish lifecycle contract: mutex
    /// poisoning fails without publishing readiness, while success performs the
    /// monotonic release-store transition used by all later live operations.
    pub fn complete_bootstrap(&self) -> Result<()> {
        drop(self.lock(false)?);
        self.mark_ready();
        Ok(())
    }

    /// Loads the durable rows needed by startup reconstruction.
    ///
    /// This is the only task API that intentionally accepts pending readiness.
    /// The current row comes from the validated restored snapshot. If a latest
    /// finalized block exists, its successor period selects the opaque PBFT
    /// period-data row; checked overflow and storage errors abort bootstrap.
    pub fn load_startup_bootstrap(&self) -> Result<PillarChainStartupBootstrap> {
        let state = self.lock(false)?;
        let own_vote_rlp = load_own_pillar_block_vote_storage(state.storage.as_ref())?;
        let snapshot = state
            .current_anchor
            .read()
            .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
        let current_block_data_rlp = snapshot.current_data_rlp.clone();
        let latest_pillar_votes_period_data_rlp =
            if let Some(latest_block) = &snapshot.latest_finalized_block {
                let vote_period = latest_block
                    .period
                    .checked_add(1)
                    .ok_or_else(|| anyhow!("latest pillar block period overflow"))?;
                load_pillar_period_data_storage(state.storage.as_ref(), vote_period)?
            } else {
                Vec::new()
            };
        Ok(PillarChainStartupBootstrap {
            own_vote_rlp,
            current_block_data_rlp,
            latest_pillar_votes_period_data_rlp,
        })
    }

    /// Plans one current-anchor task against a single ready snapshot.
    ///
    /// The native operation enum rejects no tags because FFI tag validation
    /// belongs in the bridge. The result always carries the sampled anchor and
    /// generation, including terminal missing/mismatch outcomes.
    pub fn plan_current_anchor_decision(
        &self,
        request: PillarCurrentAnchorDecisionRequest,
    ) -> Result<PillarCurrentAnchorDecisionResult> {
        let state = self.lock(true)?;
        let snapshot = state
            .current_anchor
            .read()
            .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
        Ok(PillarCurrentAnchorDecisionResult {
            plan: plan_pillar_current_anchor_decision(snapshot.anchor, request),
            current_anchor: snapshot.anchor,
            anchor_generation: snapshot.generation,
        })
    }
}
