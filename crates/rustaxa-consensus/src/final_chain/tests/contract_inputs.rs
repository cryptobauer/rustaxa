use super::*;

pub(super) fn register_validator_input_with_metadata_bytes(
    validator: [u8; 20],
    proof: &[u8],
    vrf_key: &[u8],
    commission: u16,
    description: &[u8],
    endpoint: &[u8],
) -> Vec<u8> {
    let proof_offset = 6 * 32;
    let vrf_offset = proof_offset + 32 + abi_padded_len(proof.len()).unwrap();
    let description_offset = vrf_offset + 32 + abi_padded_len(vrf_key.len()).unwrap();
    let endpoint_offset = description_offset + abi_dynamic_bytes_tail_len(description).unwrap();
    let mut input = DPOS_REGISTER_VALIDATOR_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(validator));
    input.extend_from_slice(&abi_word_from_bytes_offset(proof_offset));
    input.extend_from_slice(&abi_word_from_bytes_offset(vrf_offset));
    input.extend_from_slice(&abi_word_from_u64(u64::from(commission)));
    input.extend_from_slice(&abi_word_from_bytes_offset(description_offset));
    input.extend_from_slice(&abi_word_from_bytes_offset(endpoint_offset));
    input.extend_from_slice(&abi_word_from_usize(proof.len(), "test proof length").unwrap());
    input.extend_from_slice(proof);
    input.resize(4 + vrf_offset, 0);
    input.extend_from_slice(&abi_word_from_usize(vrf_key.len(), "test VRF key length").unwrap());
    input.extend_from_slice(vrf_key);
    input.resize(4 + description_offset, 0);
    input.extend_from_slice(&abi_bytes_tail(description));
    input.extend_from_slice(&abi_bytes_tail(endpoint));
    input
}

pub(super) fn register_validator_input_with_raw_vrf(
    validator: [u8; 20],
    proof: &[u8],
    vrf_key: &[u8],
    commission: u16,
    description: &str,
    endpoint: &str,
) -> Vec<u8> {
    register_validator_input_with_metadata_bytes(
        validator,
        proof,
        vrf_key,
        commission,
        description.as_bytes(),
        endpoint.as_bytes(),
    )
}

pub(super) fn assert_abi_string_tail(
    payload: &[u8],
    tuple_start: usize,
    offset: usize,
    expected: &str,
) {
    let tail_start = tuple_start + offset;
    let bytes = expected.as_bytes();
    assert_eq!(
        u256_from_big_endian(&payload[tail_start..tail_start + 32]),
        U256::from(bytes.len() as u64)
    );
    assert_eq!(
        &payload[tail_start + 32..tail_start + 32 + bytes.len()],
        bytes
    );
}

pub(super) fn abi_bytes_tail(value: &[u8]) -> Vec<u8> {
    let mut output = abi_word_from_u64(value.len() as u64).to_vec();
    output.extend_from_slice(value);
    output.resize(32 + value.len().div_ceil(32) * 32, 0);
    output
}

pub(super) fn get_validator_input(validator: [u8; 20]) -> Vec<u8> {
    let mut input = DPOS_GET_VALIDATOR_SELECTOR.to_vec();
    input.extend_from_slice(&[0u8; 12]);
    input.extend_from_slice(&validator);
    input
}

pub(super) fn dpos_eligibility_address_input(selector: [u8; 4], validator: [u8; 20]) -> Vec<u8> {
    let mut input = selector.to_vec();
    input.extend_from_slice(&abi_word_from_address(validator));
    input
}

pub(super) fn get_total_delegation_input(delegator: [u8; 20]) -> Vec<u8> {
    let mut input = DPOS_GET_TOTAL_DELEGATION_SELECTOR.to_vec();
    input.extend_from_slice(&[0u8; 12]);
    input.extend_from_slice(&delegator);
    input
}

pub(super) fn get_delegations_input(delegator: [u8; 20], batch: u32) -> Vec<u8> {
    let mut input = DPOS_GET_DELEGATIONS_SELECTOR.to_vec();
    input.extend_from_slice(&[0u8; 12]);
    input.extend_from_slice(&delegator);
    input.extend_from_slice(&[0u8; 28]);
    input.extend_from_slice(&batch.to_be_bytes());
    input
}

pub(super) fn get_validators_input(batch: u32) -> Vec<u8> {
    let mut input = DPOS_GET_VALIDATORS_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_u64(u64::from(batch)));
    input
}

pub(super) fn get_validators_for_input(owner: [u8; 20], batch: u32) -> Vec<u8> {
    let mut input = DPOS_GET_VALIDATORS_FOR_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(owner));
    input.extend_from_slice(&abi_word_from_u64(u64::from(batch)));
    input
}

pub(super) fn static_dpos_page_header(output: &[u8]) -> (usize, bool) {
    assert_eq!(u256_from_big_endian(&output[0..32]), U256::from(64u64));
    (
        u256_from_big_endian(&output[64..96]).as_usize(),
        u256_from_big_endian(&output[32..64]) == U256::one(),
    )
}

pub(super) fn static_dpos_page_address(
    output: &[u8],
    index: usize,
    words_per_entry: usize,
) -> [u8; 20] {
    let address_start = 96 + index * words_per_entry * 32 + 2 * 32;
    let mut address = [0u8; 20];
    address.copy_from_slice(&output[address_start + 12..address_start + 32]);
    address
}

fn abi_word_from_bytes_offset(offset: usize) -> [u8; 32] {
    abi_word_from_usize(offset, "test ABI offset").unwrap()
}

pub(super) fn register_validator_input(
    validator: [u8; 20],
    proof: &[u8],
    vrf_key: [u8; 32],
    commission: u16,
    description: &str,
    endpoint: &str,
) -> Vec<u8> {
    register_validator_input_with_raw_vrf(
        validator,
        proof,
        &vrf_key,
        commission,
        description,
        endpoint,
    )
}

pub(super) fn delegate_input(validator: [u8; 20]) -> Vec<u8> {
    let mut input = DPOS_DELEGATE_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(validator));
    input
}

pub(super) fn claim_rewards_input(validator: [u8; 20]) -> Vec<u8> {
    let mut input = DPOS_CLAIM_REWARDS_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(validator));
    input
}

pub(super) fn claim_commission_rewards_input(validator: [u8; 20]) -> Vec<u8> {
    let mut input = DPOS_CLAIM_COMMISSION_REWARDS_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(validator));
    input
}

pub(super) fn set_commission_input(validator: [u8; 20], commission: u16) -> Vec<u8> {
    let mut input = DPOS_SET_COMMISSION_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(validator));
    input.extend_from_slice(&abi_word_from_u64(u64::from(commission)));
    input
}

pub(super) fn set_validator_info_input(
    validator: [u8; 20],
    description: &str,
    endpoint: &str,
) -> Vec<u8> {
    let description_offset = 3 * 32;
    let endpoint_offset =
        description_offset + abi_dynamic_bytes_tail_len(description.as_bytes()).unwrap();
    let mut input = DPOS_SET_VALIDATOR_INFO_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(validator));
    input.extend_from_slice(&abi_word_from_bytes_offset(description_offset));
    input.extend_from_slice(&abi_word_from_bytes_offset(endpoint_offset));
    input.extend_from_slice(&abi_bytes_tail(description.as_bytes()));
    input.extend_from_slice(&abi_bytes_tail(endpoint.as_bytes()));
    input
}

pub(super) fn claim_all_rewards_input() -> Vec<u8> {
    DPOS_CLAIM_ALL_REWARDS_SELECTOR.to_vec()
}

pub(super) fn claim_all_rewards_batch_input(batch: u32) -> Vec<u8> {
    let mut input = DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_u64(u64::from(batch)));
    input
}

pub(super) fn confirm_undelegate_input(validator: [u8; 20]) -> Vec<u8> {
    let mut input = DPOS_CONFIRM_UNDELEGATE_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(validator));
    input
}

pub(super) fn cancel_undelegate_input(validator: [u8; 20]) -> Vec<u8> {
    let mut input = DPOS_CANCEL_UNDELEGATE_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(validator));
    input
}

pub(super) fn undelegate_input(validator: [u8; 20], amount: U256) -> Vec<u8> {
    let mut input = DPOS_UNDELEGATE_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(validator));
    input.extend_from_slice(&abi_word_from_u256_bytes(&u256_to_big_endian(amount)).unwrap());
    input
}

pub(super) fn undelegate_v2_input(validator: [u8; 20], amount: U256) -> Vec<u8> {
    let mut input = DPOS_UNDELEGATE_V2_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(validator));
    input.extend_from_slice(&abi_word_from_u256_bytes(&u256_to_big_endian(amount)).unwrap());
    input
}

pub(super) fn confirm_undelegate_v2_input(validator: [u8; 20], id: u64) -> Vec<u8> {
    let mut input = DPOS_CONFIRM_UNDELEGATE_V2_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(validator));
    input.extend_from_slice(&abi_word_from_u64(id));
    input
}

pub(super) fn cancel_undelegate_v2_input(validator: [u8; 20], id: u64) -> Vec<u8> {
    let mut input = DPOS_CANCEL_UNDELEGATE_V2_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(validator));
    input.extend_from_slice(&abi_word_from_u64(id));
    input
}

pub(super) fn get_undelegations_v2_input(delegator: [u8; 20], batch: u32) -> Vec<u8> {
    let mut input = DPOS_GET_UNDELEGATIONS_V2_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(delegator));
    input.extend_from_slice(&abi_word_from_u64(u64::from(batch)));
    input
}

pub(super) fn get_undelegations_input(delegator: [u8; 20], batch: u32) -> Vec<u8> {
    let mut input = DPOS_GET_UNDELEGATIONS_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(delegator));
    input.extend_from_slice(&abi_word_from_u64(u64::from(batch)));
    input
}

pub(super) fn get_undelegation_v2_input(
    delegator: [u8; 20],
    validator: [u8; 20],
    id: u64,
) -> Vec<u8> {
    let mut input = DPOS_GET_UNDELEGATION_V2_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(delegator));
    input.extend_from_slice(&abi_word_from_address(validator));
    input.extend_from_slice(&abi_word_from_u64(id));
    input
}

pub(super) fn redelegate_input(from: [u8; 20], to: [u8; 20], amount: U256) -> Vec<u8> {
    let mut input = DPOS_REDELEGATE_SELECTOR.to_vec();
    input.extend_from_slice(&abi_word_from_address(from));
    input.extend_from_slice(&abi_word_from_address(to));
    input.extend_from_slice(&abi_word_from_u256_bytes(&u256_to_big_endian(amount)).unwrap());
    input
}
