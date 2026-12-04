//! Settles reward-node references in the order used by the Taraxa contract.

use super::super::trie_custody::{
    iterable,
    rows::{Delegation, Rewards, Validator},
};
use super::*;

pub(in crate::final_chain::native_session) struct RewardNode {
    pub(in crate::final_chain::native_session) index: BigUint,
    pub(in crate::final_chain::native_session) count: u32,
}

pub(in crate::final_chain::native_session) fn load_node(
    trace: &mut FinalChainNativeRawTrace<'_>,
    address: [u8; 20],
    period: u64,
) -> NativeResult<Option<RewardNode>> {
    let ConcreteRead::Present(bytes) = trace.current(
        DPOS_CONTRACT_ADDRESS,
        custody::reward_node_key(address, period),
    )?
    else {
        return Ok(None);
    };
    if bytes.is_empty() {
        return Ok(None);
    }
    let rlp = exact_rlp(&bytes, "reward node")?;
    let (count, raw_index) = (|| -> Result<_, rlp::DecoderError> {
        if rlp.item_count()? != 2 {
            return Err(rlp::DecoderError::RlpIncorrectListLen);
        }
        Ok((rlp.val_at(1)?, rlp.at(0)?.data()?))
    })()
    .map_err(|e| raw_integrity("reward node", e))?;
    if raw_index.first() == Some(&0) {
        return Err(raw_integrity("reward index", "noncanonical integer"));
    }
    Ok(Some(RewardNode {
        index: BigUint::from_bytes_be(raw_index),
        count,
    }))
}

pub(in crate::final_chain::native_session) fn save_node(
    trace: &mut FinalChainNativeRawTrace<'_>,
    address: [u8; 20],
    period: u64,
    node: &RewardNode,
) -> NativeResult<()> {
    let mut row = rlp::RlpStream::new_list(2);
    if node.index == BigUint::default() {
        row.append_empty_data();
    } else {
        row.append(&node.index.to_bytes_be());
    }
    row.append(&node.count);
    trace.put(
        DPOS_CONTRACT_ADDRESS,
        custody::reward_node_key(address, period),
        row.out().to_vec(),
    )
}

pub(in crate::final_chain::native_session) fn decrement(
    trace: &mut FinalChainNativeRawTrace<'_>,
    address: [u8; 20],
    period: u64,
) -> NativeResult<RewardNode> {
    let mut node = load_node(trace, address, period)?
        .ok_or_else(|| raw_integrity("reward node", "missing reference"))?;
    node.count = node.count.wrapping_sub(1);
    if node.count == 0 {
        trace.put(
            DPOS_CONTRACT_ADDRESS,
            custody::reward_node_key(address, period),
            Vec::new(),
        )?;
    } else {
        save_node(trace, address, period, &node)?;
    }
    Ok(node)
}

pub(in crate::final_chain::native_session) fn checkpoint(
    trace: &mut FinalChainNativeRawTrace<'_>,
    address: [u8; 20],
    validator: &mut Validator,
    rewards: &mut Rewards,
    period: u64,
    scale: U256,
) -> NativeResult<RewardNode> {
    let mut node = decrement(trace, address, validator.head)?;
    if !validator.stake.is_zero() {
        node.index += (&rewards.pool * BigUint::from_bytes_be(&scale.to_big_endian()))
            / BigUint::from_bytes_be(&validator.stake.to_big_endian());
    }
    node.count = 1;
    validator.head = period;
    rewards.pool = BigUint::default();
    Ok(node)
}

pub(in crate::final_chain::native_session) fn claim(
    trace: &mut FinalChainNativeRawTrace<'_>,
    accounts: &mut StagedDposAccountPort<'_>,
    logs: &mut Vec<FinalChainCallLog>,
    (validator, recipient): ([u8; 20], [u8; 20]),
    delegation: &Delegation,
    current: &RewardNode,
    scale: U256,
) -> NativeResult<()> {
    let previous = decrement(trace, validator, delegation.cursor)?;
    if scale.is_zero() {
        return Err(raw_integrity("reward scale", "zero maximum stake"));
    }
    // The signed Go calculation transfers only positive rewards.
    if current.index <= previous.index {
        return Ok(());
    }
    let reward = ((&current.index - previous.index)
        * BigUint::from_bytes_be(&delegation.stake.to_big_endian()))
        / BigUint::from_bytes_be(&scale.to_big_endian());
    if reward != BigUint::default() {
        payout(accounts, logs, recipient, validator, &reward, false)?;
    }
    Ok(())
}

pub(super) fn payout(
    accounts: &mut StagedDposAccountPort<'_>,
    logs: &mut Vec<FinalChainCallLog>,
    recipient: [u8; 20],
    validator: [u8; 20],
    reward: &BigUint,
    commission: bool,
) -> NativeResult<()> {
    transfer_dpos_contract_balance(
        accounts,
        recipient,
        reward,
        "Insufficient DPoS claim balance",
    )
    .map_err(custody::map_kernel_error)?;
    // Go packs the low 256 bits into the event after the full-width transfer.
    let word = DposRewardGraph::reward_to_u256_abi(reward);
    let amount = DposTokenAmount::from(U256::from_big_endian(&word));
    let log = if commission {
        dpos_commission_rewards_claimed_log(recipient, validator, amount)
    } else {
        dpos_rewards_claimed_log(recipient, validator, amount)
    }
    .map_err(custody::map_kernel_error)?;
    logs.push(FinalChainCallLog {
        address: log.address,
        topics: log.topics,
        data: log.data,
    });
    Ok(())
}

pub(in crate::final_chain::native_session) fn delete_validator_rows(
    trace: &mut FinalChainNativeRawTrace<'_>,
    address: [u8; 20],
) -> NativeResult<()> {
    for key in [
        custody::validator_key(address),
        custody::validator_info_key(address),
        custody::validator_owner_key(address),
        custody::validator_vrf_key(address),
        custody::rewards_key(address),
    ] {
        trace.put(DPOS_CONTRACT_ADDRESS, key, Vec::new())?;
    }
    iterable::remove(trace, &[0, 5], &address)?;
    Ok(())
}
