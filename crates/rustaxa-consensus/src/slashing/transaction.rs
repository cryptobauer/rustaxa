//! Encodes replay-protected and unprotected legacy slashing transactions.

use anyhow::{Context, Result, ensure};
use ethereum_types::{H160, H256, U256};
use rlp::RlpStream;
use rustaxa_types::keccak256;

use super::SlashingTransactionEffect;

impl SlashingTransactionEffect {
    /// Returns the digest for the planned nonce, gas bid, call, and chain.
    /// A zero chain ID uses the unprotected legacy signing format.
    pub fn legacy_transaction_signing_hash(&self, chain_id: u64, gas_price: U256) -> H256 {
        let mut stream = RlpStream::new_list(if chain_id == 0 { 6 } else { 9 });
        self.append_transaction_fields(&mut stream, gas_price);
        if chain_id != 0 {
            stream.append(&chain_id);
            stream.append(&U256::zero());
            stream.append(&U256::zero());
        }
        keccak256(&stream.out())
    }

    /// Encodes the planned call with a compact recoverable signature.
    /// Returns an error if the recovery ID or the derived signature V is out of range.
    pub fn encode_legacy_transaction(
        &self,
        chain_id: u64,
        gas_price: U256,
        signature: &[u8; 65],
    ) -> Result<Vec<u8>> {
        let v = legacy_slashing_signature_v(chain_id, signature[64])?;
        let mut stream = RlpStream::new_list(9);
        self.append_transaction_fields(&mut stream, gas_price);
        stream.append(&v);
        stream.append(&U256::from_big_endian(&signature[..32]));
        stream.append(&U256::from_big_endian(&signature[32..64]));
        Ok(stream.out().to_vec())
    }

    fn append_transaction_fields(&self, stream: &mut RlpStream, gas_price: U256) {
        stream.append(&self.nonce);
        stream.append(&gas_price);
        stream.append(&self.gas_limit);
        stream.append(&H160::from(self.contract_address));
        stream.append(&self.value);
        stream.append(&self.call_data);
    }
}

pub(crate) fn legacy_slashing_signature_v(chain_id: u64, recovery_id: u8) -> Result<u64> {
    ensure!(
        recovery_id <= 3,
        "PBFT_PROCESS_SYNCED_SLASHING_SIGNATURE_INVALID"
    );
    if chain_id == 0 {
        return Ok(27 + u64::from(recovery_id));
    }
    chain_id
        .checked_mul(2)
        .and_then(|value| value.checked_add(35 + u64::from(recovery_id)))
        .context("PBFT_PROCESS_SYNCED_SLASHING_CHAIN_ID_OVERFLOW")
}
