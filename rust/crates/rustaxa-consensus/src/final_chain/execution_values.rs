//! Computes canonical chain roots, gas and execution quantities.

use super::*;

pub(super) fn ordered_root<'a>(values: impl Iterator<Item = &'a [u8]>) -> H256 {
    H256::from_slice(ordered_trie_root::<KeccakHasher, _>(values).as_ref())
}

pub(super) fn u256_from_big_endian(bytes: &[u8]) -> U256 {
    U256::from_big_endian(bytes)
}

pub(super) fn gas_used_from_fee(
    fee: U256,
    gas_price: U256,
) -> Result<FinalChainGas, anyhow::Error> {
    if gas_price.is_zero() {
        anyhow::ensure!(
            fee.is_zero(),
            "transaction fee is nonzero while gas price is zero"
        );
        return Ok(FinalChainGas::ZERO);
    }
    let gas_used = fee / gas_price;
    anyhow::ensure!(
        fee % gas_price == U256::zero(),
        "transaction fee is not divisible by gas price"
    );
    anyhow::ensure!(
        gas_used <= U256::from(u64::MAX),
        "transaction gas used does not fit into u64"
    );
    Ok(gas_used.as_u64().into())
}

pub(super) fn u256_to_big_endian(value: U256) -> Vec<u8> {
    let bytes = value.to_big_endian();
    let first_nonzero = bytes
        .iter()
        .position(|byte| *byte != 0)
        .unwrap_or(bytes.len());
    bytes[first_nonzero..].to_vec()
}

pub(super) fn empty_account() -> Account {
    Account {
        nonce: FinalChainNonce::zero(),
        balance: rustaxa_types::FinalChainAccountBalance::zero_new(),
        storage_root_hash: [0; 32],
        code_hash: [0; 32],
        code_size: 0,
    }
}

/// Selects full native envelope validation without changing marker-bound input
/// kinds. Only plain transfers to accounts without code use the transfer kernel;
/// explicit consensus-native addresses retain their dedicated envelope checks.
pub(super) fn concrete_native_envelope_kind(
    kind: u8,
    receiver: Option<[u8; 20]>,
    accounts: &HashMap<[u8; 20], Account>,
) -> bool {
    match kind {
        FINAL_CHAIN_EXECUTION_TX_KIND_DPOS_CONTRACT
        | FINAL_CHAIN_EXECUTION_TX_KIND_SLASHING_CONTRACT => true,
        FINAL_CHAIN_EXECUTION_TX_KIND_NATIVE_VALUE_TRANSFER => receiver.is_some_and(|address| {
            accounts
                .get(&address)
                .is_none_or(|account| account.code_size == 0)
        }),
        _ => false,
    }
}

pub(super) fn call_account_balance(balance: &BigInt) -> Result<U256, anyhow::Error> {
    let (sign, bytes) = balance.to_bytes_be();
    ensure!(
        sign != num_bigint::Sign::Minus && bytes.len() <= 32,
        "PRODUCTION_DPOS_CALL_BALANCE_WIDTH"
    );
    Ok(U256::from_big_endian(&bytes))
}

pub(super) fn affordable_gas(
    balance: U256,
    gas_price: U256,
    gas_limit: FinalChainGas,
) -> FinalChainGas {
    if gas_price.is_zero() {
        return gas_limit;
    }
    let affordable = balance / gas_price;
    affordable.min(U256::from(gas_limit)).as_u64().into()
}

pub(super) fn synthetic_state_root(period: u64) -> ethereum_types::H256 {
    use tiny_keccak::{Hasher, Keccak};

    let mut hasher = Keccak::v256();
    hasher.update(b"rustaxa-final-chain-state-root");
    hasher.update(&period.to_le_bytes());
    let mut output = [0u8; 32];
    hasher.finalize(&mut output);
    ethereum_types::H256::from(output)
}
