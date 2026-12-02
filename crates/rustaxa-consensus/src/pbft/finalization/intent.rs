//! Plans candidate acceptance and finalization intent.

use super::*;

/// Null-anchor / anchored status reported in a planner plan.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftFinalizationAnchor {
    /// PBFT block has `kNullBlockHash` anchor and should follow null-anchor
    /// finalization semantics.
    Null,
    /// PBFT block has a concrete DAG pivot anchor hash.
    Anchored,
    /// Input encoded an unknown anchor code while coming from bridge payloads.
    Unknown,
}

impl PbftFinalizationAnchor {
    /// Stable bridge code for C++.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Null => 0,
            Self::Anchored => 1,
            Self::Unknown => 255,
        }
    }

    /// Decodes a bridge code from C++.
    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Null,
            1 => Self::Anchored,
            _ => Self::Unknown,
        }
    }
}

/// Finalization status result codes used by both Rust and C++.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftFinalizationStatus {
    /// The block is accepted for finalization execution.
    Accepted,
    /// Block is already present in chain / storage.
    BlockAlreadyInChain,
    /// Candidate is stale for the current head period and cannot be finalized.
    StalePeriod,
    /// The candidate prev hash mismatches chain head for a non-stale block.
    PreviousHashMismatch,
    /// A pillar-linked PBFT block requires pillar-finalization input that was not provided.
    PillarDependencyMissing,
    /// A non-duplicate finalization path was called without certified votes.
    EmptyCertVotes,
    /// The sample certified vote does not certify the PBFT block hash.
    CertVoteBlockMismatch,
    /// The caller omitted storage payload facts required for accepted writes.
    StorageFactsIncomplete,
    /// Internal contract error or impossible status in transport facts.
    ContractError,
    /// Unknown status code produced from legacy inputs.
    Unknown,
}

impl PbftFinalizationStatus {
    /// Stable bridge code for C++.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Accepted => 0,
            Self::BlockAlreadyInChain => 1,
            Self::StalePeriod => 2,
            Self::PreviousHashMismatch => 3,
            Self::PillarDependencyMissing => 4,
            Self::EmptyCertVotes => 5,
            Self::CertVoteBlockMismatch => 6,
            Self::StorageFactsIncomplete => 7,
            Self::ContractError => 255,
            Self::Unknown => 254,
        }
    }

    /// Decodes a bridge code from C++.
    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Accepted,
            1 => Self::BlockAlreadyInChain,
            2 => Self::StalePeriod,
            3 => Self::PreviousHashMismatch,
            4 => Self::PillarDependencyMissing,
            5 => Self::EmptyCertVotes,
            6 => Self::CertVoteBlockMismatch,
            7 => Self::StorageFactsIncomplete,
            255 => Self::ContractError,
            _ => Self::Unknown,
        }
    }
}

/// Minimal bounded cleanup intent for deterministic finalize-path side-effects.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftFinalizationCleanupIntent {
    /// Persist selected PBFT block metadata (`pbft_blocks` and PBFT head entry).
    pub persist_pbft_block_metadata: bool,
    /// Persist per-period reward vote state.
    pub reset_reward_votes: bool,
    /// Apply finalized DAG ordering/anchor changes for this block.
    pub set_dag_block_order: bool,
    /// Update sortition parameters for anchored PBFT finalization.
    pub update_sortition_params: bool,
    /// Update transaction manager finalized-transaction bookkeeping.
    pub update_finalized_transactions_status: bool,
    /// Update PBFT head runtime chain state.
    pub update_pbft_chain: bool,
    /// Clear one-period cache of anchored DAG order lookups.
    pub clear_anchor_dag_cache: bool,
    /// Execute final-chain finalize path for the block.
    pub finalize_final_chain: bool,
    /// Persist lambda/period bookkeeping for Cacti-era blocks.
    pub maybe_update_dynamic_lambda: bool,
    /// Advance PBFT manager consensus period.
    pub advance_period: bool,
    /// Run pillar post-processing after the period has advanced.
    pub process_pillar_block: bool,
}

impl PbftFinalizationCleanupIntent {
    const fn reject() -> Self {
        Self {
            persist_pbft_block_metadata: false,
            reset_reward_votes: false,
            set_dag_block_order: false,
            update_sortition_params: false,
            update_finalized_transactions_status: false,
            update_pbft_chain: false,
            clear_anchor_dag_cache: false,
            finalize_final_chain: false,
            maybe_update_dynamic_lambda: false,
            advance_period: false,
            process_pillar_block: false,
        }
    }
}

/// Input facts from C++ execute/finalize path.
#[derive(Debug, Clone)]
pub struct PbftFinalizationIntentFact {
    /// PBFT candidate block hash.
    pub block_hash: H256,
    /// PBFT head storage key used by legacy `addPbftHeadToBatch`.
    pub pbft_head_hash: H256,
    /// PBFT candidate period.
    pub block_period: u64,
    /// PBFT candidate prev hash.
    pub block_prev_hash: H256,
    /// Current chain head hash at intent time.
    pub chain_last_hash: H256,
    /// Current chain last period at intent time.
    pub chain_last_period: u64,
    /// True when `pbftBlock` is already in chain/storage.
    pub block_in_chain: bool,
    /// PBFT block pivot DAG anchor hash.
    pub pivot_dag_anchor_hash: H256,
    /// Block carries a Pillar block hash and therefore requires pillar-chain finalize.
    pub has_pillar_block: bool,
    /// Pillar finalization result supplied by C++ for this candidate.
    pub pillar_block_finalized: bool,
    /// C++ precomputed dynamic-lambda path requirement.
    pub request_dynamic_lambda_update: bool,
    /// Number of certified votes supplied for this non-duplicate finalization.
    pub cert_vote_count: u64,
    /// Sample certified-vote block hash.
    pub sample_cert_vote_block_hash: H256,
    /// Sample certified-vote period.
    pub sample_cert_vote_period: u64,
    /// Sample certified-vote round.
    pub sample_cert_vote_round: u64,
    /// Sample certified-vote step.
    pub sample_cert_vote_step: u64,
    /// Lambda used by this PBFT block round.
    pub block_lambda: u32,
    /// Whether storage already has the previous saved period lambda.
    pub last_saved_period_lambda_found: bool,
    /// Last saved period lambda when present.
    pub last_saved_period_lambda: u32,
    /// C++-computed Cacti-era blocks-per-year value for `block_lambda`.
    pub dynamic_blocks_per_year: u32,
    /// Rust dynamic-lambda planner post-adjust round counter.
    pub rounds_count_dynamic_lambda: u32,
    /// Rust dynamic-lambda planner post-adjust lambda.
    pub dynamic_lambda: u32,
    /// Genesis-configured pre-Cacti blocks-per-year value.
    pub dpos_blocks_per_year: u32,
    /// Legacy-compatible PBFT head payload for native Rust storage writes.
    pub pbft_head_payload: Vec<u8>,
    /// Canonical period-data RLP payload that native Rust storage will write.
    pub period_data_rlp: Vec<u8>,
    /// Ordered finalized DAG block hashes.
    pub ordered_dag_block_hashes: Vec<H256>,
    /// Ordered finalized transaction hashes after legacy nonce reordering.
    pub ordered_transaction_hashes: Vec<H256>,
    /// Whether this finalized period should create/process the next pillar block after advancing.
    pub process_pillar_block_after_advance: bool,
}

/// Deterministic finalization runtime intent returned to C++ for one certified PBFT
/// block path.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationPlan {
    /// True when this candidate should continue into C++ execute/finalize effects.
    pub finalize_block: bool,
    /// Null-anchor or anchored intent.
    pub anchor: PbftFinalizationAnchor,
    /// `db_->savePbftMgrStatus(PbftMgrStatus::ExecutedBlock, true)` intent.
    pub executed_pbft_block: bool,
    /// Cleanup intent flags for the caller.
    pub cleanup: PbftFinalizationCleanupIntent,
    /// Storage-write intent planned for Rust native persistence.
    pub storage_write_intent: PbftFinalizationStorageWriteIntent,
    /// Explicit status reason for telemetry and error-path handling.
    pub status: PbftFinalizationStatus,
}

impl PbftFinalizationPlan {
    fn accept(anchor: PbftFinalizationAnchor, fact: PbftFinalizationIntentFact) -> Self {
        let anchored = anchor == PbftFinalizationAnchor::Anchored;
        let persist_period_lambda = fact.request_dynamic_lambda_update
            && (!fact.last_saved_period_lambda_found
                || fact.last_saved_period_lambda != fact.block_lambda);
        let blocks_per_year = if fact.request_dynamic_lambda_update {
            fact.dynamic_blocks_per_year
        } else {
            fact.dpos_blocks_per_year
        };
        Self {
            finalize_block: true,
            anchor,
            executed_pbft_block: true,
            cleanup: PbftFinalizationCleanupIntent {
                persist_pbft_block_metadata: true,
                reset_reward_votes: true,
                set_dag_block_order: true,
                update_sortition_params: anchored,
                update_finalized_transactions_status: true,
                update_pbft_chain: true,
                clear_anchor_dag_cache: true,
                finalize_final_chain: true,
                maybe_update_dynamic_lambda: fact.request_dynamic_lambda_update,
                advance_period: true,
                process_pillar_block: fact.process_pillar_block_after_advance,
            },
            storage_write_intent: PbftFinalizationStorageWriteIntent {
                persist_pbft_head: true,
                persist_period_data: true,
                reset_reward_votes: true,
                update_sortition_params: anchored,
                apply_dynamic_lambda_update: fact.request_dynamic_lambda_update,
                persist_period_lambda,
                persist_executed_pbft_status: true,
                process_pillar_block: fact.process_pillar_block_after_advance,
                pbft_block_hash: fact.block_hash,
                pbft_head_hash: fact.pbft_head_hash,
                block_period: fact.block_period,
                null_anchor: anchor == PbftFinalizationAnchor::Null,
                anchor_hash: fact.pivot_dag_anchor_hash,
                reward_vote_period: fact.sample_cert_vote_period,
                reward_vote_round: fact.sample_cert_vote_round,
                reward_vote_step: fact.sample_cert_vote_step,
                reward_vote_block_hash: fact.sample_cert_vote_block_hash,
                period_lambda: fact.block_lambda,
                blocks_per_year,
                rounds_count_dynamic_lambda: fact.rounds_count_dynamic_lambda,
                dynamic_lambda: fact.dynamic_lambda,
                executed_pbft_status: true,
                pbft_head_payload: fact.pbft_head_payload,
                period_data_rlp: fact.period_data_rlp,
                dag_block_period_writes: positioned_hashes(fact.ordered_dag_block_hashes),
                transaction_location_writes: positioned_hashes(fact.ordered_transaction_hashes),
            },
            status: PbftFinalizationStatus::Accepted,
        }
    }

    fn reject(status: PbftFinalizationStatus, anchor: PbftFinalizationAnchor) -> Self {
        Self {
            finalize_block: false,
            anchor,
            executed_pbft_block: false,
            cleanup: PbftFinalizationCleanupIntent::reject(),
            storage_write_intent: PbftFinalizationStorageWriteIntent::reject(),
            status,
        }
    }
}

/// Builds a deterministic finalization plan from plain facts.
///
/// Ordering and contracts are intentionally side-effect-free:
/// - `block_in_chain` and stale/prev-hash conflicts reject without state change.
/// - pillar-linked blocks require explicit success from C++ pillar-domain checks.
/// - accepted plans mirror legacy non-null anchored cleanup behavior (`sortitionParamsManager`
///   update only for non-null anchors).
pub fn plan_pbft_finalization_intent(fact: PbftFinalizationIntentFact) -> PbftFinalizationPlan {
    let anchor = if fact.pivot_dag_anchor_hash.is_zero() {
        PbftFinalizationAnchor::Null
    } else {
        PbftFinalizationAnchor::Anchored
    };

    if fact.block_in_chain {
        return PbftFinalizationPlan::reject(PbftFinalizationStatus::BlockAlreadyInChain, anchor);
    }

    if fact.cert_vote_count == 0 {
        return PbftFinalizationPlan::reject(PbftFinalizationStatus::EmptyCertVotes, anchor);
    }

    if fact.sample_cert_vote_block_hash != fact.block_hash {
        return PbftFinalizationPlan::reject(PbftFinalizationStatus::CertVoteBlockMismatch, anchor);
    }

    if fact.pbft_head_payload.is_empty() || fact.period_data_rlp.is_empty() {
        return PbftFinalizationPlan::reject(
            PbftFinalizationStatus::StorageFactsIncomplete,
            anchor,
        );
    }

    if fact.block_prev_hash != fact.chain_last_hash && fact.block_period <= fact.chain_last_period {
        return PbftFinalizationPlan::reject(PbftFinalizationStatus::StalePeriod, anchor);
    }

    if fact.block_prev_hash != fact.chain_last_hash {
        return PbftFinalizationPlan::reject(PbftFinalizationStatus::PreviousHashMismatch, anchor);
    }

    if fact.has_pillar_block && !fact.pillar_block_finalized {
        return PbftFinalizationPlan::reject(
            PbftFinalizationStatus::PillarDependencyMissing,
            anchor,
        );
    }

    PbftFinalizationPlan::accept(anchor, fact)
}

fn positioned_hashes(hashes: Vec<H256>) -> Vec<PbftFinalizationPositionedHash> {
    hashes
        .into_iter()
        .enumerate()
        .map(|(position, hash)| PbftFinalizationPositionedHash {
            hash,
            position: position as u32,
        })
        .collect()
}
