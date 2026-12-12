//! Defines the validated writes and results for finalization stages.

use super::*;

/// Hash plus finalized-position metadata for a planned storage index write.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationPositionedHash {
    /// Hash to index in finalized period storage.
    pub hash: H256,
    /// Zero-based position in the accepted period ordering.
    pub position: u32,
}

/// Identifies the storage stages required by an accepted finalization.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationStorageWriteIntent {
    /// Persist selected PBFT block metadata (`pbft_blocks` and PBFT head entry).
    pub persist_pbft_head: bool,
    /// Persist period-data payload (`savePeriodData`).
    pub persist_period_data: bool,
    /// Persist per-period reward vote state update path.
    pub reset_reward_votes: bool,
    /// Persist sortition parameters for anchored PBFT finalization.
    pub update_sortition_params: bool,
    /// Persist lambda/period bookkeeping path for dynamic-lambda-enabled blocks.
    pub apply_dynamic_lambda_update: bool,
    /// Persist period lambda because storage is missing it or contains a different value.
    pub persist_period_lambda: bool,
    /// Persist `PbftMgrStatus::ExecutedBlock`.
    pub persist_executed_pbft_status: bool,
    /// Whether finalization requires pillar post-processing after period advance.
    pub process_pillar_block: bool,
    /// Accepted PBFT block hash.
    pub pbft_block_hash: H256,
    /// PBFT head storage key that should receive the projected head payload.
    pub pbft_head_hash: H256,
    /// Accepted PBFT block period.
    pub block_period: u64,
    /// Whether PBFT-head metadata should encode a null-anchor block.
    pub null_anchor: bool,
    /// Finalized DAG anchor hash, or zero for null-anchor blocks.
    pub anchor_hash: H256,
    /// Certified-vote period used by reward-vote reset.
    pub reward_vote_period: u64,
    /// Certified-vote round used by reward-vote reset.
    pub reward_vote_round: u64,
    /// Certified-vote step used by reward-vote reset.
    pub reward_vote_step: u64,
    /// Certified-vote block hash used by reward-vote reset.
    pub reward_vote_block_hash: H256,
    /// Lambda value to persist when `persist_period_lambda` is true.
    pub period_lambda: u32,
    /// Blocks-per-year value that must be passed to FinalChain finalization.
    pub blocks_per_year: u32,
    /// Post-finalization rounds-count value selected by the dynamic-lambda planner.
    pub rounds_count_dynamic_lambda: u32,
    /// Post-finalization dynamic-lambda value selected by the dynamic-lambda planner.
    pub dynamic_lambda: u32,
    /// Executed status value to persist.
    pub executed_pbft_status: bool,
    /// PBFT head bytes in the persisted JSON format.
    pub pbft_head_payload: Vec<u8>,
    /// Canonical period-data RLP payload to write.
    pub period_data_rlp: Vec<u8>,
    /// Finalized DAG block period index writes in storage order.
    pub dag_block_period_writes: Vec<PbftFinalizationPositionedHash>,
    /// Finalized transaction location writes in storage order.
    pub transaction_location_writes: Vec<PbftFinalizationPositionedHash>,
}

impl PbftFinalizationStorageWriteIntent {
    pub(super) fn reject() -> Self {
        Self {
            persist_pbft_head: false,
            persist_period_data: false,
            reset_reward_votes: false,
            update_sortition_params: false,
            apply_dynamic_lambda_update: false,
            persist_period_lambda: false,
            persist_executed_pbft_status: false,
            process_pillar_block: false,
            pbft_block_hash: H256::zero(),
            pbft_head_hash: H256::zero(),
            block_period: 0,
            null_anchor: false,
            anchor_hash: H256::zero(),
            reward_vote_period: 0,
            reward_vote_round: 0,
            reward_vote_step: 0,
            reward_vote_block_hash: H256::zero(),
            period_lambda: 0,
            blocks_per_year: 0,
            rounds_count_dynamic_lambda: 0,
            dynamic_lambda: 0,
            executed_pbft_status: false,
            pbft_head_payload: Vec::new(),
            period_data_rlp: Vec::new(),
            dag_block_period_writes: Vec::new(),
            transaction_location_writes: Vec::new(),
        }
    }
}

/// Payload for one stage of the finalization batch.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationStorageWriteStage {
    /// Stage code from zero through four.
    pub stage: u8,
    /// Number of rounds to persist for dynamic lambda.
    pub rounds_count_dynamic_lambda: u32,
    /// Adjusted dynamic lambda to persist.
    pub dynamic_lambda: u32,
    /// Gate for attaching a sortition params change payload.
    pub has_sortition_params_change: bool,
    /// Sortition change period.
    pub sortition_params_change_period: u64,
    /// Sortition change observed interval efficiency.
    pub sortition_params_change_interval_efficiency: u16,
    /// Sortition change upper threshold.
    pub sortition_params_change_threshold_upper: u16,
    /// Gate for attaching reward-vote reset payload.
    pub has_reward_votes_reset: bool,
    /// Reward-vote cert-voted bundle RLP.
    pub reward_votes_bundle_rlp: Vec<u8>,
    /// Extra cert-voted reward vote hashes to delete during reset.
    pub extra_reward_vote_hashes: Vec<H256>,
    /// Gate for appending prepared pillar-block persistence in this stage.
    pub has_prepared_pillar_block: bool,
    /// Canonical pillar period to persist.
    pub prepared_pillar_block_period: u64,
    /// Canonical pillar block RLP to persist.
    pub prepared_pillar_block_rlp: Vec<u8>,
}

impl Default for PbftFinalizationStorageWriteStage {
    fn default() -> Self {
        Self {
            stage: APPEND_STAGE_PRIMARY_FINALIZATION,
            rounds_count_dynamic_lambda: 0,
            dynamic_lambda: 0,
            has_sortition_params_change: false,
            sortition_params_change_period: 0,
            sortition_params_change_interval_efficiency: 0,
            sortition_params_change_threshold_upper: 0,
            has_reward_votes_reset: false,
            reward_votes_bundle_rlp: Vec::new(),
            extra_reward_vote_hashes: Vec::new(),
            has_prepared_pillar_block: false,
            prepared_pillar_block_period: 0,
            prepared_pillar_block_rlp: Vec::new(),
        }
    }
}

/// The signed bundle must match the certificate that identifies the reward reset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PbftRewardVotesResetStorageRequest {
    /// Certified-vote period whose reward-vote bundle becomes authoritative.
    pub period: u64,
    /// Certified-vote round whose reward-vote bundle becomes authoritative.
    pub round: u64,
    /// Certified-vote step expected for the reset.
    pub step: u64,
    /// Certified block hash expected for the reset.
    pub block_hash: H256,
    /// Canonical RLP list of weighted cert-vote payloads.
    pub reward_votes_bundle_rlp: Vec<u8>,
}

/// Result status for one PBFT finalization storage append stage.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftFinalizedPeriodApplyStatus {
    /// Storage writes were appended with no conflicts.
    Applied,
    /// Write-set matched existing durable rows and no durable state changed.
    AlreadyAppliedSameValues,
    /// Stage was incompatible with accepted intent.
    RejectedWriteSet,
    /// Required payload data for requested stage was missing.
    MissingRequiredPayload,
    /// Requested write would overwrite an immutable row with different bytes.
    ConflictingExistingWrite,
}

impl PbftFinalizedPeriodApplyStatus {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Applied => APPLY_STATUS_APPLIED,
            Self::AlreadyAppliedSameValues => APPLY_STATUS_ALREADY_APPLIED_SAME_VALUES,
            Self::RejectedWriteSet => APPLY_STATUS_REJECTED_WRITE_SET,
            Self::MissingRequiredPayload => APPLY_STATUS_MISSING_REQUIRED_PAYLOAD,
            Self::ConflictingExistingWrite => APPLY_STATUS_CONFLICTING_EXISTING_WRITE,
        }
    }

    /// Decodes a persisted status code.
    pub const fn from_u8(value: u8) -> Self {
        match value {
            APPLY_STATUS_APPLIED => Self::Applied,
            APPLY_STATUS_ALREADY_APPLIED_SAME_VALUES => Self::AlreadyAppliedSameValues,
            APPLY_STATUS_REJECTED_WRITE_SET => Self::RejectedWriteSet,
            APPLY_STATUS_MISSING_REQUIRED_PAYLOAD => Self::MissingRequiredPayload,
            APPLY_STATUS_CONFLICTING_EXISTING_WRITE => Self::ConflictingExistingWrite,
            _ => Self::RejectedWriteSet,
        }
    }

    /// Returns true when the stage result can be followed by additional stages.
    pub const fn is_success(self) -> bool {
        matches!(self, Self::Applied | Self::AlreadyAppliedSameValues)
    }
}

/// Return payload for one or more persisted stage applications.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizedPeriodApplyResult {
    /// Consolidated status code.
    pub status: PbftFinalizedPeriodApplyStatus,
    /// Whether PBFT head bytes were part of this stage.
    pub wrote_pbft_head: bool,
    /// Whether period-data bytes were part of this stage.
    pub wrote_period_data: bool,
    /// Number of DAG block-period index entries written.
    pub dag_index_writes: usize,
    /// Number of transaction location entries written.
    pub transaction_location_writes: usize,
    /// PBFT block period associated with this write intent.
    pub block_period: u64,
    /// PBFT block hash associated with this write intent.
    pub pbft_block_hash: H256,
    /// Zero indicates that this batch did not reset reward votes. The manager verifies a
    /// nonzero generation against the shared storage handle before it advances.
    pub reward_votes_reset_generation: u64,
    /// Optional diagnostics / rejection text.
    pub error_code: String,
}
