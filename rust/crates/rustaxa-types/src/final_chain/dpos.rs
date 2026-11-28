//! DPoS configuration, validator records, and checked token amounts.

use super::FinalChainBlockNumber;
use ethereum_types::U256;

/// Genesis validator metadata passed from genesis configuration into Rust.
///
/// These fields mirror the user-visible DPoS validator info returned by
/// `getValidator(address)`. The owner address is encoded in canonical
/// Ethereum/Taraxa address order, `commission` is the Solidity `uint16`
/// percentage value, and the text fields are stored as UTF-8 strings supplied
/// by the external genesis configuration boundary.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GenesisValidatorMetadata {
    /// Validator owner address bytes in canonical address order.
    pub owner: [u8; 20],
    /// Validator commission value represented as the contract's `uint16`.
    pub commission: u16,
    /// Human-readable validator description encoded as UTF-8.
    pub description: String,
    /// Validator endpoint encoded as UTF-8.
    pub endpoint: String,
}

/// Genesis validator input passed from configuration into Rust.
///
/// The address identifies the validator account, the VRF key is kept as raw
/// bytes because DAG verification currently consumes the C++ VRF wrapper format
/// through the bridge, `total_stake` is the effective genesis stake used by the
/// initial Rust DPoS vote-count model, and `metadata` seeds the DPoS read model
/// returned by `getValidator(address)`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GenesisValidator {
    /// Validator account address bytes in canonical address order.
    pub address: [u8; 20],
    /// Validator VRF public key bytes.
    pub vrf_key: [u8; 32],
    /// Effective genesis validator stake as an unsigned big-endian integer byte string.
    pub total_stake: Vec<u8>,
    /// Per-delegator genesis stakes for this validator.
    ///
    /// Each tuple carries `(delegator_address, stake)` where stake is an
    /// unsigned big-endian integer byte string. The Rust DPoS snapshot uses this
    /// ledger to validate undelegation and redelegation ownership without
    /// routing contract semantics back through C++.
    pub delegations: Vec<([u8; 20], Vec<u8>)>,
    /// Genesis-seeded user-visible validator metadata.
    pub metadata: GenesisValidatorMetadata,
}

/// Validator metadata stored in a block-keyed DPoS snapshot.
///
/// Snapshot metadata is separated from stake and reward counters because stake
/// and rewards change through finalization. Owner-controlled DPoS contract
/// calls mutate these fields in the same block snapshot as stake/reward state,
/// so historical reads observe the validator info that was current at the
/// requested finalized block.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DposValidatorMetadata {
    /// Validator owner address bytes in canonical address order.
    pub owner: [u8; 20],
    /// Validator commission value represented as the contract's `uint16`.
    pub commission: u16,
    /// Finalized block number of the latest accepted commission change.
    pub last_commission_change: u64,
    /// Validator description as raw bytes.
    pub description: Vec<u8>,
    /// Validator endpoint as raw bytes.
    pub endpoint: Vec<u8>,
}

impl From<&GenesisValidator> for DposValidatorMetadata {
    fn from(validator: &GenesisValidator) -> Self {
        Self {
            owner: validator.metadata.owner,
            commission: validator.metadata.commission,
            last_commission_change: 0,
            description: validator.metadata.description.as_bytes().to_vec(),
            endpoint: validator.metadata.endpoint.as_bytes().to_vec(),
        }
    }
}

/// DPoS genesis parameters used to derive the initial vote-count model.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GenesisDposConfig {
    /// Minimum stake required for a validator to be eligible.
    pub eligibility_balance_threshold: DposTokenAmount,
    /// Stake amount represented by one vote.
    pub vote_eligibility_balance_step: DposTokenAmount,
    /// Maximum allowed effective stake for a genesis validator.
    pub validator_maximum_stake: DposTokenAmount,
    /// Minimum delegation amount accepted by the DPoS contract.
    pub minimum_deposit: DposTokenAmount,
    /// Maximum absolute commission change accepted by `setCommission`.
    pub commission_change_delta: u16,
    /// Minimum block distance between accepted commission changes.
    pub commission_change_frequency: u32,
    /// Number of finalized blocks by which DPoS state reads lag newly applied
    /// delegation changes.
    pub delegation_delay: u64,
    /// Exclusive period boundary below which legacy DAG VDF sortition uses the
    /// total eligible vote count as denominator.
    pub dag_vdf_sortition_total_vote_count_until_period: FinalChainBlockNumber,
}

/// A fungible DPoS token quantity represented within the `U256` domain.
///
/// Ingress accepts unsigned big-endian byte strings no wider than 32 bytes. The
/// type deliberately exposes only checked arithmetic used by DPoS operations.
/// Persistence policy is deliberately excluded: consensus-owned wrappers pair
/// principal, custody, and reward-pool values with their historical snapshot
/// encoding provenance. Supply migration and its state-machine policy likewise
/// remain outside this shared semantic value.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(transparent)]
pub struct DposTokenAmount(U256);

/// Reports an oversized unsigned big-endian DPoS configuration amount.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DposTokenAmountLengthError {
    actual: usize,
}

impl std::fmt::Display for DposTokenAmountLengthError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "DPoS token amount has {} bytes; maximum is 32",
            self.actual
        )
    }
}

impl std::error::Error for DposTokenAmountLengthError {}

impl DposTokenAmount {
    /// Returns the additive identity.
    pub const fn zero() -> Self {
        Self(U256::zero())
    }

    /// Decodes an unsigned big-endian amount, rejecting values wider than `U256`.
    pub fn try_from_be_slice(bytes: &[u8]) -> Result<Self, DposTokenAmountLengthError> {
        if bytes.len() > 32 {
            return Err(DposTokenAmountLengthError {
                actual: bytes.len(),
            });
        }
        Ok(Self(U256::from_big_endian(bytes)))
    }

    /// Returns whether this amount is zero.
    pub fn is_zero(self) -> bool {
        self.0.is_zero()
    }

    /// Returns the underlying integer explicitly.
    pub const fn as_u256(self) -> U256 {
        self.0
    }

    /// Consumes this amount and returns the underlying integer.
    pub const fn into_u256(self) -> U256 {
        self.0
    }

    /// Encodes this amount as a fixed-width ABI-compatible big-endian value.
    pub fn to_fixed_be_bytes(self) -> [u8; 32] {
        self.0.to_big_endian()
    }

    /// Adds two amounts, returning `None` on `U256` overflow.
    pub fn checked_add(self, rhs: Self) -> Option<Self> {
        self.0.checked_add(rhs.0).map(Self)
    }

    /// Subtracts two amounts, returning `None` on underflow.
    pub fn checked_sub(self, rhs: Self) -> Option<Self> {
        self.0.checked_sub(rhs.0).map(Self)
    }

    /// Multiplies an amount by a count, returning `None` on overflow.
    pub fn checked_mul_u64(self, rhs: u64) -> Option<Self> {
        self.0.checked_mul(U256::from(rhs)).map(Self)
    }

    /// Divides by another amount, returning `None` for a zero divisor.
    pub fn checked_div(self, rhs: Self) -> Option<U256> {
        (!rhs.is_zero()).then(|| self.0 / rhs.0)
    }
}

impl From<U256> for DposTokenAmount {
    fn from(value: U256) -> Self {
        Self(value)
    }
}

impl From<DposTokenAmount> for U256 {
    fn from(value: DposTokenAmount) -> Self {
        value.into_u256()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RedelegationCorrection {
    /// Validator address receiving the redelegation correction amount.
    pub validator: [u8; 20],
    /// Delegator address whose historical redelegation is being corrected.
    pub delegator: [u8; 20],
    /// Fungible stake removed from the historically inflated validator aggregate.
    pub amount: DposTokenAmount,
}

/// Rewards and hardfork configuration used by Rust native finalization.
///
/// This is intentionally separate from `GenesisDposConfig`: DPoS genesis
/// fields describe validator/stake initialization, while rewards configuration
/// controls post-execution reward-stat planning and fixed-yield reward
/// distribution for finalized blocks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainRewardsConfig {
    /// Committee size used by legacy rewards stats for max vote-weight bounds.
    pub committee_size: u32,
    /// First period where Magnolia fee rewards are active.
    pub magnolia_period: FinalChainBlockNumber,
    /// First period where the exact legacy Phalaenopsis DPoS escrow-transfer
    /// selector is active.
    ///
    /// A value of `u64::MAX` disables the compatibility action outside
    /// configured networks.
    pub phalaenopsis_period: FinalChainBlockNumber,
    /// First period where Aspen part-one DAG reward counting is active.
    pub aspen_part_one_period: FinalChainBlockNumber,
    /// First period where the legacy pre-Aspen `claimAllRewards(uint32)` ABI is disabled.
    ///
    /// A value of `u64::MAX` keeps the compatibility ABI enabled for local
    /// rewrite tests that do not configure the hardfork boundary.
    pub fix_claim_all_block_num: FinalChainBlockNumber,
    /// First period where a one-time redelegation hardfork stake correction is applied.
    ///
    /// A value of `u64::MAX` disables correction outside configured hardforks.
    pub fix_redelegate_block_num: FinalChainBlockNumber,
    /// First period where Aspen part-two dynamic-yield rewards are active.
    ///
    /// Period zero activates the rule at genesis. `u64::MAX` disables it for
    /// rewrite tests and local configurations without a hardfork boundary.
    pub aspen_part_two_period: FinalChainBlockNumber,
    /// Ordered redelegation stake corrections applied when
    /// `fix_redelegate_block_num` is reached.
    pub redelegations: Vec<RedelegationCorrection>,
    /// Maximum percentage of a block reward paid to the PBFT block author as a
    /// cert-vote inclusion bonus.
    pub max_block_author_reward_percent: u16,
    /// Percentage of a block reward allocated to DAG proposers when the
    /// finalized period has cert-vote weight.
    pub dag_proposers_reward_percent: u16,
    /// Fixed annual DPoS yield percentage used before Aspen part two.
    pub yield_percentage: u16,
    /// Configured fixed-yield block count per year.
    pub dpos_blocks_per_year: u32,
    /// Legacy DPoS undelegation locking period before Cornus overrides it.
    pub dpos_delegation_locking_period: u64,
    /// First period where Cornus DPoS V2 undelegation methods are active.
    pub cornus_period: FinalChainBlockNumber,
    /// DPoS undelegation locking period after Cornus and before Cacti.
    pub cornus_delegation_locking_period: u64,
    /// Genesis account balance sum used by Aspen supply migration.
    ///
    /// Aspen part-two supply migration adds this value to the durable
    /// part-one minted-token counter and generated rewards.
    /// `None` preserves the existing local-construction behavior that derives
    /// the sum from genesis accounts; `Some(0)` is an explicitly configured
    /// zero and remains distinct at the Rust boundary.
    pub genesis_balance_sum: Option<DposTokenAmount>,
    /// Aspen part-two maximum fungible token supply.
    pub aspen_max_supply: DposTokenAmount,
    /// Aspen part-one generated rewards. Aspen part-two migration adds this to
    /// the genesis balance sum and the pre-migration minted-token counter.
    pub aspen_generated_rewards: DposTokenAmount,
    /// First period where Cacti reward stats provide dynamic blocks-per-year.
    /// Period zero activates the rule at genesis; `u64::MAX` disables it.
    pub cacti_period: FinalChainBlockNumber,
    /// DPoS undelegation locking period after Cacti.
    pub cacti_delegation_locking_period: u64,
    /// Number of finalized blocks a validator remains jailed before Cacti.
    pub magnolia_jail_time: u64,
    /// Number of finalized blocks a validator remains jailed after Cacti.
    pub cacti_jail_time: u64,
    /// Rewards distribution frequency changes keyed by starting period.
    pub rewards_distribution_frequency: Vec<(FinalChainBlockNumber, u32)>,
}

impl Default for FinalChainRewardsConfig {
    fn default() -> Self {
        Self {
            committee_size: 0,
            magnolia_period: FinalChainBlockNumber::GENESIS,
            phalaenopsis_period: FinalChainBlockNumber::MAX,
            aspen_part_one_period: FinalChainBlockNumber::GENESIS,
            fix_claim_all_block_num: FinalChainBlockNumber::MAX,
            fix_redelegate_block_num: FinalChainBlockNumber::MAX,
            aspen_part_two_period: FinalChainBlockNumber::MAX,
            max_block_author_reward_percent: 0,
            dag_proposers_reward_percent: 0,
            yield_percentage: 0,
            dpos_blocks_per_year: 0,
            dpos_delegation_locking_period: 0,
            cornus_period: FinalChainBlockNumber::GENESIS,
            cornus_delegation_locking_period: 0,
            genesis_balance_sum: None,
            aspen_max_supply: DposTokenAmount::zero(),
            aspen_generated_rewards: DposTokenAmount::zero(),
            cacti_period: FinalChainBlockNumber::MAX,
            cacti_delegation_locking_period: 0,
            magnolia_jail_time: 0,
            cacti_jail_time: 0,
            rewards_distribution_frequency: Vec::new(),
            redelegations: Vec::new(),
        }
    }
}

/// Validator stake entry returned from the Rust DPoS read model.
///
/// The stake bytes keep the unsigned big-endian shape used by C++ `u256`
/// conversions at the bridge boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DposValidatorStake {
    /// Validator account address bytes in canonical address order.
    pub address: [u8; 20],
    /// Validator total stake as an unsigned big-endian integer byte string.
    pub stake: Vec<u8>,
}

/// Eligible validator vote-count entry returned from the Rust DPoS read model.
///
/// Entries represent validators with nonzero eligible vote count at the queried
/// block. Addresses are sorted by the Rust caller before crossing the bridge.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DposValidatorVoteCount {
    /// Validator account address bytes in canonical address order.
    pub address: [u8; 20],
    /// Eligible vote count for this validator.
    pub vote_count: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpos_token_amount_checks_ingress_and_arithmetic_boundaries() {
        assert_eq!(
            DposTokenAmount::try_from_be_slice(&[]).unwrap(),
            DposTokenAmount::zero()
        );
        assert_eq!(
            DposTokenAmount::try_from_be_slice(&[0, 1])
                .unwrap()
                .as_u256(),
            U256::one()
        );
        assert_eq!(
            DposTokenAmount::try_from_be_slice(&[0xff; 32])
                .unwrap()
                .into_u256(),
            U256::MAX
        );
        assert!(DposTokenAmount::try_from_be_slice(&[0; 33]).is_err());

        let one = DposTokenAmount::from(U256::one());
        let two = DposTokenAmount::from(U256::from(2));
        assert_eq!(one.checked_add(one), Some(two));
        assert_eq!(two.checked_sub(one), Some(one));
        assert_eq!(one.checked_mul_u64(2), Some(two));
        assert_eq!(two.checked_div(one), Some(U256::from(2)));
        assert_eq!(two.checked_div(DposTokenAmount::zero()), None);
        assert_eq!(DposTokenAmount::from(U256::MAX).checked_add(one), None);
        assert_eq!(DposTokenAmount::zero().checked_sub(one), None);
        assert_eq!(DposTokenAmount::from(U256::MAX).checked_mul_u64(2), None);
        assert_eq!(one.to_fixed_be_bytes()[31], 1);
    }
}
