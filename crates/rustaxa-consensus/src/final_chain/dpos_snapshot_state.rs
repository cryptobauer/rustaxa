//! Finalized DPoS state, principal and reward rows, and authenticated validator shapes.

use super::*;

pub(super) type DposPrincipalRows = BTreeMap<[u8; 20], StoredDposTokenAmount>;
pub(super) type DposRewardPools = BTreeMap<[u8; 20], StoredDposTokenAmount>;
pub(super) type DposDelegations = BTreeMap<[u8; 20], BTreeMap<[u8; 20], StoredDposTokenAmount>>;
pub(super) type DposRewardIndexRows = BTreeMap<[u8; 20], StoredDposRewardIndex>;
pub(super) type DposDelegationRewardCursors =
    BTreeMap<[u8; 20], BTreeMap<[u8; 20], StoredDposRewardIndex>>;
pub(super) type DposDelegatorValidators = BTreeMap<[u8; 20], Vec<[u8; 20]>>;
pub(super) type DposUndelegationsV2 = BTreeMap<[u8; 20], Vec<DposValidatorUndelegationsV2>>;
pub(super) type DposUndelegations = BTreeMap<[u8; 20], Vec<DposUndelegation>>;
/// FinalChain policy for the one historical reward-index regression transcript.
///
/// Reward-index arithmetic itself always rejects a cursor ahead of the current
/// accumulator. Only the exact redelegation-fix activation may translate that
/// error into a zero payout while advancing the compatibility cursor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RewardIndexRegressionPolicy {
    Reject,
    LegacyFixActivationZeroPayout,
}

/// Pending V2 undelegations for one validator in legacy iterable-map order.
///
/// The Go precompile keeps a per-delegator validator iterable map and each
/// validator has its own iterable ID map. Removals use swap-remove ordering, so
/// Rust stores explicit vectors instead of sorted maps to preserve paged read
/// parity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DposValidatorUndelegationsV2 {
    pub(super) validator: [u8; 20],
    pub(super) entries: Vec<DposUndelegationV2Entry>,
}

/// One pending V2 undelegation request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DposUndelegationV2Entry {
    pub(super) id: u64,
    pub(super) amount: StoredDposTokenAmount,
    pub(super) block: u64,
}

/// Pending V1 undelegations by delegator and validator.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DposUndelegation {
    pub(super) validator: [u8; 20],
    pub(super) amount: StoredDposTokenAmount,
    pub(super) block: u64,
}

/// Point-in-time DPoS vote-count view keyed by final-chain block number.
///
/// The snapshot stores the Rust-owned subset currently needed by consensus and
/// RPC tests: validator stake, vote counts, accumulated validator/delegator
/// rewards, validator metadata, and VRF keys. Finalization appends block-keyed
/// snapshots instead of answering historical queries from stale genesis data.
/// Exact uint16 value retained by an authenticated native validator row.
/// Queue membership is separate: pre-Ficus confirmation can omit its write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct StoredUndelegationCounter(pub(super) u16);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ValidatorRowShape {
    LegacyV1,
    Extended,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ValidatorRowAuthority {
    CompatibilityOnly,
    Complete(BTreeMap<[u8; 20], ValidatorRowShape>),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DposSnapshot {
    /// Total stake by validator address at this block.
    pub(super) total_stakes: DposPrincipalRows,
    /// Accumulated commission reward by validator address at this block.
    pub(super) commission_rewards: DposRewardPools,
    /// Accumulated delegator reward pool by validator address at this block.
    pub(super) delegator_rewards: DposRewardPools,
    /// Validator metadata by validator address at this block.
    pub(super) validator_metadata: BTreeMap<[u8; 20], DposValidatorMetadata>,
    /// Validator VRF keys by validator address at this block.
    pub(super) vrf_keys: BTreeMap<[u8; 20], [u8; 32]>,
    /// Eligible vote count by validator address at this block.
    pub(super) vote_counts: BTreeMap<[u8; 20], u64>,
    /// Total eligible vote count at this block.
    pub(super) total_vote_count: u64,
    /// Delegated stake by validator and delegator at this block.
    pub(super) delegations: DposDelegations,
    /// Validator insertion order used by legacy-compatible paged DPoS reads.
    pub(super) validator_order: Vec<[u8; 20]>,
    /// Delegator-to-validator iteration order used by DPoS paged reads.
    pub(super) delegator_validators: DposDelegatorValidators,
    /// Whether persisted per-delegator principal rows cover this snapshot's history.
    ///
    /// Five- and six-item snapshots predate the delegation ledger and can only
    /// synthesize validator self-delegations from aggregate stake. That is not
    /// sufficient for `getTotalDelegation(address)`, so the read fails until
    /// the database is rebuilt. Schema seven and later contain the principal
    /// ledger. This guard is independent from reward-history compatibility.
    pub(super) delegation_ledger_history_complete: bool,
    /// F1 reward cursor by validator and delegator at this block.
    ///
    /// Each cursor is the validator's cumulative rewards-per-one-stake value
    /// at the delegator's last stake mutation. Read-only reward queries
    /// subtract it from the validator's current cumulative value without
    /// claiming or mutating reward pools.
    pub(super) delegation_reward_cursors: DposDelegationRewardCursors,
    /// Current F1 cumulative rewards-per-one-stake by validator.
    pub(super) validator_reward_per_stake: DposRewardIndexRows,
    /// Aspen supply migration state and typed yield counter.
    pub(super) aspen_supply_state: AspenSupplyState,
    /// Pending V2 undelegations by delegator, preserving legacy iterable-map order.
    pub(super) undelegations_v2: DposUndelegationsV2,
    /// Pending V1 undelegations by delegator and validator.
    pub(super) undelegations: DposUndelegations,
    /// Persisted counter overrides created by owned native transitions.
    /// Missing entries retain the established canonical queue-derived case;
    /// they do not authorize reconstruction of unknown historical raw values.
    /// Overrides survive CF1/reopen and are omitted when canonical again.
    pub(super) retained_undelegation_counts: BTreeMap<[u8; 20], StoredUndelegationCounter>,
    pub(super) validator_row_authority: ValidatorRowAuthority,
    /// Last assigned V2 undelegation ID by delegator.
    pub(super) undelegation_v2_last_ids: BTreeMap<[u8; 20], u64>,
    /// Jail end block by validator address for Rust-executed slashing proofs.
    ///
    /// Entries remain after list cleanup so `getJailBlock(address)` can return
    /// the last persisted jail block just like the legacy storage field.
    pub(super) slashing_jail_blocks: BTreeMap<[u8; 20], u64>,
    /// Legacy-order jailed validator list after end-block cleanup.
    pub(super) slashing_jailed_validators: Vec<[u8; 20]>,
    /// Canonical double-voting proof keys already committed by Rust execution.
    pub(super) slashing_double_voting_proofs: BTreeSet<[u8; 32]>,
    /// Reward-reference graph for cursor checkpoints and stale head correction.
    pub(super) reward_reference_graph: DposRewardGraph,
    /// Whether persisted same-validator corruption markers cover this snapshot's
    /// complete native-redelegation history.
    ///
    /// Snapshots decoded from the older 5-through-21-item schemas set this to
    /// false because zero-amount corruption cannot be reconstructed from scalar
    /// stake state. Reward-bearing pre-fix same-validator replay then fails
    /// explicitly until the database is rebuilt or migrated from a transcript.
    pub(super) redelegate_same_validator_history_complete: bool,
    /// Validators that have already executed pre-fix same-validator redelegation.
    ///
    /// Restarting nodes must preserve this marker so reward-bearing repeated
    /// same-validator redelegation cannot silently mutate legacy-corruption
    /// history.
    pub(super) redelegate_same_validator_corruption: BTreeSet<[u8; 20]>,
}

impl DposSnapshot {
    pub(super) fn has_complete_validator_shapes(&self) -> bool {
        matches!(
            self.validator_row_authority,
            ValidatorRowAuthority::Complete(_)
        ) && validate_validator_row_authority(self).is_ok()
            && validate_retained_undelegation_counts(self).is_ok()
    }
}
