//! Constructs native DPoS and slashing event topics and data.

use super::*;

pub(super) fn dpos_delegated_log(
    delegator: [u8; 20],
    validator: [u8; 20],
    amount: U256,
) -> Result<ReceiptLog, anyhow::Error> {
    dpos_amount_log(
        DPOS_DELEGATED_TOPIC,
        vec![address_topic(delegator), address_topic(validator)],
        amount,
    )
}

pub(super) fn dpos_undelegated_log(
    delegator: [u8; 20],
    validator: [u8; 20],
    amount: U256,
) -> Result<ReceiptLog, anyhow::Error> {
    dpos_amount_log(
        DPOS_UNDELEGATED_TOPIC,
        vec![address_topic(delegator), address_topic(validator)],
        amount,
    )
}

pub(super) fn dpos_undelegated_v2_log(
    delegator: [u8; 20],
    validator: [u8; 20],
    id: u64,
    amount: U256,
) -> Result<ReceiptLog, anyhow::Error> {
    dpos_amount_log(
        DPOS_UNDELEGATED_V2_TOPIC,
        vec![
            address_topic(delegator),
            address_topic(validator),
            u64_topic(id),
        ],
        amount,
    )
}

pub(super) fn dpos_undelegate_confirmed_log(
    delegator: [u8; 20],
    validator: [u8; 20],
    amount: U256,
) -> Result<ReceiptLog, anyhow::Error> {
    dpos_amount_log(
        DPOS_UNDELEGATE_CONFIRMED_TOPIC,
        vec![address_topic(delegator), address_topic(validator)],
        amount,
    )
}

pub(super) fn dpos_undelegate_canceled_log(
    delegator: [u8; 20],
    validator: [u8; 20],
    amount: U256,
) -> Result<ReceiptLog, anyhow::Error> {
    dpos_amount_log(
        DPOS_UNDELEGATE_CANCELED_TOPIC,
        vec![address_topic(delegator), address_topic(validator)],
        amount,
    )
}

pub(super) fn dpos_undelegate_confirmed_v2_log(
    delegator: [u8; 20],
    validator: [u8; 20],
    id: u64,
    amount: U256,
) -> Result<ReceiptLog, anyhow::Error> {
    dpos_amount_log(
        DPOS_UNDELEGATE_CONFIRMED_V2_TOPIC,
        vec![
            address_topic(delegator),
            address_topic(validator),
            u64_topic(id),
        ],
        amount,
    )
}

pub(super) fn dpos_undelegate_canceled_v2_log(
    delegator: [u8; 20],
    validator: [u8; 20],
    id: u64,
    amount: U256,
) -> Result<ReceiptLog, anyhow::Error> {
    dpos_amount_log(
        DPOS_UNDELEGATE_CANCELED_V2_TOPIC,
        vec![
            address_topic(delegator),
            address_topic(validator),
            u64_topic(id),
        ],
        amount,
    )
}

pub(super) fn dpos_redelegated_log(
    delegator: [u8; 20],
    from: [u8; 20],
    to: [u8; 20],
    amount: U256,
) -> Result<ReceiptLog, anyhow::Error> {
    dpos_amount_log(
        DPOS_REDELEGATED_TOPIC,
        vec![
            address_topic(delegator),
            address_topic(from),
            address_topic(to),
        ],
        amount,
    )
}

pub(super) fn dpos_rewards_claimed_log(
    account: [u8; 20],
    validator: [u8; 20],
    amount: DposTokenAmount,
) -> Result<ReceiptLog, anyhow::Error> {
    dpos_amount_log(
        DPOS_REWARDS_CLAIMED_TOPIC,
        vec![address_topic(account), address_topic(validator)],
        amount.as_u256(),
    )
}

pub(super) fn dpos_commission_rewards_claimed_log(
    account: [u8; 20],
    validator: [u8; 20],
    amount: DposTokenAmount,
) -> Result<ReceiptLog, anyhow::Error> {
    dpos_amount_log(
        DPOS_COMMISSION_REWARDS_CLAIMED_TOPIC,
        vec![address_topic(account), address_topic(validator)],
        amount.as_u256(),
    )
}

pub(super) fn dpos_validator_registered_log(validator: [u8; 20]) -> ReceiptLog {
    ReceiptLog {
        address: DPOS_CONTRACT_ADDRESS,
        topics: vec![DPOS_VALIDATOR_REGISTERED_TOPIC, address_topic(validator)],
        data: Vec::new(),
    }
}

pub(super) fn dpos_validator_info_set_log(validator: [u8; 20]) -> ReceiptLog {
    ReceiptLog {
        address: DPOS_CONTRACT_ADDRESS,
        topics: vec![DPOS_VALIDATOR_INFO_SET_TOPIC, address_topic(validator)],
        data: Vec::new(),
    }
}

pub(super) fn dpos_commission_set_log(
    validator: [u8; 20],
    commission: u16,
) -> Result<ReceiptLog, anyhow::Error> {
    Ok(ReceiptLog {
        address: DPOS_CONTRACT_ADDRESS,
        topics: vec![DPOS_COMMISSION_SET_TOPIC, address_topic(validator)],
        data: abi_word_from_u64(u64::from(commission)).to_vec(),
    })
}

pub(super) fn slashing_jailed_log(
    validator: [u8; 20],
    start_block: u64,
    end_block: u64,
) -> Result<ReceiptLog, anyhow::Error> {
    Ok(ReceiptLog {
        address: SLASHING_CONTRACT_ADDRESS,
        topics: vec![
            SLASHING_JAILED_TOPIC,
            address_topic(validator),
            u64_topic(start_block),
            u64_topic(end_block),
        ],
        data: abi_word_from_u64(u64::from(SLASHING_DOUBLE_VOTING_BEHAVIOUR)).to_vec(),
    })
}

pub(super) fn dpos_amount_log(
    event_topic: [u8; 32],
    mut indexed_topics: Vec<[u8; 32]>,
    amount: U256,
) -> Result<ReceiptLog, anyhow::Error> {
    let mut topics = Vec::with_capacity(indexed_topics.len() + 1);
    topics.push(event_topic);
    topics.append(&mut indexed_topics);
    Ok(ReceiptLog {
        address: DPOS_CONTRACT_ADDRESS,
        topics,
        data: abi_word_from_u256_bytes(&u256_to_big_endian(amount))?.to_vec(),
    })
}

pub(super) fn u64_topic(value: u64) -> [u8; 32] {
    abi_word_from_u64(value)
}

pub(super) fn address_topic(address: [u8; 20]) -> [u8; 32] {
    abi_word_from_address(address)
}

pub(super) fn is_dpos_rewards_claimed_log(log: &ReceiptLog) -> bool {
    log.topics.first() == Some(&DPOS_REWARDS_CLAIMED_TOPIC)
}
