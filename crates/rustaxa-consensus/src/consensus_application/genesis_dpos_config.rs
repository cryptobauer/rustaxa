//! Encode the period-zero DPoS policy and initial validators for concrete state.

use super::ConsensusFinalChainConfig;
use anyhow::Result;
use rustaxa_types::codec::rlp::genesis::{GenesisDpos, GenesisValidator, encode_dpos_config};
use rustaxa_types::final_chain::DposTokenAmount;

impl ConsensusFinalChainConfig {
    /// Reject delegation amounts and timing fields that exceed their encoded widths.
    pub fn genesis_dpos_config_rlp(&self) -> Result<Vec<u8>> {
        let policy = &self.genesis_dpos;
        let rewards = &self.rewards;
        let validators = self
            .genesis_validators
            .iter()
            .map(|v| {
                let mut delegations = std::collections::BTreeMap::new();
                for (address, amount) in &v.delegations {
                    delegations.insert(
                        (*address).into(),
                        DposTokenAmount::try_from_be_slice(amount)?.as_u256(),
                    );
                }
                Ok(GenesisValidator {
                    address: v.address.into(),
                    owner: v.metadata.owner.into(),
                    vrf_key: v.vrf_key.into(),
                    commission: v.metadata.commission,
                    endpoint: v.metadata.endpoint.clone(),
                    description: v.metadata.description.clone(),
                    delegations,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(encode_dpos_config(&GenesisDpos {
            eligibility_balance_threshold: policy.eligibility_balance_threshold.as_u256(),
            vote_eligibility_balance_step: policy.vote_eligibility_balance_step.as_u256(),
            validator_maximum_stake: policy.validator_maximum_stake.as_u256(),
            minimum_deposit: policy.minimum_deposit.as_u256(),
            max_block_author_reward: rewards.max_block_author_reward_percent,
            dag_proposers_reward: rewards.dag_proposers_reward_percent,
            commission_change_delta: policy.commission_change_delta,
            commission_change_frequency: policy.commission_change_frequency,
            delegation_delay: policy.delegation_delay.try_into()?,
            delegation_locking_period: rewards.dpos_delegation_locking_period.try_into()?,
            blocks_per_year: rewards.dpos_blocks_per_year,
            yield_percentage: rewards.yield_percentage,
            validators,
        }))
    }
}
