//! Validator presence, commission, and reward pool updates for a distribution.

use super::*;

pub(super) enum RewardValidators<'a> {
    Snapshot(&'a mut DposSnapshot),
    Trie,
}

impl RewardValidators<'_> {
    pub(super) fn commission(
        &self,
        address: [u8; 20],
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> Result<Option<u16>, FinalChainNativeSessionError> {
        match self {
            Self::Snapshot(snapshot) => {
                if !snapshot.total_stakes.contains_key(&address) {
                    return Ok(None);
                }
                snapshot
                    .validator_metadata
                    .get(&address)
                    .map(|metadata| Some(metadata.commission))
                    .ok_or_else(|| domain("selected reward validator metadata is absent"))
            }
            Self::Trie => {
                let ConcreteRead::Present(bytes) =
                    trace.current(DPOS_CONTRACT_ADDRESS, custody::validator_key(address))?
                else {
                    return Ok(None);
                };
                let commission = semantic_port::decode_validator_facts(&bytes, true)?.1;
                // Taraxa's AddValidatorRewards also checks the iterable map position.
                let key = ConcreteStorageKey(concrete_storage_key(&[&[0, 5, 2], &address]));
                match trace.current(DPOS_CONTRACT_ADDRESS, key)? {
                    ConcreteRead::Present(position)
                        if position.len() == 4 && position != [0; 4] =>
                    {
                        Ok(Some(commission))
                    }
                    _ => Err(raw_integrity(
                        "reward validator",
                        "missing or invalid validator position",
                    )),
                }
            }
        }
    }

    pub(super) fn credit(
        &mut self,
        commission: u16,
        address: [u8; 20],
        minted: U256,
        fee: U256,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> Result<(), FinalChainNativeSessionError> {
        let key = custody::rewards_key(address);
        let current = trace.expectation(DPOS_CONTRACT_ADDRESS, key)?;
        if let Self::Snapshot(snapshot) = self {
            validate_raw_value(
                &current,
                &custody::encode_rewards(snapshot, address),
                "validator rewards",
            )?;
        }
        let ConcreteRead::Present(bytes) = current else {
            return Err(domain("selected validator rewards are absent"));
        };
        let updated = ValidatorRewards::credit(&bytes, commission, minted, fee)?;
        trace.put(DPOS_CONTRACT_ADDRESS, key, updated.encode())?;
        if let Self::Snapshot(snapshot) = self {
            snapshot.commission_rewards.insert(
                address,
                StoredDposTokenAmount::canonical_u256_after_mutation(updated.commission),
            );
            snapshot.delegator_rewards.insert(
                address,
                StoredDposTokenAmount::canonical_u256_after_mutation(updated.delegator),
            );
        }
        Ok(())
    }
}
