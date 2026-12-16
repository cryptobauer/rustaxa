//! Physical account, descriptor, and key codecs used by concrete-state reads.

use num_bigint::BigUint;
use rlp::Rlp;
use rustaxa_types::concrete_state::{
    ConcreteAccount, ConcreteAccountBalance, ConcreteAccountRecord, ConcreteReadError,
    ConcreteStateIdentity, ConcreteStorageKey,
};
use rustaxa_types::{FinalChainBlockNumber, FinalChainNonce};

/// Decodes the reference's two-field committed state descriptor.
pub(crate) fn decode_descriptor(bytes: &[u8]) -> Result<ConcreteStateIdentity, ConcreteReadError> {
    let rlp = exact_rlp(bytes, "descriptor")?;
    if !exact_field_count(&rlp, 2) {
        return Err(corrupt("descriptor must be a two-field RLP list"));
    }
    let period = rlp.val_at::<u64>(0).map_err(corrupt)?;
    let root = exact_hash(
        field_data(rlp.at(1).map_err(corrupt)?, "descriptor root")?,
        "descriptor root",
    )?;
    Ok(ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(period),
        state_root: root,
    })
}

/// Decodes an exact five-field physical account RLP without narrowing nonce or
/// balance. The reference writer emits canonical nonce bytes, which the shared
/// nonce domain requires. Balance bytes and short legacy optional hashes are
/// accepted as the Go decoder accepts them; their physical bytes remain intact.
pub fn decode_physical_account(bytes: &[u8]) -> Result<ConcreteAccountRecord, ConcreteReadError> {
    let account = decode_account_fields(bytes)?;
    Ok(ConcreteAccountRecord {
        account,
        physical_rlp: bytes.to_vec(),
    })
}

pub(super) fn decode_account_fields(bytes: &[u8]) -> Result<ConcreteAccount, ConcreteReadError> {
    PhysicalAccount::decode(bytes)?.account()
}

pub(super) fn decode_owned_account(
    physical_rlp: Vec<u8>,
) -> Result<ConcreteAccountRecord, ConcreteReadError> {
    let account = decode_account_fields(&physical_rlp)?;
    Ok(ConcreteAccountRecord {
        account,
        physical_rlp,
    })
}

/// Reconstructs the four-field account bytes committed by the reference trie.
/// The record's decoded fields must still match its preserved physical RLP.
pub(super) fn account_commitment_rlp(
    record: &ConcreteAccountRecord,
) -> Result<Vec<u8>, ConcreteReadError> {
    let physical = PhysicalAccount::decode(&record.physical_rlp)?;
    if physical.account()? != record.account {
        return Err(corrupt(
            "decoded account fields do not match preserved physical RLP",
        ));
    }
    physical.commitment_rlp()
}

pub(super) fn physical_account_commitment_rlp(bytes: &[u8]) -> Result<Vec<u8>, ConcreteReadError> {
    let physical = PhysicalAccount::decode(bytes)?;
    FinalChainNonce::validate_bytes(physical.nonce).map_err(corrupt)?;
    physical.commitment_rlp()
}

struct PhysicalAccount<'a> {
    nonce: &'a [u8],
    balance: &'a [u8],
    storage_root: &'a [u8],
    code_hash: &'a [u8],
    code_size: u64,
}

impl<'a> PhysicalAccount<'a> {
    fn decode(bytes: &'a [u8]) -> Result<Self, ConcreteReadError> {
        let rlp = exact_rlp(bytes, "account")?;
        // Check the whole list before decoding fields to preserve error priority.
        let shape = || corrupt("account must be a five-field RLP list");
        if !rlp.is_list() {
            return Err(shape());
        }
        let mut payload = rlp.data().map_err(corrupt)?;
        let mut fields = [&[][..]; 5];
        for field in &mut fields {
            let size = Rlp::new(payload)
                .payload_info()
                .map_err(|_| shape())?
                .total();
            (*field, payload) = payload.split_at(size);
        }
        if !payload.is_empty() {
            return Err(shape());
        }
        Ok(Self {
            nonce: field_data(Rlp::new(fields[0]), "nonce")?,
            balance: field_data(Rlp::new(fields[1]), "balance")?,
            storage_root: optional_hash_data(Rlp::new(fields[2]), "storage root")?,
            code_hash: optional_hash_data(Rlp::new(fields[3]), "code hash")?,
            code_size: Rlp::new(fields[4]).as_val::<u64>().map_err(corrupt)?,
        })
    }

    fn account(&self) -> Result<ConcreteAccount, ConcreteReadError> {
        let nonce = FinalChainNonce::from_bytes(self.nonce).map_err(corrupt)?;
        Ok(ConcreteAccount {
            nonce,
            balance: ConcreteAccountBalance::new(BigUint::from_bytes_be(self.balance)),
            storage_root: pad_hash(self.storage_root),
            code_hash: pad_hash(self.code_hash),
            code_size: self.code_size,
        })
    }

    fn commitment_rlp(&self) -> Result<Vec<u8>, ConcreteReadError> {
        use super::witness_rlp::{Part::Data, list};

        let root = empty_trie_root();
        let hash = empty_code_hash();
        list(&[
            Data(self.nonce),
            Data(self.balance),
            Data(if self.storage_root.is_empty() {
                &root
            } else {
                self.storage_root
            }),
            Data(if self.code_hash.is_empty() {
                &hash
            } else {
                self.code_hash
            }),
        ])
    }
}

/// Returns the 32-byte version-column prefix for an unhashed account address.
pub fn account_version_prefix(address: [u8; 20]) -> [u8; 32] {
    keccak256(&address)
}

/// Returns the 32-byte version-column prefix for a logical slot. The reference
/// hashes the logical key for the account trie path, then hashes address+path.
pub fn storage_version_prefix(address: [u8; 20], key: ConcreteStorageKey) -> [u8; 32] {
    let path = storage_trie_path(key);
    let mut input = [0_u8; 52];
    input[..20].copy_from_slice(&address);
    input[20..].copy_from_slice(&path);
    keccak256(&input)
}

/// Forms the persisted version key as prefix plus big-endian period.
pub fn versioned_key(prefix: [u8; 32], period: FinalChainBlockNumber) -> [u8; 40] {
    let mut key = [0_u8; 40];
    key[..32].copy_from_slice(&prefix);
    key[32..].copy_from_slice(&period.as_u64().to_be_bytes());
    key
}

pub(crate) fn storage_trie_path(key: ConcreteStorageKey) -> [u8; 32] {
    keccak256(&key.0)
}

pub(crate) fn storage_prefix_for_path(address: [u8; 20], path: [u8; 32]) -> [u8; 32] {
    let mut input = [0_u8; 52];
    input[..20].copy_from_slice(&address);
    input[20..].copy_from_slice(&path);
    keccak256(&input)
}

pub(crate) const fn empty_trie_root() -> [u8; 32] {
    // Keccak-256 of the RLP empty string (0x80).
    [
        0x56, 0xe8, 0x1f, 0x17, 0x1b, 0xcc, 0x55, 0xa6, 0xff, 0x83, 0x45, 0xe6, 0x92, 0xc0, 0xf8,
        0x6e, 0x5b, 0x48, 0xe0, 0x1b, 0x99, 0x6c, 0xad, 0xc0, 0x01, 0x62, 0x2f, 0xb5, 0xe3, 0x63,
        0xb4, 0x21,
    ]
}

pub(crate) const fn empty_code_hash() -> [u8; 32] {
    // Keccak-256 of the empty byte string.
    [
        0xc5, 0xd2, 0x46, 0x01, 0x86, 0xf7, 0x23, 0x3c, 0x92, 0x7e, 0x7d, 0xb2, 0xdc, 0xc7, 0x03,
        0xc0, 0xe5, 0x00, 0xb6, 0x53, 0xca, 0x82, 0x27, 0x3b, 0x7b, 0xfa, 0xd8, 0x04, 0x5d, 0x85,
        0xa4, 0x70,
    ]
}

#[cfg(test)]
#[test]
fn empty_commitment_digests_match_keccak_preimages() {
    assert_eq!(empty_trie_root(), keccak256(&[0x80]));
    assert_eq!(empty_code_hash(), keccak256(&[]));
}

pub(crate) fn keccak256(bytes: &[u8]) -> [u8; 32] {
    rustaxa_types::keccak256(bytes).0
}

fn exact_rlp<'a>(bytes: &'a [u8], label: &str) -> Result<Rlp<'a>, ConcreteReadError> {
    let rlp = Rlp::new(bytes);
    let total = rlp.payload_info().map_err(corrupt)?.total();
    if total != bytes.len() {
        return Err(corrupt(format!("{label} has trailing bytes")));
    }
    Ok(rlp)
}

fn exact_field_count(rlp: &Rlp<'_>, count: usize) -> bool {
    // The RLP iterator stops at a malformed suffix as well as at the list end.
    rlp.at_with_offset(count - 1)
        .is_ok_and(|(last, offset)| offset + last.as_raw().len() == rlp.as_raw().len())
}

fn field_data<'a>(field: Rlp<'a>, label: &str) -> Result<&'a [u8], ConcreteReadError> {
    if !field.is_data() {
        return Err(corrupt(format!("{label} must be an RLP byte string")));
    }
    let data = field.data().map_err(corrupt)?;
    if field.as_raw().first() == Some(&0x81) && data[0] < 0x80 {
        return Err(corrupt(format!(
            "{label} is not a canonical RLP byte string"
        )));
    }
    Ok(data)
}

fn optional_hash_data<'a>(field: Rlp<'a>, label: &str) -> Result<&'a [u8], ConcreteReadError> {
    let bytes = field_data(field, label)?;
    if bytes.len() > 32 {
        return Err(corrupt(format!("{label} exceeds 32 bytes")));
    }
    Ok(bytes)
}

fn pad_hash(bytes: &[u8]) -> Option<[u8; 32]> {
    if bytes.is_empty() {
        return None;
    }
    let mut hash = [0_u8; 32];
    hash[32 - bytes.len()..].copy_from_slice(bytes);
    Some(hash)
}

fn exact_hash(bytes: &[u8], label: &str) -> Result<[u8; 32], ConcreteReadError> {
    bytes
        .try_into()
        .map_err(|_| corrupt(format!("{label} must be 32 bytes")))
}

pub(crate) fn corrupt(error: impl std::fmt::Display) -> ConcreteReadError {
    ConcreteReadError::Corrupt(error.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn owned_account_keeps_the_proven_row_and_errors() {
        for hex in [
            "c780820001808080",
            "c58080078080",
            "c58080808080",
            "c50080808080",
            "c180",
            "80",
            "c58100808080",
        ] {
            let bytes = hex::decode(hex).unwrap();
            let expected = decode_physical_account(&bytes);
            let source = bytes.as_ptr();
            let result = decode_owned_account(bytes);
            if let Ok(row) = &result {
                assert_eq!(source, row.physical_rlp.as_ptr());
            }
            assert_eq!(result, expected);
        }
    }

    use super::*;
    use rlp::RlpStream;

    #[test]
    fn account_commitment_matches_stream_at_length_boundaries() {
        for size in [0, 1, 2, 48, 49, 50, 51, 52, 55, 56, 255, 256] {
            let balance = vec![0_u8; size];
            for width in [0, 1, 32] {
                let hash = &[0x80_u8; 32][..width];
                let mut physical = RlpStream::new_list(5);
                physical
                    .append(&127_u8)
                    .append(&balance)
                    .append(&hash)
                    .append(&hash)
                    .append(&0_u8);
                let mut expected = RlpStream::new_list(4);
                expected.append(&127_u8).append(&balance);
                if hash.is_empty() {
                    expected.append(&empty_trie_root().as_slice());
                    expected.append(&empty_code_hash().as_slice());
                } else {
                    expected.append(&hash).append(&hash);
                }
                let bytes = physical.out();
                let record = decode_physical_account(&bytes).unwrap();
                let expected = expected.out().to_vec();
                assert_eq!(physical_account_commitment_rlp(&bytes).unwrap(), expected);
                assert_eq!(account_commitment_rlp(&record).unwrap(), expected);
            }
        }
    }

    #[test]
    fn borrowed_account_commitment_preserves_raw_fields() {
        let physical = hex::decode("c9018200028200030480").unwrap();
        let expected = hex::decode("c80182000282000304").unwrap();
        assert_eq!(physical_account_commitment_rlp(&physical), Ok(expected));
        let mut record = decode_physical_account(&physical).unwrap();
        record.account.storage_root = None;
        assert_eq!(
            account_commitment_rlp(&record),
            Err(corrupt(
                "decoded account fields do not match preserved physical RLP"
            ))
        );

        let nonce = [0xa1_u8; 33];
        let mut balance = [0xb2_u8; 34];
        balance[0] = 0;
        let mut physical = RlpStream::new_list(5);
        physical
            .append(&nonce.as_slice())
            .append(&balance.as_slice())
            .append_empty_data()
            .append_empty_data()
            .append(&u64::MAX);
        let commitment = physical_account_commitment_rlp(&physical.out()).unwrap();
        let commitment = Rlp::new(&commitment);
        assert_eq!(commitment.at(0).unwrap().data().unwrap(), nonce);
        assert_eq!(commitment.at(1).unwrap().data().unwrap(), balance);
    }

    #[test]
    fn borrowed_account_commitment_keeps_physical_row_errors() {
        let mut long_hash = RlpStream::new_list(5);
        long_hash
            .append_empty_data()
            .append_empty_data()
            .append(&[7_u8; 33].as_slice())
            .append_empty_data()
            .append_empty_data();
        for (physical, error) in [
            (long_hash.out().to_vec(), "storage root exceeds 32 bytes"),
            (
                hex::decode("c50080808080").unwrap(),
                "non-canonical FinalChain nonce with leading zero",
            ),
            (
                hex::decode("c50080808000").unwrap(),
                "RlpInvalidIndirection",
            ),
            (
                hex::decode("c5808080808080").unwrap(),
                "account has trailing bytes",
            ),
            (
                hex::decode("c6808080808081").unwrap(),
                "account must be a five-field RLP list",
            ),
        ] {
            assert_eq!(
                physical_account_commitment_rlp(&physical),
                Err(corrupt(error))
            );
            assert_eq!(decode_physical_account(&physical), Err(corrupt(error)));
        }
    }

    #[test]
    fn physical_account_checks_list_shape_before_field_values() {
        for raw in [
            "c6810180808081",
            "c6810180808080ff",
            "858080808080",
            "c781018080808080",
        ] {
            let bytes = hex::decode(raw).unwrap();
            let error = if raw == "c6810180808080ff" {
                "account has trailing bytes"
            } else {
                "account must be a five-field RLP list"
            };
            assert_eq!(decode_physical_account(&bytes), Err(corrupt(error)));
        }
        assert_eq!(
            decode_physical_account(&hex::decode("c6810180808080").unwrap()),
            Err(corrupt("nonce is not a canonical RLP byte string"))
        );
    }
}
