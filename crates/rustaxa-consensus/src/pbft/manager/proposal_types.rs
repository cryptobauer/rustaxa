//! Defines the proposal planner facts and outcomes.

use super::*;

/// Stable proposal-construction session status selected by Rust.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerProposalStatus {
    /// More executor facts are required before Rust can produce a command.
    Active,
    /// Rust returned a build command for the C++ compatibility executor.
    BuildReady,
    /// No local wallet can propose for this period/round.
    NoEligibleWallet,
    /// FinalChain hash was not available, so proposal must be skipped.
    MissingFinalChainHash,
    /// Hardfork rules require extra data that C++ could not materialize.
    MissingExtraData,
    /// C++ reported that the requested DAG order could not be loaded.
    MissingDagOrder,
    /// Supplied facts or reports violate the bridge contract.
    InvalidBridgeFacts,
}

impl PbftManagerProposalStatus {
    /// Stable bridge code for proposal-construction status.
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

/// Stable proposal-construction session action for the C++ executor.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerProposalAction {
    /// C++ must load DAG order and gas facts for `requested_anchor_hash`.
    RequestDagOrder,
    /// C++ can materialize the PBFT block from the returned command fields.
    BuildProposal,
    /// No proposal should be produced.
    SkipProposal,
    /// Supplied facts or reports violate the bridge contract.
    ContractError,
}

impl PbftManagerProposalAction {
    /// Stable bridge code for proposal-construction action.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::RequestDagOrder => 0,
            Self::BuildProposal => 1,
            Self::SkipProposal => 2,
            Self::ContractError => 255,
        }
    }
}

/// Wallet eligibility fact supplied to Rust proposal construction.
///
/// C++ still executes DPoS and VRF/sortition checks against live subsystems, but
/// Rust owns final filtering from those facts. `wallet_index` is an index into
/// the local wallet vector retained by the C++ compatibility executor.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerProposalWalletFact {
    /// Stable index of the candidate wallet in the C++ local wallet vector.
    pub wallet_index: u64,
    /// Whether DPoS eligibility accepted this wallet for the proposal period.
    pub dpos_eligible: bool,
    /// Whether VRF sortition accepted this wallet for the proposal round.
    pub sortition_valid: bool,
}

/// One ordered DAG block fact supplied for a requested anchor.
///
/// Inputs:
/// - `hash` preserves canonical DAG order.
/// - `gas_estimation` is the block gas estimate projected to the configured
///   PBFT gas-limit domain for proposal clipping.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerProposalDagBlockFact {
    /// DAG block hash.
    pub hash: H256,
    /// Gas estimate used for PBFT block clipping.
    pub gas_estimation: u64,
}

/// Initial fact bundle for Rust-owned PBFT proposal construction.
///
/// Purpose:
/// - Move deterministic proposer eligibility, null-anchor fallback, DAG anchor
///   selection, FinalChain/extra-data skip status, gas clipping, and order-hash
///   calculation into Rust.
///
/// Invariants and edge behavior:
/// - C++ supplies live facts and materializes the returned build command.
/// - FinalChain/EVM, DAG storage, key-manager signing, vote sidecars, and
///   network effects remain executor boundaries.
/// - DAG order is requested through the session so Rust can ask for a recompute
///   when gas clipping selects a closer anchor.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerProposalInitialFact {
    /// Current PBFT period.
    pub period: u64,
    /// Current PBFT round.
    pub round: u64,
    /// Hash of the previous PBFT block.
    pub previous_pbft_block_hash: H256,
    /// Last non-null DAG anchor from the PBFT chain, normalized by C++ when the
    /// previous anchor is null.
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
    /// Whether C++ successfully materialized required extra data.
    pub extra_data_available: bool,
    /// Whether Rust FinalChain supplied the hash for this proposal period.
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

/// C++ report for one DAG-order request from the proposal session.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerProposalDagOrderReport {
    /// Anchor hash Rust requested.
    pub anchor_hash: H256,
    /// Ordered DAG block facts for the requested anchor.
    pub dag_blocks: Vec<PbftManagerProposalDagBlockFact>,
    /// True when C++ successfully loaded the order.
    pub order_available: bool,
}

/// One Rust-owned proposal-construction session step.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerProposalSessionStep {
    /// Action requested from C++.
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
    /// Wallet indices selected by Rust for proposal materialization.
    pub eligible_wallet_indices: Vec<u64>,
    /// Number of DAG blocks included before gas clipping for telemetry.
    pub dag_blocks_included: u64,
    /// True when Rust selected the null-anchor proposal rule.
    pub selected_null_anchor: bool,
    /// Stable diagnostic code for bridge/log consumers.
    pub error_code: String,
}
