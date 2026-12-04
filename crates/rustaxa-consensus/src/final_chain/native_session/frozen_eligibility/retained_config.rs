//! Selects vote parameters from the retained Taraxa configuration at the query period.

use super::EligibilityPolicy;
use anyhow::{Context, Result, ensure};
use rustaxa_storage::ConcreteStateReader;
use rustaxa_types::{FinalChainBlockNumber, FinalChainRewardsConfig};

impl EligibilityPolicy {
    pub(crate) fn from_retained_config(
        reader: &ConcreteStateReader,
        requested: FinalChainBlockNumber,
        forks: &FinalChainRewardsConfig,
    ) -> Result<Self> {
        let raw = reader
            .dpos_config_rlp_at(requested)?
            .context("Missing retained DPoS configuration for requested period")?;
        Self::from_config_rlp(&raw, requested, forks)
    }

    pub(crate) fn from_config_rlp(
        raw: &[u8],
        requested: FinalChainBlockNumber,
        forks: &FinalChainRewardsConfig,
    ) -> Result<Self> {
        let config = super::exact(raw)?;
        // The Go DPOSConfig record stores thirteen fields in declaration order.
        let (validators, offset) = config.at_with_offset(12)?;
        ensure!(
            validators.is_list() && offset + validators.as_raw().len() == raw.len(),
            "Invalid retained DPoS configuration"
        );
        let delay: u32 = config.val_at(8)?;
        let period =
            FinalChainBlockNumber::new(requested.as_u64().saturating_sub(u64::from(delay)));
        Ok(Self {
            period: period.as_u64(),
            cacti: period >= forks.cacti_period,
            magnolia: period >= forks.magnolia_period,
            aspen: period >= forks.aspen_part_one_period,
            threshold: config.val_at(0)?,
            step: config.val_at(1)?,
            maximum: config.val_at(2)?,
        })
    }
}
