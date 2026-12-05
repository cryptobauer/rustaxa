use crate::codec::rlp::dag::encode_dag_block_signing_payload;
use crate::crypto::{keccak256, recover_address};
use ethereum_types::{H160, H256};

/// The canonical DAG block fields used for validation and sender recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagBlock {
    pub pivot: H256,
    pub level: u64,
    pub timestamp: u64,
    pub vdf: Vec<u8>,
    pub tips: Vec<H256>,
    pub transactions: Vec<H256>,
    pub signature: [u8; 65],
    pub gas_estimation: u64,
}

impl DagBlock {
    /// Returns the legacy signing hash for this DAG block.
    ///
    /// The hash is Keccak256 over the canonical DAG block RLP without the signature field and with transaction hashes
    /// included, matching C++ `DagBlock::sha3(false)`. This is the message signed by DAG block proposers and the message
    /// used to recover the proposer address from `signature`.
    pub fn signing_hash(&self) -> H256 {
        keccak256(&encode_dag_block_signing_payload(self))
    }

    /// Recovers the DAG block proposer address from the stored recoverable ECDSA signature.
    ///
    /// Returns `None` when the signature is not a valid 65-byte recoverable signature for the block signing hash. The
    /// address derivation matches legacy C++ `DagBlock::getSender`: recover the uncompressed public key, hash the
    /// 64-byte X/Y payload with Keccak256, and use the rightmost 20 bytes.
    pub fn recover_sender(&self) -> Option<H160> {
        recover_address(&self.signature, &self.signing_hash())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use k256::ecdsa::SigningKey;
    use k256::ecdsa::signature::hazmat::PrehashSigner;

    fn address_from_signing_key(signing_key: &SigningKey) -> H160 {
        let public = signing_key.verifying_key().to_sec1_point(false);
        let hash = keccak256(&public.as_bytes()[1..]);
        H160::from_slice(&hash.as_bytes()[12..])
    }

    fn signed_block(seed: u8) -> DagBlock {
        let signing_key = SigningKey::from_slice(&[seed; 32]).expect("signing key");
        let mut block = DagBlock {
            pivot: H256::from_low_u64_be(1),
            level: 7,
            timestamp: 99,
            vdf: vec![1, 2, 3],
            tips: vec![H256::from_low_u64_be(2)],
            transactions: vec![H256::from_low_u64_be(3)],
            signature: [0; 65],
            gas_estimation: 123,
        };
        let (signature, recovery_id) = signing_key
            .sign_prehash(block.signing_hash().as_bytes())
            .expect("sign block");
        block.signature[..64].copy_from_slice(&signature.to_bytes());
        block.signature[64] = recovery_id.to_byte();
        block
    }

    #[test]
    fn dag_block_recovers_sender_from_legacy_signing_hash() {
        let signing_key = SigningKey::from_slice(&[0x44; 32]).expect("signing key");
        let block = signed_block(0x44);

        assert_eq!(
            block.recover_sender(),
            Some(address_from_signing_key(&signing_key))
        );
    }

    #[test]
    fn dag_block_sender_recovery_rejects_invalid_recovery_id() {
        let mut block = signed_block(0x45);
        block.signature[64] = 5;

        assert_eq!(block.recover_sender(), None);
    }
}
