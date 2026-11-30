//! Legacy transaction envelope decoding shared by Rust rewrite shims.
//!
//! The envelope mirrors the currently supported C++ `Transaction` RLP shape:
//! `[nonce, gas_price, gas, receiver, value, data, v, r, s]`. It preserves the
//! canonical bytes for hashing/storage, decodes deterministic transaction facts,
//! and performs the same EIP-155 sender recovery contract used by legacy C++.
//! Typed/EIP-2718 transactions are intentionally unsupported because the C++
//! transaction class also rejects them in this code path.

use crate::crypto::{keccak256, recover_address};
use anyhow::{Context, Result, ensure};
use ethereum_types::{H160, H256, U256};
use k256::ecdsa::SigningKey;
use rlp::{Rlp, RlpStream};

const LEGACY_TRANSACTION_FIELDS: usize = 9;
const TX_GAS: u64 = 21_000;
const TX_GAS_CONTRACT_CREATION: u64 = 53_000;
const TX_DATA_ZERO_GAS: u64 = 4;
const TX_DATA_NON_ZERO_GAS: u64 = 68;

/// Taraxa system account used by C++ `SystemTransaction`.
pub const TARAXA_SYSTEM_ACCOUNT: [u8; 20] = *b"\0TaraxaSystemAccount";

/// Fully inspected legacy transaction envelope.
///
/// `sender` is `None` when a regular signed transaction cannot recover a valid
/// signer. System transactions use [`LegacyTransactionEnvelope::decode_system`]
/// to assign the fixed Taraxa system account without ECDSA recovery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LegacyTransactionEnvelope {
    /// Canonical RLP bytes passed by the caller.
    pub rlp: Vec<u8>,
    /// Keccak256 hash of `rlp`, matching C++ `Transaction::getHash()`.
    pub hash: H256,
    /// Decoded transaction nonce.
    pub nonce: U256,
    /// Decoded gas price.
    pub gas_price: U256,
    /// Decoded gas limit.
    pub gas: u64,
    /// Optional receiver address. `None` means contract creation.
    pub receiver: Option<H160>,
    /// Decoded value.
    pub value: U256,
    /// Calldata/initcode bytes.
    pub data: Vec<u8>,
    /// Legacy chain id. `0` means the transaction is not replay-protected.
    pub chain_id: u64,
    /// Recovered or system sender.
    pub sender: Option<H160>,
    /// True when the regular transaction signature recovered a sender or when
    /// decoding a system transaction with the fixed system account.
    pub signature_valid: bool,
    /// Intrinsic gas result using the legacy C++ constants.
    pub intrinsic_gas_covered: bool,
}

/// The fields that precede the signature in a legacy transaction.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LegacyTransactionInput {
    pub nonce: U256,
    pub value: U256,
    pub gas_price: U256,
    pub gas: u64,
    pub data: Vec<u8>,
    pub receiver: Option<H160>,
    pub chain_id: u64,
}

/// Unsigned system transactions encode the same fields with no signature.
pub use LegacyTransactionInput as LegacySystemTransactionInput;

/// A secret key supplied for an individual legacy transaction request.
pub struct LegacyTransactionSigner(SigningKey);

impl LegacyTransactionSigner {
    /// Validates that the secret is a secp256k1 private scalar.
    pub fn new(secret: &[u8; 32]) -> Result<Self> {
        Ok(Self(SigningKey::from_slice(secret)?))
    }

    /// Returns the public account address for this signer.
    pub fn address(&self) -> H160 {
        let point = self.0.verifying_key().to_encoded_point(false);
        let hash = keccak256(&point.as_bytes()[1..]);
        H160::from_slice(&hash.as_bytes()[12..])
    }

    /// Returns canonical signed bytes using EIP-155, or the unprotected format
    /// when the chain ID is zero. Signing and recovery ID failures propagate.
    pub fn sign(&self, input: &LegacyTransactionInput) -> Result<Vec<u8>> {
        let fields = if input.chain_id == 0 {
            6
        } else {
            LEGACY_TRANSACTION_FIELDS
        };
        let mut unsigned = RlpStream::new_list(fields);
        append_legacy_fields(&mut unsigned, input);
        if input.chain_id != 0 {
            append_signature(&mut unsigned, input.chain_id, U256::zero(), U256::zero());
        }
        let digest = keccak256(&unsigned.out());
        let (signature, recovery_id) = self.0.sign_prehash_recoverable(digest.as_bytes())?;
        ensure!(
            !recovery_id.is_x_reduced(),
            "invalid transaction recovery ID"
        );
        let base = if input.chain_id == 0 {
            27
        } else {
            input
                .chain_id
                .checked_mul(2)
                .and_then(|v| v.checked_add(35))
                .context("legacy transaction chain ID exceeds signature range")?
        };
        let v = base
            .checked_add(u64::from(recovery_id.to_byte()))
            .context("legacy transaction chain ID exceeds signature range")?;
        let mut signed = RlpStream::new_list(LEGACY_TRANSACTION_FIELDS);
        append_legacy_fields(&mut signed, input);
        append_signature(
            &mut signed,
            v,
            U256::from_big_endian(&signature.r().to_bytes()),
            U256::from_big_endian(&signature.s().to_bytes()),
        );
        Ok(signed.out().to_vec())
    }
}

impl LegacyTransactionEnvelope {
    /// Decodes and inspects a regular signed legacy transaction.
    ///
    /// Malformed RLP, invalid chain-id encodings, invalid receiver shape, and
    /// arithmetic overflow return an error. Invalid signatures do not error;
    /// they produce `sender = None` and `signature_valid = false`, matching the
    /// legacy split between transaction construction and lazy sender recovery.
    pub fn decode(rlp_bytes: &[u8]) -> Result<Self> {
        decode_legacy_transaction(rlp_bytes, SenderMode::Recover)
    }

    /// Decodes a legacy system transaction and assigns the Taraxa system sender.
    ///
    /// System transactions share the same RLP field order as regular legacy
    /// transactions but do not carry a recoverable user signature.
    pub fn decode_system(rlp_bytes: &[u8]) -> Result<Self> {
        decode_legacy_transaction(rlp_bytes, SenderMode::System)
    }

    /// Returns the total transaction cost `gas_price * gas + value`.
    pub fn cost(&self) -> Result<U256> {
        self.gas_price
            .checked_mul(U256::from(self.gas))
            .and_then(|gas_cost| gas_cost.checked_add(self.value))
            .ok_or_else(|| anyhow::anyhow!("legacy transaction cost overflow"))
    }
}

/// Encodes an unsigned legacy system transaction.
///
/// The returned bytes are canonical for the current C++ `SystemTransaction`
/// implementation and can be decoded with
/// [`LegacyTransactionEnvelope::decode_system`] to recover the fixed Taraxa
/// system sender and transaction hash.
pub fn encode_legacy_system_transaction(input: &LegacySystemTransactionInput) -> Vec<u8> {
    let mut stream = RlpStream::new_list(LEGACY_TRANSACTION_FIELDS);
    append_legacy_fields(&mut stream, input);
    append_signature(&mut stream, input.chain_id, U256::zero(), U256::zero());
    stream.out().to_vec()
}

fn append_legacy_fields(stream: &mut RlpStream, input: &LegacyTransactionInput) {
    stream.append(&input.nonce);
    stream.append(&input.gas_price);
    stream.append(&input.gas);
    if let Some(receiver) = input.receiver {
        stream.append(&receiver);
    } else {
        stream.append(&0u8);
    }
    stream.append(&input.value);
    stream.append(&input.data);
}

fn append_signature(stream: &mut RlpStream, v: u64, r: U256, s: U256) {
    stream.append(&v);
    stream.append(&r);
    stream.append(&s);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SenderMode {
    Recover,
    System,
}

fn decode_legacy_transaction(
    rlp_bytes: &[u8],
    sender_mode: SenderMode,
) -> Result<LegacyTransactionEnvelope> {
    let rlp = Rlp::new(rlp_bytes);
    ensure!(
        rlp.item_count().context("legacy transaction RLP shape")? == LEGACY_TRANSACTION_FIELDS,
        "legacy transaction RLP must contain 9 fields"
    );

    let nonce = rlp.val_at::<U256>(0).context("legacy transaction nonce")?;
    let gas_price = rlp
        .val_at::<U256>(1)
        .context("legacy transaction gas price")?;
    let gas = rlp.val_at::<u64>(2).context("legacy transaction gas")?;
    let receiver = decode_receiver(&rlp)?;
    let value = rlp.val_at::<U256>(4).context("legacy transaction value")?;
    let data = rlp
        .at(5)
        .context("legacy transaction data")?
        .data()
        .context("legacy transaction data bytes")?
        .to_vec();
    let v = rlp.val_at::<U256>(6).context("legacy transaction v")?;
    let r = decode_signature_scalar(&rlp, 7).context("legacy transaction r")?;
    let s = decode_signature_scalar(&rlp, 8).context("legacy transaction s")?;

    let (chain_id, sender, signature_valid) = match sender_mode {
        SenderMode::System => (
            chain_id_for_system(v, r, s)?,
            Some(H160::from(TARAXA_SYSTEM_ACCOUNT)),
            true,
        ),
        SenderMode::Recover => recover_sender(&rlp, v, r, s)?,
    };

    let intrinsic_gas_covered = intrinsic_gas_covered(&data, receiver.is_none(), gas);
    Ok(LegacyTransactionEnvelope {
        rlp: rlp_bytes.to_vec(),
        hash: keccak256(rlp_bytes),
        nonce,
        gas_price,
        gas,
        receiver,
        value,
        data,
        chain_id,
        sender,
        signature_valid,
        intrinsic_gas_covered,
    })
}

fn decode_receiver(rlp: &Rlp<'_>) -> Result<Option<H160>> {
    let receiver = rlp.at(3).context("legacy transaction receiver")?;
    let bytes = receiver
        .data()
        .context("legacy transaction receiver bytes")?;
    match bytes.len() {
        0 => Ok(None),
        20 => Ok(Some(H160::from_slice(bytes))),
        _ => anyhow::bail!("legacy transaction receiver must be empty or 20 bytes"),
    }
}

fn decode_signature_scalar(rlp: &Rlp<'_>, field: usize) -> Result<U256> {
    let bytes = rlp
        .at(field)
        .context("legacy transaction signature scalar")?
        .data()
        .context("legacy transaction signature scalar bytes")?;
    ensure!(
        bytes.len() <= 32,
        "legacy transaction signature scalar exceeds 32 bytes"
    );
    Ok(U256::from_big_endian(bytes))
}

fn chain_id_for_system(v: U256, r: U256, s: U256) -> Result<u64> {
    if r.is_zero() && s.is_zero() {
        if v.is_zero() {
            return Ok(0);
        }
        return to_chain_id(v);
    }
    let (chain_id, _) = chain_and_recovery_id(v)?;
    optional_chain_id_to_u64(chain_id)
}

fn recover_sender(rlp: &Rlp<'_>, v: U256, r: U256, s: U256) -> Result<(u64, Option<H160>, bool)> {
    if r.is_zero() && s.is_zero() {
        return Ok((to_chain_id(v)?, None, false));
    }

    let (chain_id, recovery_id) = chain_and_recovery_id(v)?;
    let mut signature = [0u8; 65];
    signature[..32].copy_from_slice(&r.to_big_endian());
    signature[32..64].copy_from_slice(&s.to_big_endian());
    signature[64] = recovery_id;
    let hash = signature_hash(rlp, chain_id)?;
    let sender = recover_address(&signature, &hash);
    Ok((
        optional_chain_id_to_u64(chain_id)?,
        sender,
        sender.is_some(),
    ))
}

fn chain_and_recovery_id(v: U256) -> Result<(Option<U256>, u8)> {
    if v > U256::from(36u64) {
        let chain_id = (v - U256::from(35u64)) / U256::from(2u64);
        let recovery_id = v
            .checked_sub(chain_id * U256::from(2u64) + U256::from(35u64))
            .ok_or_else(|| anyhow::anyhow!("legacy transaction recovery id underflow"))?;
        return Ok((Some(chain_id), u256_to_recovery_id(recovery_id)?));
    }

    ensure!(
        v == U256::from(27u64) || v == U256::from(28u64),
        "legacy transaction recovery id is invalid"
    );
    Ok((None, u256_to_recovery_id(v - U256::from(27u64))?))
}

fn to_chain_id(value: U256) -> Result<u64> {
    ensure!(
        !value.is_zero() && value <= U256::from(u64::MAX),
        "legacy transaction chain id must be in (0, 2^64]"
    );
    Ok(value.low_u64())
}

fn optional_chain_id_to_u64(value: Option<U256>) -> Result<u64> {
    match value {
        Some(value) => to_chain_id(value),
        None => Ok(0),
    }
}

fn u256_to_recovery_id(value: U256) -> Result<u8> {
    ensure!(
        value <= U256::from(3u64),
        "legacy transaction recovery id out of range"
    );
    Ok(value.low_u32() as u8)
}

fn signature_hash(rlp: &Rlp<'_>, chain_id: Option<U256>) -> Result<H256> {
    let mut stream = RlpStream::new_list(if chain_id.is_some() { 9 } else { 6 });
    for field in 0..6 {
        stream.append_raw(
            rlp.at(field)
                .with_context(|| format!("legacy transaction field {field}"))?
                .as_raw(),
            1,
        );
    }
    if let Some(chain_id) = chain_id {
        stream.append(&chain_id);
        stream.append(&U256::zero());
        stream.append(&U256::zero());
    }
    Ok(keccak256(&stream.out()))
}

fn intrinsic_gas_covered(data: &[u8], is_contract_creation: bool, gas_limit: u64) -> bool {
    intrinsic_gas(data, is_contract_creation)
        .map(|required| required <= gas_limit)
        .unwrap_or(false)
}

/// Computes the legacy intrinsic gas requirement for transaction data.
///
/// The constants and overflow behavior mirror C++ `IntrinsicGas`: overflow is
/// an error for callers that need the exact value, while
/// `intrinsic_gas_covered` maps overflow to `false`.
pub fn intrinsic_gas(data: &[u8], is_contract_creation: bool) -> Result<u64> {
    let mut gas = if is_contract_creation {
        TX_GAS_CONTRACT_CREATION
    } else {
        TX_GAS
    };
    let non_zero = data.iter().filter(|byte| **byte != 0).count() as u64;
    gas = gas
        .checked_add(
            non_zero
                .checked_mul(TX_DATA_NON_ZERO_GAS)
                .ok_or_else(|| anyhow::anyhow!("legacy transaction non-zero data gas overflow"))?,
        )
        .ok_or_else(|| anyhow::anyhow!("legacy transaction non-zero intrinsic gas overflow"))?;
    let zero = data.len() as u64 - non_zero;
    gas = gas
        .checked_add(
            zero.checked_mul(TX_DATA_ZERO_GAS)
                .ok_or_else(|| anyhow::anyhow!("legacy transaction zero data gas overflow"))?,
        )
        .ok_or_else(|| anyhow::anyhow!("legacy transaction zero intrinsic gas overflow"))?;
    Ok(gas)
}

#[cfg(test)]
mod tests;
