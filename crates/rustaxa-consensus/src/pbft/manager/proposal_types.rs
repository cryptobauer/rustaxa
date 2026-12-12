//! Defines the proposal planner facts and outcomes.

use super::*;

/// Stable proposal-construction session status.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerProposalStatus {
    /// More executor facts are required before the planner can produce a command.
    Active,
    /// The caller can now construct the block.
    BuildReady,
    /// No local wallet can propose for this period/round.
    NoEligibleWallet,
    /// FinalChain hash was not available, so proposal must be skipped.
    MissingFinalChainHash,
    /// Required extra data is unavailable.
    MissingExtraData,
    /// The requested DAG order is unavailable.
    MissingDagOrder,
    /// The supplied facts or report violate the session contract.
    InvalidBridgeFacts,
}

impl PbftManagerProposalStatus {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Active => 0,
            Self::BuildReady => 1,
            Self::NoEligibleWallet => 2,
            Self::MissingFinalChainHash => 3,
            Self::MissingExtraData => 4,
            Self::MissingDagOrder => 5,
            Self::InvalidBridgeFacts => 255,
        }
    }
}

/// Requested operation for this stage of proposal construction.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerProposalAction {
    /// Load the DAG order and gas estimates for `requested_anchor_hash`.
    RequestDagOrder,
    /// Build the PBFT block from the supplied fields.
    BuildProposal,
    /// No proposal should be produced.
    SkipProposal,
    /// The supplied facts or report violate the session contract.
    ContractError,
}

impl PbftManagerProposalAction {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::RequestDagOrder => 0,
            Self::BuildProposal => 1,
            Self::SkipProposal => 2,
            Self::ContractError => 255,
        }
    }
}

/// `wallet_index` identifies the configured wallet whose eligibility and sortition results
/// the caller supplied.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerProposalWalletFact {
    /// Index in the configured wallet list.
    pub wallet_index: u64,
    /// Whether DPoS eligibility accepted this wallet for the proposal period.
    pub dpos_eligible: bool,
    /// Whether VRF sortition accepted this wallet for the proposal round.
    pub sortition_valid: bool,
}

/// Preserve DAG order when supplying the block hashes and their gas estimates.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerProposalDagBlockFact {
    /// DAG block hash.
    pub hash: H256,
    /// Gas estimate used for PBFT block clipping.
    pub gas_estimation: u64,
}

/// The session selects eligible wallets and an initial anchor from these facts. It requests
/// the DAG order separately because the gas limit can force a change of anchor.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerProposalInitialFact {
    /// Current PBFT period.
    pub period: u64,
    /// Current PBFT round.
    pub round: u64,
    /// Hash of the previous PBFT block.
    pub previous_pbft_block_hash: H256,
    /// Last non-null DAG anchor from the PBFT chain.
    pub last_period_dag_anchor_hash: H256,
    /// DAG genesis hash used by the null-anchor rule.
    pub dag_genesis_hash: H256,
    /// Configured maximum DAG block window used by legacy anchor selection.
    pub dag_blocks_size: u64,
    /// Configured GHOST move-back distance.
    pub ghost_path_move_back: u64,
    /// PBFT gas limit for the current proposal period.
    pub pbft_gas_limit: u64,
    /// Whether hardfork rules require PBFT block extra data.
    pub extra_data_required: bool,
    /// Whether the required extra data is available.
    pub extra_data_available: bool,
    /// Whether FinalChain supplied the hash for this proposal period.
    pub final_chain_hash_valid: bool,
    /// FinalChain hash to embed in the PBFT block when valid.
    pub final_chain_hash: H256,
    /// Local wallet eligibility facts.
    pub wallets: Vec<PbftManagerProposalWalletFact>,
    /// GHOST path from the last period DAG anchor.
    pub ghost_path: Vec<H256>,
    /// Whether a non-finalized fallback anchor is available.
    pub has_non_finalized_fallback: bool,
    /// Fallback anchor selected from non-finalized DAG blocks when GHOST has no
    /// new anchor after the previous period anchor.
    pub non_finalized_fallback_hash: H256,
}

/// Report for the pending DAG order request.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerProposalDagOrderReport {
    /// Anchor hash Rust requested.
    pub anchor_hash: H256,
    /// Ordered DAG block facts for the requested anchor.
    pub dag_blocks: Vec<PbftManagerProposalDagBlockFact>,
    /// Whether the requested order is available.
    pub order_available: bool,
}

/// One proposal-construction session step.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerProposalSessionStep {
    pub action: PbftManagerProposalAction,
    /// Current proposal status.
    pub status: PbftManagerProposalStatus,
    /// Anchor requested when `action == RequestDagOrder`.
    pub requested_anchor_hash: H256,
    /// Previous PBFT block hash for the build command.
    pub previous_pbft_block_hash: H256,
    /// DAG anchor hash for the build command.
    pub anchor_hash: H256,
    /// Canonical order hash for the build command.
    pub order_hash: H256,
    /// FinalChain hash for the build command.
    pub final_chain_hash: H256,
    /// Wallet indices for proposal materialization.
    pub eligible_wallet_indices: Vec<u64>,
    /// Number of DAG blocks included before gas clipping for telemetry.
    pub dag_blocks_included: u64,
    /// True when Rust selected the null-anchor proposal rule.
    pub selected_null_anchor: bool,
    pub error_code: String,
}
