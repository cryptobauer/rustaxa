//! Staged validator, reward and delegation rows in Taraxa contract storage.
use super::*;

pub(in crate::final_chain::native_session) struct Validator {
    pub stake: U256,
    pub commission: u16,
    pub last_commission_change: u64,
    pub head: u64,
    pub undelegations: u16,
}

pub(in crate::final_chain::native_session) fn read(
    trace: &mut Trace<'_>,
    key: ConcreteStorageKey,
) -> NativeResult<Option<Vec<u8>>> {
    Ok(match trace.current(DPOS_CONTRACT_ADDRESS, key)? {
        ConcreteRead::Present(bytes) if bytes.is_empty() => None,
        ConcreteRead::Present(bytes) => Some(bytes),
        ConcreteRead::Absent | ConcreteRead::Tombstone => None,
    })
}

fn require_validator(trace: &mut Trace<'_>, address: Address) -> NativeResult<()> {
    if !iterable::exists(trace, &[0, 5], &address)? {
        return Err(raw_integrity("validator list", "missing validator"));
    }
    Ok(())
}

impl Validator {
    pub(in crate::final_chain::native_session) fn read(
        trace: &mut Trace<'_>,
        address: Address,
    ) -> NativeResult<Option<Self>> {
        let Some(bytes) = read(trace, custody::validator_key(address))? else {
            return Ok(None);
        };
        let row = exact_rlp(&bytes, "validator")?;
        let err = |e| raw_integrity("validator", e);
        let (base, count) = match row.item_count().map_err(err)? {
            2 => (row.at(0).map_err(err)?, row.val_at(1).map_err(err)?),
            4 => (row, 0),
            _ => return Err(raw_integrity("validator", "invalid field count")),
        };
        let (stake, commission, last_commission_change, head, undelegations) =
            decode_legacy_validator(&base, count)?;
        Ok(Some(Self {
            stake,
            commission,
            last_commission_change,
            head,
            undelegations,
        }))
    }
    pub(in crate::final_chain::native_session) fn save(
        &self,
        trace: &mut Trace<'_>,
        address: Address,
        magnolia: bool,
    ) -> NativeResult<()> {
        require_validator(trace, address)?;
        let mut base = rlp::RlpStream::new_list(4);
        base.append(&self.stake)
            .append(&self.commission)
            .append(&self.last_commission_change)
            .append(&self.head);
        let mut bytes = base.out().to_vec();
        if magnolia {
            let mut row = rlp::RlpStream::new_list(2);
            row.append_raw(&bytes, 1).append(&self.undelegations);
            bytes = row.out().to_vec();
        }
        trace.put(
            DPOS_CONTRACT_ADDRESS,
            custody::validator_key(address),
            bytes,
        )
    }
}

pub(in crate::final_chain::native_session) struct Delegation {
    pub stake: U256,
    pub cursor: u64,
}
impl Delegation {
    pub(in crate::final_chain::native_session) fn read(
        trace: &mut Trace<'_>,
        validator: Address,
        delegator: Address,
    ) -> NativeResult<Option<Self>> {
        let Some(bytes) = read(trace, custody::delegation_key(validator, delegator))? else {
            return Ok(None);
        };
        let row = exact_rlp(&bytes, "delegation")?;
        let err = |e| raw_integrity("delegation", e);
        if row.item_count().map_err(err)? != 2 {
            return Err(raw_integrity("delegation", "invalid field count"));
        }
        Ok(Some(Self {
            stake: row.val_at(0).map_err(err)?,
            cursor: row.val_at(1).map_err(err)?,
        }))
    }
    fn write(
        &self,
        trace: &mut Trace<'_>,
        validator: Address,
        delegator: Address,
    ) -> NativeResult<()> {
        let mut row = rlp::RlpStream::new_list(2);
        row.append(&self.stake).append(&self.cursor);
        trace.put(
            DPOS_CONTRACT_ADDRESS,
            custody::delegation_key(validator, delegator),
            row.out().to_vec(),
        )
    }
    pub(in crate::final_chain::native_session) fn save(
        &self,
        trace: &mut Trace<'_>,
        validator: Address,
        delegator: Address,
    ) -> NativeResult<()> {
        if !iterable::exists(
            trace,
            &custody::delegator_validators_prefix(delegator),
            &validator,
        )? {
            return Err(raw_integrity("delegator list", "missing validator"));
        }
        self.write(trace, validator, delegator)
    }
    pub(in crate::final_chain::native_session) fn create(
        &self,
        trace: &mut Trace<'_>,
        validator: Address,
        delegator: Address,
    ) -> NativeResult<()> {
        self.write(trace, validator, delegator)?;
        iterable::add(
            trace,
            &custody::delegator_validators_prefix(delegator),
            &validator,
        )?;
        Ok(())
    }
    pub(super) fn remove(
        trace: &mut Trace<'_>,
        validator: Address,
        delegator: Address,
    ) -> NativeResult<()> {
        trace.put(
            DPOS_CONTRACT_ADDRESS,
            custody::delegation_key(validator, delegator),
            Vec::new(),
        )?;
        iterable::remove(
            trace,
            &custody::delegator_validators_prefix(delegator),
            &validator,
        )?;
        Ok(())
    }
}

pub(in crate::final_chain::native_session) struct Rewards {
    pub pool: BigUint,
    pub commission: BigUint,
}

impl Rewards {
    pub(in crate::final_chain::native_session) fn read(
        trace: &mut Trace<'_>,
        address: Address,
    ) -> NativeResult<Self> {
        let bytes = read(trace, custody::rewards_key(address))?
            .ok_or_else(|| raw_integrity("validator rewards", "missing required row"))?;
        let row = exact_rlp(&bytes, "validator rewards")?;
        let err = |e| raw_integrity("validator rewards", e);
        if row.item_count().map_err(err)? != 2 {
            return Err(raw_integrity("validator rewards", "invalid field count"));
        }
        let amount = |i| -> NativeResult<BigUint> {
            let bytes: Vec<u8> = row.val_at(i).map_err(err)?;
            if bytes.first() == Some(&0) {
                return Err(raw_integrity("validator rewards", "leading zero"));
            }
            Ok(BigUint::from_bytes_be(&bytes))
        };
        Ok(Self {
            pool: amount(0)?,
            commission: amount(1)?,
        })
    }
    pub(in crate::final_chain::native_session) fn save(
        &self,
        trace: &mut Trace<'_>,
        address: Address,
    ) -> NativeResult<()> {
        require_validator(trace, address)?;
        let unsigned = |a: &BigUint| {
            if a == &BigUint::default() {
                Vec::new()
            } else {
                a.to_bytes_be()
            }
        };
        let mut row = rlp::RlpStream::new_list(2);
        row.append(&unsigned(&self.pool))
            .append(&unsigned(&self.commission));
        trace.put(
            DPOS_CONTRACT_ADDRESS,
            custody::rewards_key(address),
            row.out().to_vec(),
        )
    }
}
