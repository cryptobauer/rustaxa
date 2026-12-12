//! Resolve validator details and owner information from the trie for DPoS queries.
use super::*;

impl View<'_> {
    fn owner(&self, address: Address) -> anyhow::Result<Address> {
        self.slot(custody::validator_owner_key(address))?
            .map(|bytes| {
                bytes
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("Invalid DPoS owner address"))
            })
            .transpose()
            .map(Option::unwrap_or_default)
    }
    fn validator_info(&self, address: Address, extended: bool) -> anyhow::Result<Option<Vec<u8>>> {
        let Some(row) = self.slot(custody::validator_key(address))? else {
            return Ok(None);
        };
        let (stake, commission, last_commission_change, _, count) =
            semantic_port::decode_validator_facts(&row, extended)?;
        let info = self.required(custody::validator_info_key(address))?;
        let info = self.tuple(&info, "validator info")?;
        let metadata = DposValidatorMetadata {
            owner: self.owner(address)?,
            commission,
            last_commission_change,
            description: info.val_at(0)?,
            endpoint: info.val_at(1)?,
        };
        let rewards = self.required(custody::rewards_key(address))?;
        let commission_reward: U256 = self.tuple(&rewards, "validator rewards")?.val_at(1)?;
        FinalChain::encode_validator_basic_info(
            &stake.to_big_endian(),
            &commission_reward.to_big_endian(),
            &metadata,
            count,
        )
        .map(Some)
    }
    pub(super) fn validator(
        &self,
        address: Address,
        extended: bool,
    ) -> anyhow::Result<Option<Vec<u8>>> {
        Ok(self
            .validator_info(address, extended)?
            .map(|info| [abi_word_from_u64(32).as_slice(), &info].concat()))
    }
    pub(super) fn validators(
        &self,
        owner: Option<Address>,
        batch: u32,
        extended: bool,
    ) -> anyhow::Result<Vec<u8>> {
        let size = DPOS_GET_VALIDATORS_MAX_COUNT as u32;
        let (addresses, mut end) = if owner.is_some() {
            self.addresses(&[0, 5], 0, self.count(&[0, 5])?)?
        } else {
            self.addresses(&[0, 5], batch, size)?
        };
        let mut skip = if owner.is_some() {
            batch.wrapping_mul(size)
        } else {
            0
        };
        let mut payloads = Vec::new();
        for address in addresses {
            if let Some(owner) = owner
                && self.owner(address)? != owner
            {
                continue;
            }
            if skip > 0 {
                skip -= 1;
                continue;
            }
            if payloads.len() == size as usize {
                end = false;
                break;
            }
            let info = self
                .validator_info(address, extended)?
                .context("Missing indexed DPoS validator")?;
            payloads.push(
                [
                    abi_word_from_address(address).as_slice(),
                    &abi_word_from_u64(64),
                    &info,
                ]
                .concat(),
            );
        }
        FinalChain::encode_validator_payloads(payloads, end)
    }
}
