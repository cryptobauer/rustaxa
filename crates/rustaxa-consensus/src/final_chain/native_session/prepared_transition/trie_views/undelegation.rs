//! Read undelegations in both storage formats and count the reads for V2 gas accounting.
use super::*;

impl View<'_> {
    pub(super) fn undelegation(
        &self,
        delegator: Address,
        validator: Address,
        id: Option<u64>,
    ) -> anyhow::Result<Option<Vec<u8>>> {
        let key = match id {
            Some(id) => custody::undelegation_v2_key(delegator, validator, id),
            None => custody::undelegation_v1_key(delegator, validator),
        };
        let Some(bytes) = self.slot(key)? else {
            return Ok(None);
        };
        let row = self.tuple(&bytes, "undelegation")?;
        let body = if id.is_some() {
            row.at(0)?
        } else {
            row.clone()
        };
        ensure!(body.item_count()? == 2, "Invalid DPoS undelegation body");
        let amount: U256 = body.val_at(0)?;
        let mut output = amount.to_big_endian().to_vec();
        output.extend(abi_word_from_u64(body.val_at(1)?));
        output.extend(abi_word_from_address(validator));
        let position = self.slot(custody::iterable_position_key(&[0, 5], &validator))?;
        let exists = position
            .map(|v| {
                <[u8; 4]>::try_from(v)
                    .map(u32::from_le_bytes)
                    .map_err(|_| anyhow::anyhow!("Invalid DPoS validator position"))
            })
            .transpose()?
            .unwrap_or_default()
            != 0;
        output.extend(abi_word_from_bool(exists));
        if id.is_some() {
            output.extend(abi_word_from_u64(row.val_at(1)?));
        }
        Ok(Some(output))
    }
    pub(super) fn undelegations(&self, r: &DposUndelegationPageRead) -> anyhow::Result<Vec<u8>> {
        let (validators, end) = self.addresses(
            &custody::undelegation_v1_validators_prefix(r.delegator),
            r.batch,
            DPOS_GET_UNDELEGATIONS_MAX_COUNT as u32,
        )?;
        let mut rows = Vec::new();
        for validator in validators {
            if let Some(row) = self.undelegation(r.delegator, validator, None)? {
                rows.push(row);
            }
        }
        Ok(static_page(rows, end))
    }
    pub(super) fn v2_gas_reads(&self, r: &DposUndelegationPageRead) -> anyhow::Result<u64> {
        let size = DPOS_GET_UNDELEGATIONS_MAX_COUNT as u64;
        let mut skip = u64::from(r.batch) * size;
        let mut left = size;
        let mut reads = 0;
        let prefix = custody::undelegation_validators_prefix(r.delegator);
        for position in 1..=self.count(&prefix)? {
            let validator = self.item(&prefix, position)?;
            let count =
                u64::from(self.count(&custody::undelegation_ids_prefix(r.delegator, validator))?);
            reads += 2;
            let take = count.saturating_sub(skip).min(left);
            skip = skip.saturating_sub(count);
            reads += take * 2;
            left -= take;
            if left == 0 {
                break;
            }
        }
        Ok(reads)
    }
    pub(super) fn undelegations_v2(&self, r: &DposUndelegationPageRead) -> anyhow::Result<Vec<u8>> {
        let size = DPOS_GET_UNDELEGATIONS_MAX_COUNT as u32;
        let mut skip = r.batch.wrapping_mul(size);
        let mut rows = Vec::new();
        let prefix = custody::undelegation_validators_prefix(r.delegator);
        let count = self.count(&prefix)?;
        for position in 1..=count {
            let validator = self.item(&prefix, position)?;
            let ids = custody::undelegation_ids_prefix(r.delegator, validator);
            let n = self.count(&ids)?;
            if n <= skip {
                skip -= n;
                continue;
            }
            let end = skip.saturating_add(size - rows.len() as u32).min(n);
            for idx in skip..end {
                let id = u64::from_le_bytes(self.item(&ids, idx + 1)?);
                if let Some(row) = self.undelegation(r.delegator, validator, Some(id))? {
                    rows.push(row);
                }
            }
            skip = 0;
            if rows.len() == size as usize {
                return Ok(static_page(rows, position == count && end == n));
            }
        }
        Ok(static_page(rows, true))
    }
}
