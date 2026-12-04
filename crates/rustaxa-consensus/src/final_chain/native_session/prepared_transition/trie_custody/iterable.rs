//! Taraxa's one-based iterable index and swap-with-last removal.
use super::*;

fn integer(trace: &mut Trace<'_>, key: ConcreteStorageKey) -> NativeResult<u32> {
    rows::read(trace, key)?.map_or(Ok(0), |bytes| {
        bytes
            .try_into()
            .map(u32::from_le_bytes)
            .map_err(|_| raw_integrity("iterable index", "invalid width"))
    })
}
pub(in crate::final_chain::native_session) fn exists(
    trace: &mut Trace<'_>,
    prefix: &[u8],
    item: &[u8],
) -> NativeResult<bool> {
    Ok(integer(trace, custody::iterable_position_key(prefix, item))? != 0)
}

pub(in crate::final_chain::native_session) fn add(
    trace: &mut Trace<'_>,
    prefix: &[u8],
    item: &[u8],
) -> NativeResult<u32> {
    if exists(trace, prefix, item)? {
        return Err(raw_integrity("iterable insert", "duplicate item"));
    }
    let key = custody::iterable_count_key(prefix);
    let pos = integer(trace, key)?
        .checked_add(1)
        .ok_or_else(|| raw_integrity("iterable count", "overflow"))?;
    trace.put(
        DPOS_CONTRACT_ADDRESS,
        custody::iterable_item_key(prefix, pos),
        item.to_vec(),
    )?;
    trace.put(
        DPOS_CONTRACT_ADDRESS,
        custody::iterable_position_key(prefix, item),
        pos.to_le_bytes().to_vec(),
    )?;
    trace.put(DPOS_CONTRACT_ADDRESS, key, pos.to_le_bytes().to_vec())?;
    Ok(pos)
}

pub(in crate::final_chain::native_session) fn remove(
    trace: &mut Trace<'_>,
    prefix: &[u8],
    item: &[u8],
) -> NativeResult<u32> {
    let count_key = custody::iterable_count_key(prefix);
    let count = integer(trace, count_key)?;
    let position_key = custody::iterable_position_key(prefix, item);
    let position = integer(trace, position_key)?;
    if position == 0 || position > count {
        return Err(raw_integrity("iterable removal", "invalid item position"));
    }
    let at = custody::iterable_item_key(prefix, position);
    if position == count {
        trace.put(DPOS_CONTRACT_ADDRESS, at, Vec::new())?;
        trace.put(DPOS_CONTRACT_ADDRESS, position_key, Vec::new())?;
    } else {
        let last_key = custody::iterable_item_key(prefix, count);
        let last = rows::read(trace, last_key)?
            .ok_or_else(|| raw_integrity("iterable removal", "missing last item"))?;
        if last.len() != item.len() {
            return Err(raw_integrity("iterable removal", "invalid last item width"));
        }
        trace.put(
            DPOS_CONTRACT_ADDRESS,
            custody::iterable_position_key(prefix, &last),
            position.to_le_bytes().to_vec(),
        )?;
        trace.put(DPOS_CONTRACT_ADDRESS, at, last)?;
        trace.put(DPOS_CONTRACT_ADDRESS, position_key, Vec::new())?;
        trace.put(DPOS_CONTRACT_ADDRESS, last_key, Vec::new())?;
    }
    let remaining = count - 1;
    trace.put(
        DPOS_CONTRACT_ADDRESS,
        count_key,
        remaining.to_le_bytes().to_vec(),
    )?;
    Ok(remaining)
}
