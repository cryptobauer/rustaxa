//! Authenticated DPoS point reads and validator enumeration.

use super::*;
use anyhow::Context;
use rustaxa_storage::{ConcreteStateReader, Storage};
use rustaxa_types::codec::rlp::final_chain::StoredBlockHeaderRlp;
use rustaxa_types::{
    DposValidatorStake, DposValidatorVoteCount, FinalChainBlockNumber, StoredFinalChainBlockHeader,
};

impl FinalizedEligibility {
    pub(crate) fn delayed(
        reader: ConcreteStateReader,
        storage: &Storage,
        requested: FinalChainBlockNumber,
        forks: &rustaxa_types::FinalChainRewardsConfig,
    ) -> Result<(Self, EligibilityPolicy)> {
        let policy = EligibilityPolicy::from_retained_config(&reader, requested, forks)?;
        let state = Self::at_header(reader, storage, policy.period.into())?;
        Ok((state, policy))
    }

    pub(crate) fn at_header(
        reader: ConcreteStateReader,
        storage: &Storage,
        period: FinalChainBlockNumber,
    ) -> Result<Self> {
        let raw = storage
            .final_chain()
            .block_header_raw(period.as_u64())?
            .with_context(|| {
                format!(
                    "Missing finalized header for DPoS at period {}",
                    period.as_u64()
                )
            })?;
        let header = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&raw))?;
        let identity = ConcreteStateIdentity {
            period,
            state_root: header.state_root.0,
        };
        Self::new(
            Arc::new(reader.into_retained_checkpoint(identity)?),
            identity,
        )
    }

    pub(crate) fn vrf_key(&self, validator: [u8; 20]) -> Result<Option<[u8; 32]>> {
        self.slot(FE, hash(&[&[0, 4], &validator]))?
            .map(|bytes| {
                bytes
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("Invalid DPoS VRF key length"))
            })
            .transpose()
    }

    fn validator_addresses(&self) -> Result<Vec<[u8; 20]>> {
        let Some(bytes) = self.slot(FE, hash(&[&[0, 5, 1]]))? else {
            return Ok(Vec::new());
        };
        let count = u32::from_le_bytes(
            bytes
                .try_into()
                .map_err(|_| anyhow::anyhow!("Invalid DPoS validator count length"))?,
        );
        let mut addresses = Vec::new();
        for index in 1..=count {
            let row = self
                .slot(FE, hash(&[&[0, 5, 2], &index.to_le_bytes()]))?
                .context("Missing indexed DPoS validator")?;
            addresses.push(
                row.try_into()
                    .map_err(|_| anyhow::anyhow!("Invalid indexed DPoS validator address"))?,
            );
        }
        addresses.sort_unstable();
        ensure!(
            addresses.windows(2).all(|p| p[0] != p[1]),
            "Duplicate indexed DPoS validator"
        );
        Ok(addresses)
    }

    pub(crate) fn validator_stakes(&self) -> Result<Vec<DposValidatorStake>> {
        self.validator_addresses()?
            .into_iter()
            .map(|address| {
                Ok(DposValidatorStake {
                    address,
                    stake: crate::final_chain::u256_to_big_endian(
                        self.validator_stake(address)?
                            .context("Missing indexed DPoS validator stake")?,
                    ),
                })
            })
            .collect()
    }

    pub(crate) fn validator_vote_counts(
        &self,
        policy: &EligibilityPolicy,
    ) -> Result<Vec<DposValidatorVoteCount>> {
        let mut output = Vec::new();
        for address in self.validator_addresses()? {
            let vote_count = self.validator_votes(address, policy)?;
            if vote_count > 0 {
                output.push(DposValidatorVoteCount {
                    address,
                    vote_count,
                });
            }
        }
        Ok(output)
    }

    pub(crate) fn total_delegated(&self) -> Result<Vec<u8>> {
        self.amount(5)
    }

    pub(crate) fn total_supply(&self) -> Result<Vec<u8>> {
        self.amount(7)
    }

    fn amount(&self, field: u8) -> Result<Vec<u8>> {
        let bytes = self.slot(FE, hash(&[&[field]]))?.unwrap_or_default();
        ensure!(bytes.len() <= 32, "Invalid DPoS amount length");
        Ok(crate::final_chain::u256_to_big_endian(
            U256::from_big_endian(&bytes),
        ))
    }

    pub(crate) fn current_yield(&self) -> Result<u64> {
        match self.slot(FE, hash(&[&[8]]))? {
            Some(raw) => Ok(exact(&raw)?.as_val()?),
            None => Ok(0),
        }
    }
}
