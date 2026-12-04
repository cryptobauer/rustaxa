//! Taraxa flushes the aggregate counters before the configured redelegation correction.

use super::*;

pub(super) fn amount(
    trace: &mut FinalChainNativeRawTrace<'_>,
    field: u8,
) -> Result<U256, FinalChainNativeSessionError> {
    match trace.current(DPOS_CONTRACT_ADDRESS, key(field))? {
        ConcreteRead::Present(bytes) if bytes.len() <= 32 => Ok(U256::from_big_endian(&bytes)),
        ConcreteRead::Present(_) => Err(raw_integrity("DPoS amount", "invalid scalar width")),
        ConcreteRead::Absent | ConcreteRead::Tombstone => Ok(U256::zero()),
    }
}

pub(super) struct Totals {
    pub(super) delegated: U256,
    votes: u64,
}

impl Totals {
    pub(super) fn read(
        trace: &mut FinalChainNativeRawTrace<'_>,
        delta: &TrieStakeDelta,
    ) -> Result<Self, FinalChainNativeSessionError> {
        let votes = amount(trace, 4)?;
        if votes > U256::from(u64::MAX) {
            return Err(raw_integrity("eligible votes", "invalid scalar width"));
        }
        let votes = u64::try_from(BigInt::from(votes.low_u64()) + &delta.votes)
            .map_err(|_| domain("eligible vote count out of range"))?;
        let prior =
            BigInt::from_bytes_be(num_bigint::Sign::Plus, &amount(trace, 5)?.to_big_endian());
        let (sign, bytes) = (prior + &delta.delegated).to_bytes_be();
        if sign == num_bigint::Sign::Minus || bytes.len() > 32 {
            return Err(domain("aggregate delegated amount out of range"));
        }
        Ok(Self {
            delegated: U256::from_big_endian(&bytes),
            votes,
        })
    }

    pub(super) fn commit(
        &self,
        trace: &mut FinalChainNativeRawTrace<'_>,
        delta: &TrieStakeDelta,
    ) -> Result<(), FinalChainNativeSessionError> {
        if delta.votes != BigInt::default() {
            trace.put(
                DPOS_CONTRACT_ADDRESS,
                key(4),
                concrete_compact_u64(self.votes),
            )?;
        }
        if delta.delegated != BigInt::default() {
            trace.put(
                DPOS_CONTRACT_ADDRESS,
                key(5),
                concrete_u256_bytes(self.delegated),
            )?;
        }
        Ok(())
    }
}

pub(super) fn correct_redelegations(
    owner: &FinalChain,
    period: FinalChainBlockNumber,
    trace: &mut FinalChainNativeRawTrace<'_>,
) -> Result<(), FinalChainNativeSessionError> {
    if period != owner.rewards_config.fix_redelegate_block_num {
        return Ok(());
    }
    let extended = owner.magnolia_active(period);
    for item in &owner.rewards_config.redelegations {
        let validator_key = custody::validator_key(item.validator);
        let delegation_key = custody::delegation_key(item.validator, item.delegator);
        let ConcreteRead::Present(delegation) =
            trace.current(DPOS_CONTRACT_ADDRESS, delegation_key)?
        else {
            return Err(raw_integrity(
                "redelegation correction",
                "missing delegation",
            ));
        };
        let delegation = exact_rlp(&delegation, "redelegation correction")?;
        if delegation
            .item_count()
            .map_err(|e| raw_integrity("delegation", e))?
            != 2
        {
            return Err(raw_integrity(
                "redelegation correction",
                "invalid delegation",
            ));
        }
        let cursor: u64 = delegation
            .val_at(1)
            .map_err(|e| raw_integrity("delegation reward height", e))?;
        let ConcreteRead::Present(row) = trace.current(DPOS_CONTRACT_ADDRESS, validator_key)?
        else {
            return Err(raw_integrity(
                "redelegation correction",
                "missing validator",
            ));
        };
        let (stake, commission, changed, old_head, count) =
            semantic_port::decode_validator_facts(&row, extended)?;
        if !matches!(
            trace.current(
                DPOS_CONTRACT_ADDRESS,
                custody::reward_node_key(item.validator, cursor)
            )?,
            ConcreteRead::Present(_)
        ) || matches!(
            trace.current(
                DPOS_CONTRACT_ADDRESS,
                custody::reward_node_key(item.validator, old_head)
            )?,
            ConcreteRead::Present(_)
        ) {
            return Err(raw_integrity(
                "redelegation correction",
                "unexpected reward state",
            ));
        }
        let corrected = stake
            .checked_sub(item.amount.as_u256())
            .ok_or_else(|| domain("redelegation correction exceeds validator stake"))?;
        let replacement = semantic_port::encode_validator_facts(
            (corrected, commission, changed, cursor, count),
            extended,
        );
        trace.put(DPOS_CONTRACT_ADDRESS, validator_key, replacement)?;
    }
    Ok(())
}
