//! Read delegation principal and reward indices from trie rows for DPoS queries.
use super::*;

impl View<'_> {
    fn principal(&self, delegator: Address, validator: Address) -> anyhow::Result<(U256, u64)> {
        let raw = self.required(custody::delegation_key(validator, delegator))?;
        let row = self.tuple(&raw, "delegation")?;
        Ok((row.val_at(0)?, row.val_at(1)?))
    }
    pub(super) fn total_delegation(&self, delegator: Address) -> anyhow::Result<Vec<u8>> {
        let prefix = custody::delegator_validators_prefix(delegator);
        let mut total = BigUint::default();
        let count = self.count(&prefix)?;
        for position in 1..=count {
            let address = self.item(&prefix, position)?;
            total += BigUint::from_bytes_be(&self.principal(delegator, address)?.0.to_big_endian());
        }
        Ok(DposRewardGraph::reward_to_u256_abi(&total).to_vec())
    }
    fn reward_index(&self, validator: Address, block: u64) -> anyhow::Result<DposRewardIndex> {
        let raw = self.required(custody::reward_node_key(validator, block))?;
        let row = self.tuple(&raw, "reward state")?;
        let _: u64 = row.val_at(1)?;
        Ok(DposRewardIndex::from_canonical_bytes(
            row.at(0)?.data()?,
            "reward state",
        )?)
    }
    pub(super) fn delegations(
        &self,
        read: &DposDelegationPageRead,
        maximum: U256,
        extended: bool,
    ) -> anyhow::Result<Vec<u8>> {
        let (addresses, end) = self.addresses(
            &custody::delegator_validators_prefix(read.delegator),
            read.batch,
            DPOS_GET_DELEGATIONS_MAX_COUNT as u32,
        )?;
        let maximum = BigUint::from_bytes_be(&maximum.to_big_endian());
        let mut rows = Vec::new();
        for address in addresses {
            let (principal, cursor) = self.principal(read.delegator, address)?;
            let validator = self.required(custody::validator_key(address))?;
            let (total, _, _, head, _) =
                semantic_port::decode_validator_facts(&validator, extended)?;
            let pool = self.required(custody::rewards_key(address))?;
            let pool: U256 = self.tuple(&pool, "validator rewards")?.val_at(0)?;
            let current = self.reward_index(address, head)?;
            let old = self.reward_index(address, cursor)?;
            let mut row = abi_word_from_address(address).to_vec();
            row.extend(principal.to_big_endian());
            let word = if total.is_zero() {
                [0; 32]
            } else {
                let index = current.advance(
                    BigUint::from_bytes_be(&pool.to_big_endian()),
                    maximum.clone(),
                    BigUint::from_bytes_be(&total.to_big_endian()),
                )?;
                reward_word(&index, &old, principal, &maximum)?
            };
            row.extend(word);
            rows.push(row);
        }
        Ok(static_page(rows, end))
    }
}

// Go's big.Int.Div rounds a negative reward down. The ABI encoder keeps its low 256 bits.
fn reward_word(
    index: &DposRewardIndex,
    old: &DposRewardIndex,
    principal: U256,
    maximum: &BigUint,
) -> anyhow::Result<[u8; 32]> {
    ensure!(
        *maximum != BigUint::default(),
        "Invalid zero DPoS maximum stake"
    );
    let stake = BigUint::from_bytes_be(&principal.to_big_endian());
    if index >= old {
        return Ok(DposRewardGraph::reward_to_u256_abi(&index.reward_since(
            old,
            stake,
            maximum.clone(),
        )?));
    }
    let decrease = BigUint::from_bytes_be(&old.to_canonical_bytes())
        - BigUint::from_bytes_be(&index.to_canonical_bytes());
    let magnitude = (decrease * stake + maximum - 1u8) / maximum;
    let truncated = U256::from_big_endian(&DposRewardGraph::reward_to_u256_abi(&magnitude));
    Ok(U256::zero().overflowing_sub(truncated).0.to_big_endian())
}

#[test]
fn regressed_reward_cursor_matches_go_division_and_abi() {
    let word = reward_word(
        &DposRewardIndex::zero(),
        &DposRewardIndex::from(BigUint::from(5u8)),
        3u64.into(),
        &BigUint::from(10u8),
    )
    .unwrap();
    assert_eq!(U256::from_big_endian(&word), U256::MAX - 1);
}
