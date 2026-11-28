//! Encodes and decodes finalized account snapshots.

use super::*;

/// Encodes a full FinalChain account snapshot into deterministic RLP.
///
/// The payload is a sorted list of account entries keyed by address. Each entry
/// stores the account fields currently exposed through the Rust/C++ bridge:
/// nonce, balance bytes, storage root, code hash, and code size. Empty accounts
/// are omitted by the caller by absence from the map, matching the in-memory
/// account model used for historical reads.
pub(super) fn encode_account_snapshot_rlp(accounts: &HashMap<[u8; 20], Account>) -> Vec<u8> {
    let sorted_accounts = accounts.iter().collect::<BTreeMap<_, _>>();
    let mut stream = rlp::RlpStream::new_list(sorted_accounts.len());
    for (address, account) in sorted_accounts {
        stream.begin_list(6);
        stream.append(&address.as_slice());
        stream.append(&account.nonce.to_bytes().as_slice());
        stream.append(&account.balance.to_snapshot_bytes().as_slice());
        stream.append(&account.storage_root_hash.as_slice());
        stream.append(&account.code_hash.as_slice());
        stream.append(&account.code_size);
    }
    stream.out().to_vec()
}

/// Decodes a persisted account snapshot payload.
///
/// Malformed field counts, address lengths, root lengths, or code-hash lengths
/// are hard errors because FinalChain account facts feed consensus transaction
/// filtering and read-only execution checks after restart.
pub(super) fn decode_account_snapshot_rlp(
    raw: &[u8],
) -> Result<HashMap<[u8; 20], Account>, anyhow::Error> {
    let rlp = Rlp::new(raw);
    let mut accounts = HashMap::with_capacity(rlp.item_count()?);
    for item in rlp.iter() {
        if item.item_count()? != 6 {
            anyhow::bail!("account snapshot entry must contain exactly six items");
        }
        let address = decode_address(&item.at(0)?, "account address")?;
        accounts.insert(
            address,
            Account {
                nonce: FinalChainNonce::from_bytes(item.at(1)?.data()?)?,
                balance: rustaxa_types::FinalChainAccountBalance::from_snapshot_bytes(
                    item.at(2)?.data()?,
                )?,
                storage_root_hash: decode_fixed_hash(&item.at(3)?, "account storage root")?,
                code_hash: decode_fixed_hash(&item.at(4)?, "account code hash")?,
                code_size: item.val_at(5)?,
            },
        );
    }
    Ok(accounts)
}
