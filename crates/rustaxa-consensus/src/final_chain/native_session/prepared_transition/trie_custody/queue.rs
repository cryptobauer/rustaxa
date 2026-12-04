//! Physical V1 and V2 pending unstaking rows and their iterable indexes.
use super::*;

pub(super) struct Queue {
    pub delegator: Address,
    pub validator: Address,
    pub id: Option<u64>,
}
impl Queue {
    fn key(&self) -> ConcreteStorageKey {
        match self.id {
            None => custody::undelegation_v1_key(self.delegator, self.validator),
            Some(id) => custody::undelegation_v2_key(self.delegator, self.validator, id),
        }
    }
    pub(super) fn exists(&self, trace: &mut Trace<'_>) -> NativeResult<bool> {
        match self.id {
            None => iterable::exists(
                trace,
                &custody::undelegation_v1_validators_prefix(self.delegator),
                &self.validator,
            ),
            Some(id) => iterable::exists(
                trace,
                &custody::undelegation_ids_prefix(self.delegator, self.validator),
                &id.to_le_bytes(),
            ),
        }
    }
    pub(super) fn get(&self, trace: &mut Trace<'_>) -> NativeResult<(U256, u64)> {
        let bytes = rows::read(trace, self.key())?
            .ok_or_else(|| raw_integrity("undelegation", "missing indexed row"))?;
        let row = exact_rlp(&bytes, "undelegation")?;
        let err = |e| raw_integrity("undelegation", e);
        if row.item_count().map_err(err)? != 2 {
            return Err(raw_integrity("undelegation", "invalid field count"));
        }
        let base = if let Some(id) = self.id {
            if row.val_at::<u64>(1).map_err(err)? != id {
                return Err(raw_integrity("undelegation", "id mismatch"));
            }
            row.at(0).map_err(err)?
        } else {
            row
        };
        if base.item_count().map_err(err)? != 2 {
            return Err(raw_integrity("undelegation", "invalid base field count"));
        }
        Ok((base.val_at(0).map_err(err)?, base.val_at(1).map_err(err)?))
    }
    pub(super) fn remove(&self, trace: &mut Trace<'_>) -> NativeResult<()> {
        trace.put(DPOS_CONTRACT_ADDRESS, self.key(), Vec::new())?;
        if let Some(id) = self.id {
            if iterable::remove(
                trace,
                &custody::undelegation_ids_prefix(self.delegator, self.validator),
                &id.to_le_bytes(),
            )? == 0
            {
                iterable::remove(
                    trace,
                    &custody::undelegation_validators_prefix(self.delegator),
                    &self.validator,
                )?;
            }
        } else {
            iterable::remove(
                trace,
                &custody::undelegation_v1_validators_prefix(self.delegator),
                &self.validator,
            )?;
        }
        Ok(())
    }
    pub(super) fn create(
        trace: &mut Trace<'_>,
        delegator: Address,
        validator: Address,
        amount: U256,
        unlock: u64,
        v2: bool,
    ) -> NativeResult<Option<u64>> {
        let mut base = rlp::RlpStream::new_list(2);
        base.append(&amount).append(&unlock);
        let base = base.out();
        if !v2 {
            trace.put(
                DPOS_CONTRACT_ADDRESS,
                custody::undelegation_v1_key(delegator, validator),
                base.to_vec(),
            )?;
            iterable::add(
                trace,
                &custody::undelegation_v1_validators_prefix(delegator),
                &validator,
            )?;
            return Ok(None);
        }
        let last_key = custody::last_v2_id_key(delegator);
        let last = rows::read(trace, last_key)?.map_or(Ok(0), |bytes| {
            bytes
                .try_into()
                .map(u64::from_le_bytes)
                .map_err(|_| raw_integrity("last undelegation ID", "invalid width"))
        })?;
        let id = last.wrapping_add(1);
        trace.put(DPOS_CONTRACT_ADDRESS, last_key, id.to_le_bytes().to_vec())?;
        let mut row = rlp::RlpStream::new_list(2);
        row.append_raw(&base, 1).append(&id);
        trace.put(
            DPOS_CONTRACT_ADDRESS,
            custody::undelegation_v2_key(delegator, validator, id),
            row.out().to_vec(),
        )?;
        if iterable::add(
            trace,
            &custody::undelegation_ids_prefix(delegator, validator),
            &id.to_le_bytes(),
        )? == 1
        {
            iterable::add(
                trace,
                &custody::undelegation_validators_prefix(delegator),
                &validator,
            )?;
        }
        Ok(Some(id))
    }
}
