//! Validated inputs to FinalChain genesis construction.

use super::*;

pub(super) struct PreparedFinalChainGenesis {
    pub(super) native_configuration_seed: crate::execution_configuration::NativeConfigurationSeed,
    pub(super) genesis_accounts: HashMap<[u8; 20], Account>,
    pub(super) genesis_vrf_keys: HashMap<[u8; 20], [u8; 32]>,
    pub(super) genesis_dpos_snapshot: DposSnapshot,
    pub(super) rewards_config: FinalChainRewardsConfig,
    pub(super) dag_vdf_sortition_max_vote_count: u64,
}

pub(super) fn fresh_validator_rows(
    snapshot: &DposSnapshot,
    rewards: &FinalChainRewardsConfig,
) -> ValidatorRowAuthority {
    let shape = if rewards.magnolia_period.is_genesis() {
        ValidatorRowShape::Extended
    } else {
        ValidatorRowShape::LegacyV1
    };
    ValidatorRowAuthority::Complete(
        snapshot
            .total_stakes
            .keys()
            .map(|address| (*address, shape))
            .collect(),
    )
}
