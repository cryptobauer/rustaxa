use super::*;

pub(super) fn receipt_fields(receipt_rlp: &[u8]) -> (u8, u64, u64) {
    let receipt = Rlp::new(receipt_rlp);
    (
        receipt.val_at(0).unwrap(),
        receipt.val_at(1).unwrap(),
        receipt.val_at(2).unwrap(),
    )
}

pub(super) fn expected_native_contract_tx_gas(
    final_chain: &FinalChain,
    block_number: FinalChainBlockNumber,
    tx: &FinalizationTransaction,
) -> u64 {
    let intrinsic = intrinsic_gas(&tx.data, false).unwrap();
    let action_gas = match tx.receiver {
        Some(DPOS_CONTRACT_ADDRESS) => {
            let dpos_tx = decode_dpos_transaction_for_execution(
                &tx.data,
                tx.sender,
                block_number,
                final_chain.rewards_config.fix_claim_all_block_num,
                final_chain.dpos_cornus_period,
                final_chain.dpos_phalaenopsis_period,
            );
            let snapshot = matches!(dpos_tx, DposTransaction::ClaimAllRewards { .. }).then(|| {
                final_chain
                    .dpos_snapshot_at_finalized_block(block_number)
                    .unwrap()
            });
            dpos_transaction_required_gas(
                &dpos_tx,
                block_number,
                final_chain.rewards_config.fix_claim_all_block_num,
                final_chain.dpos_cornus_period,
                snapshot.as_ref(),
            )
            .unwrap()
            .as_u64()
        }
        Some(SLASHING_CONTRACT_ADDRESS) => {
            if !final_chain.magnolia_active(block_number) {
                0
            } else {
                match decode_slashing_transaction(&tx.data).unwrap() {
                    SlashingTransaction::CommitDoubleVotingProof(_) => {
                        SLASHING_COMMIT_DOUBLE_VOTING_PROOF_GAS
                    }
                    SlashingTransaction::GetJailBlock(_)
                    | SlashingTransaction::GetJailedValidators => SLASHING_GET_METHOD_GAS,
                    SlashingTransaction::MethodNotSupported => 0,
                }
            }
        }
        _ => 0,
    };
    intrinsic
        .checked_add(action_gas)
        .expect("native contract gas calculation overflow")
}

pub(super) fn receipt_logs(receipt_rlp: &[u8]) -> Vec<ReceiptLog> {
    let receipt = Rlp::new(receipt_rlp);
    let logs_rlp = receipt.at(3).unwrap();
    let mut logs = Vec::new();
    for index in 0..logs_rlp.item_count().unwrap() {
        let log_rlp = logs_rlp.at(index).unwrap();
        let address_bytes = log_rlp.at(0).unwrap().data().unwrap();
        let mut address = [0u8; 20];
        address.copy_from_slice(address_bytes);
        let topics_rlp = log_rlp.at(1).unwrap();
        let mut topics = Vec::new();
        for topic_index in 0..topics_rlp.item_count().unwrap() {
            let topic_bytes = topics_rlp.at(topic_index).unwrap().data().unwrap();
            let mut topic = [0u8; 32];
            topic.copy_from_slice(topic_bytes);
            topics.push(topic);
        }
        logs.push(ReceiptLog {
            address,
            topics,
            data: log_rlp.at(2).unwrap().data().unwrap().to_vec(),
        });
    }
    logs
}

pub(super) fn bloom_query_for_value(value: &[u8]) -> FinalChainLogBloom {
    let mut bloom = FinalChainLogBloom::ZERO;
    add_bloom_value(&mut bloom, value);
    bloom
}

pub(super) fn assert_dpos_amount_log(
    log: &ReceiptLog,
    event_topic: [u8; 32],
    indexed_topics: Vec<[u8; 32]>,
    amount: U256,
) {
    let mut topics = Vec::with_capacity(indexed_topics.len() + 1);
    topics.push(event_topic);
    topics.extend(indexed_topics);
    assert_eq!(log.address, DPOS_CONTRACT_ADDRESS);
    assert_eq!(log.topics, topics);
    assert_eq!(
        log.data,
        abi_word_from_u256_bytes(&u256_to_big_endian(amount))
            .unwrap()
            .to_vec()
    );
}

pub(super) fn balance_of(final_chain: &FinalChain, address: [u8; 20]) -> U256 {
    final_chain
        .account(address)
        .unwrap()
        .map(|account| *account.balance.as_u256())
        .unwrap_or_default()
}

pub(super) fn assert_single_delegation(
    final_chain: &FinalChain,
    block_number: u64,
    delegator: [u8; 20],
    validator: [u8; 20],
    stake: U256,
    rewards: U256,
) {
    let total_delegation = final_chain
        .call(dpos_call_request(
            block_number,
            get_total_delegation_input(delegator),
        ))
        .unwrap();
    assert_eq!(u256_from_big_endian(&total_delegation.code_retval), stake);

    let delegations = final_chain
        .call(dpos_call_request(
            block_number,
            get_delegations_input(delegator, 0),
        ))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&delegations.code_retval[0..32]),
        U256::from(64u64)
    );
    assert_eq!(
        u256_from_big_endian(&delegations.code_retval[32..64]),
        U256::one()
    );
    assert_eq!(
        u256_from_big_endian(&delegations.code_retval[64..96]),
        U256::one()
    );
    assert_eq!(&delegations.code_retval[108..128], &validator);
    assert_eq!(
        u256_from_big_endian(&delegations.code_retval[128..160]),
        stake
    );
    assert_eq!(
        u256_from_big_endian(&delegations.code_retval[160..192]),
        rewards
    );
}

pub(super) fn validator_page_addresses(output: &[u8]) -> (Vec<[u8; 20]>, bool) {
    assert_eq!(u256_from_big_endian(&output[0..32]), U256::from(64u64));
    let is_end = u256_from_big_endian(&output[32..64]) == U256::one();
    let array_start = 64usize;
    let len = u256_from_big_endian(&output[array_start..array_start + 32]).as_usize();
    let mut addresses = Vec::with_capacity(len);
    for index in 0..len {
        let offset_start = array_start + 32 + index * 32;
        let payload_offset =
            u256_from_big_endian(&output[offset_start..offset_start + 32]).as_usize();
        let element_head_start = array_start + 32;
        let payload_start = element_head_start + payload_offset;
        let mut address = [0u8; 20];
        address.copy_from_slice(&output[payload_start + 12..payload_start + 32]);
        addresses.push(address);
    }
    (addresses, is_end)
}

pub(super) fn delegation_page_entries(output: &[u8]) -> (Vec<([u8; 20], U256, U256)>, bool) {
    let (len, is_end) = static_dpos_page_header(output);
    let mut entries = Vec::with_capacity(len);
    for index in 0..len {
        let start = 96 + index * 96;
        let mut validator = [0u8; 20];
        validator.copy_from_slice(&output[start + 12..start + 32]);
        entries.push((
            validator,
            u256_from_big_endian(&output[start + 32..start + 64]),
            u256_from_big_endian(&output[start + 64..start + 96]),
        ));
    }
    (entries, is_end)
}
