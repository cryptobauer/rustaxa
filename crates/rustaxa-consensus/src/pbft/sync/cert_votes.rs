//! Validates certificate vote identity and threshold facts for a synced period.

use ethereum_types::H256;

/// Compact facts for one cert vote in a synced PBFT period-data bundle.
///
/// Purpose:
/// - Lets Rust own deterministic cert-vote bundle shape and threshold checks
///   without passing materialized `PbftVote` objects between services.
///
/// Inputs:
/// - The application-owned vote service supplies canonical identity fields.
/// - `weight_present`, `weight`, and `live_vote_valid` are correlated
///   verification facts.
///
/// Invariants and edge behavior:
/// - Rust treats missing weight, invalid live validation reports, mismatched
///   period/round/type/step, and wrong block hashes as bundle rejection facts.
/// - Signature/VRF custody remains an exact host leaf; Rust owns DPoS weight
///   calculation, validation, and bundle admission.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncCertVoteFact {
    /// Canonical vote hash for diagnostics.
    pub vote_hash: H256,
    /// PBFT block hash carried by the vote.
    pub block_hash: H256,
    /// PBFT period carried by the vote.
    pub period: u64,
    /// PBFT round carried by the vote.
    pub round: u64,
    /// PBFT step carried by the vote.
    pub step: u64,
    /// Stable vote-type code carried by the vote.
    pub vote_type: u8,
    /// True when the native vote verifier accepted the vote.
    pub live_vote_valid: bool,
    /// True when the native vote service resolved `weight`.
    pub weight_present: bool,
    /// Vote weight resolved by the native vote service.
    pub weight: u64,
}

/// Native sync cert-vote bundle facts for deterministic validation.
///
/// Inputs:
/// - `block_period` and `block_hash` identify the synced PBFT block.
/// - `votes` carries compact per-vote facts gathered from queued cert-vote
///   sidecars.
/// - `check_weight_threshold` controls whether validation enforces
///   `two_t_plus_one`; callers may perform a shape-only pass before native vote
///   weights are resolved, then a final threshold pass afterward.
///
/// Outputs are produced by [`validate_pbft_sync_cert_vote_bundle`].
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncCertVoteBundleFact {
    /// Candidate PBFT block period.
    pub block_period: u64,
    /// Candidate PBFT block hash.
    pub block_hash: H256,
    /// Compact facts for the current-round cert-vote bundle.
    pub votes: Vec<PbftSyncCertVoteFact>,
    /// Whether Rust should validate `two_t_plus_one` and summed weights.
    pub check_weight_threshold: bool,
    /// Whether the native PBFT service resolved the previous-period threshold.
    pub two_t_plus_one_found: bool,
    /// Required summed cert-vote weight when `two_t_plus_one_found`.
    pub two_t_plus_one: u64,
}

/// Stable rejection status for sync cert-vote bundle validation.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftSyncCertVoteBundleStatus {
    /// Bundle accepted all requested checks.
    Accepted,
    /// The bundle is empty.
    Empty,
    /// A vote period did not match the synced block period.
    PeriodMismatch,
    /// Votes in the bundle do not all share the first vote round.
    RoundMismatch,
    /// A vote was not a cert vote.
    VoteTypeMismatch,
    /// A vote was not in certify step.
    StepMismatch,
    /// A vote targets a different block hash.
    BlockHashMismatch,
    /// The VoteManager executor rejected a live vote check.
    LiveVoteInvalid,
    /// The VoteManager executor did not materialize a vote weight.
    MissingWeight,
    /// C++ could not load the required `2t+1` threshold.
    ThresholdMissing,
    /// Summed cert-vote weight is below `2t+1`.
    InsufficientWeight,
}

impl PbftSyncCertVoteBundleStatus {
    /// Stable bridge code for CXX callers.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Accepted => 0,
            Self::Empty => 1,
            Self::PeriodMismatch => 2,
            Self::RoundMismatch => 3,
            Self::VoteTypeMismatch => 4,
            Self::StepMismatch => 5,
            Self::BlockHashMismatch => 6,
            Self::LiveVoteInvalid => 7,
            Self::MissingWeight => 8,
            Self::ThresholdMissing => 9,
            Self::InsufficientWeight => 10,
        }
    }
}

/// Result of Rust-owned synced cert-vote bundle validation.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncCertVoteBundleValidation {
    /// True when the bundle passed all requested checks.
    pub valid: bool,
    /// Detailed deterministic status.
    pub status: PbftSyncCertVoteBundleStatus,
    /// Summed weight of checked cert votes.
    pub total_weight: u64,
    /// Required threshold when it was checked.
    pub two_t_plus_one: u64,
    /// First vote hash that made the bundle invalid, if any.
    pub first_bad_vote_hash: H256,
}

fn cert_vote_validation_result(
    status: PbftSyncCertVoteBundleStatus,
    total_weight: u64,
    two_t_plus_one: u64,
    first_bad_vote_hash: H256,
) -> PbftSyncCertVoteBundleValidation {
    PbftSyncCertVoteBundleValidation {
        valid: status == PbftSyncCertVoteBundleStatus::Accepted,
        status,
        total_weight,
        two_t_plus_one,
        first_bad_vote_hash,
    }
}

/// Validates deterministic facts for a synced PBFT cert-vote bundle.
///
/// Inputs:
/// - `fact`: compact cert-vote facts gathered by C++ from queued vote sidecars
///   and temporary VoteManager executor reports.
///
/// Outputs:
/// - A side-effect-free validation result with stable status, total weight,
///   checked threshold, and first bad vote hash.
///
/// Invariants and edge behavior:
/// - Cert votes must be non-empty, match the candidate block period/hash, use
///   the cert-vote type code (`3`), use the certify step (`3`), and share the
///   first vote round.
/// - When `check_weight_threshold` is true, Rust also requires every vote to
///   have passed live VoteManager validation, every weight to be present, the
///   threshold to be available, and summed weight to satisfy `2t+1`.
#[must_use]
pub fn validate_pbft_sync_cert_vote_bundle(
    fact: PbftSyncCertVoteBundleFact,
) -> PbftSyncCertVoteBundleValidation {
    const CERT_VOTE_TYPE: u8 = 3;
    const CERTIFY_STEP: u64 = 3;

    if fact.votes.is_empty() {
        return cert_vote_validation_result(
            PbftSyncCertVoteBundleStatus::Empty,
            0,
            fact.two_t_plus_one,
            H256::zero(),
        );
    }

    let first_round = fact.votes[0].round;
    let mut total_weight = 0_u64;
    for vote in &fact.votes {
        if vote.period != fact.block_period {
            return cert_vote_validation_result(
                PbftSyncCertVoteBundleStatus::PeriodMismatch,
                total_weight,
                fact.two_t_plus_one,
                vote.vote_hash,
            );
        }
        if vote.round != first_round {
            return cert_vote_validation_result(
                PbftSyncCertVoteBundleStatus::RoundMismatch,
                total_weight,
                fact.two_t_plus_one,
                vote.vote_hash,
            );
        }
        if vote.vote_type != CERT_VOTE_TYPE {
            return cert_vote_validation_result(
                PbftSyncCertVoteBundleStatus::VoteTypeMismatch,
                total_weight,
                fact.two_t_plus_one,
                vote.vote_hash,
            );
        }
        if vote.step != CERTIFY_STEP {
            return cert_vote_validation_result(
                PbftSyncCertVoteBundleStatus::StepMismatch,
                total_weight,
                fact.two_t_plus_one,
                vote.vote_hash,
            );
        }
        if vote.block_hash != fact.block_hash {
            return cert_vote_validation_result(
                PbftSyncCertVoteBundleStatus::BlockHashMismatch,
                total_weight,
                fact.two_t_plus_one,
                vote.vote_hash,
            );
        }
        if fact.check_weight_threshold {
            if !vote.live_vote_valid {
                return cert_vote_validation_result(
                    PbftSyncCertVoteBundleStatus::LiveVoteInvalid,
                    total_weight,
                    fact.two_t_plus_one,
                    vote.vote_hash,
                );
            }
            if !vote.weight_present {
                return cert_vote_validation_result(
                    PbftSyncCertVoteBundleStatus::MissingWeight,
                    total_weight,
                    fact.two_t_plus_one,
                    vote.vote_hash,
                );
            }
            total_weight = total_weight.saturating_add(vote.weight);
        }
    }

    if fact.check_weight_threshold {
        if !fact.two_t_plus_one_found {
            return cert_vote_validation_result(
                PbftSyncCertVoteBundleStatus::ThresholdMissing,
                total_weight,
                fact.two_t_plus_one,
                H256::zero(),
            );
        }
        if total_weight < fact.two_t_plus_one {
            return cert_vote_validation_result(
                PbftSyncCertVoteBundleStatus::InsufficientWeight,
                total_weight,
                fact.two_t_plus_one,
                H256::zero(),
            );
        }
    }

    cert_vote_validation_result(
        PbftSyncCertVoteBundleStatus::Accepted,
        total_weight,
        fact.two_t_plus_one,
        H256::zero(),
    )
}
