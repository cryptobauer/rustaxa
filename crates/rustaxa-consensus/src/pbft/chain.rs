//! Restores the PBFT head, checks block linkage and projects head updates for finalization.

mod service;

use anyhow::{Context, Result, anyhow};
use ethereum_types::H256;
use rustaxa_storage::Storage;
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::pbft::PbftBlockLink;
use std::sync::{Arc, LockResult, RwLock, RwLockReadGuard, RwLockWriteGuard};

const PBFT_BLOCK_POS_IN_PERIOD_DATA: usize = 0;

/// The total size includes blocks with a null DAG anchor. The nonempty size excludes them.
/// Recovery follows block links to find the last non-null anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PbftChainHead {
    pub head_hash: H256,
    pub size: u64,
    pub non_empty_size: u64,
    pub last_pbft_block_hash: H256,
    pub last_non_null_pbft_dag_anchor_hash: H256,
}

/// `initialized_default` indicates that recovery wrote the default head because no head row
/// existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PbftChainStorageRestore {
    pub head: PbftChainHead,
    pub initialized_default: bool,
}

/// Persisted PBFT-head identity used by fail-closed storage migrations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PbftChainPersistedHeadIdentity {
    /// Number of finalized PBFT blocks represented by the persisted head.
    pub size: u64,
    /// Hash of the latest finalized PBFT block.
    pub last_pbft_block_hash: H256,
}

/// Loads only the persisted PBFT-head identity without initializing storage.
///
/// This read-only helper parses the existing zero-key legacy JSON row and
/// returns `None` when it is absent. It deliberately does not recover anchors
/// or create the default head, making it suitable for fail-closed migrations
/// that need finalized size/hash authority without startup side effects.
pub fn load_persisted_pbft_chain_head_identity(
    storage: &Storage,
) -> Result<Option<PbftChainPersistedHeadIdentity>> {
    let Some(bytes) = storage.pbft().head(H256::zero())? else {
        return Ok(None);
    };
    Ok(Some(decode_persisted_pbft_chain_head_identity(&bytes)?))
}

pub(crate) fn decode_persisted_pbft_chain_head_identity(
    bytes: &[u8],
) -> Result<PbftChainPersistedHeadIdentity> {
    let head = parse_legacy_head_json(bytes).context("PBFT_CHAIN_PARSE_HEAD_IDENTITY")?;
    validate_head(head).context("PBFT_CHAIN_VALIDATE_HEAD_IDENTITY")?;
    Ok(PbftChainPersistedHeadIdentity {
        size: head.size,
        last_pbft_block_hash: head.last_pbft_block_hash,
    })
}

/// An absent hash mapping gives `found = false`. A mapping to missing, malformed or
/// inconsistent period data is an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PbftBlockStorageLookup {
    pub found: bool,
    pub block_rlp: Vec<u8>,
}

/// Candidate PBFT block validation result.
///
/// `Valid` means the candidate extends the current PBFT head. Mismatch variants
/// carry expected and actual values for explicit caller-side diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PbftBlockValidation {
    Valid,
    PeriodMismatch { expected: u64, actual: u64 },
    PreviousHashMismatch { expected: H256, actual: H256 },
}

/// Tracks head transitions in memory. [`PbftChainService`] coordinates access to the stored
/// chain.
#[derive(Debug, Clone)]
pub struct PbftChain {
    head: PbftChainHead,
}

impl PbftChain {
    /// Creates a PBFT runtime state object from an externally loaded head.
    ///
    /// Returns an error when invariants are invalid.
    pub fn new(head: PbftChainHead) -> Result<Self> {
        validate_head(head)?;
        Ok(Self { head })
    }

    /// Returns the current PBFT head snapshot.
    pub fn head(&self) -> PbftChainHead {
        self.head
    }

    /// Projects the next head without changing the chain. Fails if the chain size would
    /// overflow.
    pub fn project_update(&self, block_hash: H256, anchor_hash: H256) -> Result<PbftChainHead> {
        let size = self
            .head
            .size
            .checked_add(1)
            .ok_or_else(|| anyhow!("pbft chain size overflow"))?;

        let (non_empty_size, last_non_null_pbft_dag_anchor_hash) = if anchor_hash == H256::zero() {
            (
                self.head.non_empty_size,
                self.head.last_non_null_pbft_dag_anchor_hash,
            )
        } else {
            (
                self.head
                    .non_empty_size
                    .checked_add(1)
                    .ok_or_else(|| anyhow!("pbft non-empty chain size overflow"))?,
                anchor_hash,
            )
        };

        Ok(PbftChainHead {
            head_hash: self.head.head_hash,
            size,
            non_empty_size,
            last_pbft_block_hash: block_hash,
            last_non_null_pbft_dag_anchor_hash,
        })
    }

    /// Returns the projected legacy persisted-head JSON fields for a candidate block.
    ///
    /// Legacy callers compute persisted `pbft_head` JSON before the full pivot DAG
    /// anchor is passed into `update`. This projection therefore accepts only the
    /// null/non-null anchor classification and preserves the current hidden
    /// `last_non_null_pbft_dag_anchor_hash` field.
    pub fn project_legacy_json_head(
        &self,
        block_hash: H256,
        increments_non_empty_size: bool,
    ) -> Result<PbftChainHead> {
        let size = self
            .head
            .size
            .checked_add(1)
            .ok_or_else(|| anyhow!("pbft chain size overflow"))?;
        let non_empty_size = if increments_non_empty_size {
            self.head
                .non_empty_size
                .checked_add(1)
                .ok_or_else(|| anyhow!("pbft non-empty chain size overflow"))?
        } else {
            self.head.non_empty_size
        };

        Ok(PbftChainHead {
            head_hash: self.head.head_hash,
            size,
            non_empty_size,
            last_pbft_block_hash: block_hash,
            last_non_null_pbft_dag_anchor_hash: self.head.last_non_null_pbft_dag_anchor_hash,
        })
    }

    /// Applies a PBFT head update in place and returns the new head snapshot.
    pub fn update(&mut self, block_hash: H256, anchor_hash: H256) -> Result<PbftChainHead> {
        let next = self.project_update(block_hash, anchor_hash)?;
        self.head = next;
        Ok(next)
    }

    /// Validates whether a candidate PBFT block extends the current head.
    ///
    /// Rules:
    /// - candidate period must equal `head.size + 1`
    /// - candidate prev hash must equal `head.last_pbft_block_hash`
    pub fn validate_next_block(
        &self,
        candidate_period: u64,
        candidate_prev_hash: H256,
    ) -> PbftBlockValidation {
        let Some(expected_period) = self.head.size.checked_add(1) else {
            return PbftBlockValidation::PeriodMismatch {
                expected: u64::MAX,
                actual: candidate_period,
            };
        };

        if expected_period != candidate_period {
            return PbftBlockValidation::PeriodMismatch {
                expected: expected_period,
                actual: candidate_period,
            };
        }

        if self.head.last_pbft_block_hash != candidate_prev_hash {
            return PbftBlockValidation::PreviousHashMismatch {
                expected: self.head.last_pbft_block_hash,
                actual: candidate_prev_hash,
            };
        }

        PbftBlockValidation::Valid
    }
}

/// Records whether startup had to create the default head row.
pub struct PbftChainState {
    /// Deterministic in-memory head state and transition rules.
    pub state: PbftChain,
    /// Whether startup restoration persisted the missing legacy default head.
    pub initialized_default: bool,
}

/// Clones share the chain lock and the storage handle used for finalized block queries.
#[derive(Clone)]
pub struct PbftChainService {
    storage: Option<Arc<Storage>>,
    state: Arc<RwLock<PbftChainState>>,
}

fn validate_head(head: PbftChainHead) -> Result<()> {
    if head.non_empty_size > head.size {
        return Err(anyhow!(
            "invalid pbft head: non_empty_size ({}) exceeds size ({})",
            head.non_empty_size,
            head.size
        ));
    }
    Ok(())
}

/// Loads the JSON head at the zero hash or writes a default head if the row is absent.
/// Follows stored block links to recover the last non-null DAG anchor. A missing link is an
/// error.
pub fn restore_pbft_chain_from_storage(storage: &Storage) -> Result<PbftChainStorageRestore> {
    let default = default_head();
    let Some(head_bytes) = storage.pbft().head(default.head_hash)? else {
        storage
            .pbft()
            .write_head(default.head_hash, legacy_head_json(default).as_bytes())
            .context("PBFT_CHAIN_WRITE_DEFAULT_HEAD")?;
        return Ok(PbftChainStorageRestore {
            head: default,
            initialized_default: true,
        });
    };

    let mut head = parse_legacy_head_json(&head_bytes).context("PBFT_CHAIN_PARSE_HEAD")?;
    head.last_non_null_pbft_dag_anchor_hash =
        recover_last_non_null_anchor(storage, head.last_pbft_block_hash)
            .context("PBFT_CHAIN_RECOVER_LAST_ANCHOR")?;
    validate_head(head)?;

    Ok(PbftChainStorageRestore {
        head,
        initialized_default: false,
    })
}

/// Checks only the block-to-period index.
pub fn pbft_block_exists_in_storage(storage: &Storage, pbft_block_hash: H256) -> Result<bool> {
    storage.pbft().exists(pbft_block_hash)
}

/// Resolves the finalized period by hash and checks the hash of the first item in the
/// stored period data before returning the signed block.
pub fn load_pbft_block_from_storage(
    storage: &Storage,
    pbft_block_hash: H256,
) -> Result<PbftBlockStorageLookup> {
    let Some((_, block_rlp)) = load_pbft_block_link_and_rlp(storage, pbft_block_hash)? else {
        return Ok(PbftBlockStorageLookup {
            found: false,
            block_rlp: Vec::new(),
        });
    };
    Ok(PbftBlockStorageLookup {
        found: true,
        block_rlp,
    })
}

fn default_head() -> PbftChainHead {
    PbftChainHead {
        head_hash: H256::zero(),
        size: 0,
        non_empty_size: 0,
        last_pbft_block_hash: H256::zero(),
        last_non_null_pbft_dag_anchor_hash: H256::zero(),
    }
}

fn recover_last_non_null_anchor(storage: &Storage, mut last_pbft_block_hash: H256) -> Result<H256> {
    while last_pbft_block_hash != H256::zero() {
        let Some((link, _)) = load_pbft_block_link_and_rlp(storage, last_pbft_block_hash)? else {
            return Err(anyhow!(
                "missing PBFT block {} while recovering PBFT chain head",
                format_hash(last_pbft_block_hash)
            ));
        };
        if link.pivot_dag_block_hash != H256::zero() {
            return Ok(link.pivot_dag_block_hash);
        }
        last_pbft_block_hash = link.prev_block_hash;
    }
    Ok(H256::zero())
}

fn load_pbft_block_link_and_rlp(
    storage: &Storage,
    pbft_block_hash: H256,
) -> Result<Option<(PbftBlockLink, Vec<u8>)>> {
    let Some(period) = storage.period().by_pbft_hash(pbft_block_hash)? else {
        return Ok(None);
    };
    let period_data = storage.period().data_raw(period)?;
    if period_data.is_empty() {
        return Err(anyhow!(
            "missing period data for PBFT block {} at period {}",
            format_hash(pbft_block_hash),
            period
        ));
    }

    let period_rlp = rlp::Rlp::new(&period_data);
    let block_rlp = period_rlp
        .at(PBFT_BLOCK_POS_IN_PERIOD_DATA)
        .context("PBFT_CHAIN_PERIOD_DATA_PBFT_BLOCK")?;
    let block_bytes = block_rlp.as_raw().to_vec();
    let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&block_bytes))
        .context("PBFT_CHAIN_DECODE_PBFT_BLOCK_LINK")?;
    if link.block_hash != pbft_block_hash {
        return Err(anyhow!(
            "PBFT block hash mismatch: requested {}, loaded {}",
            format_hash(pbft_block_hash),
            format_hash(link.block_hash)
        ));
    }

    Ok(Some((link, block_bytes)))
}

fn parse_legacy_head_json(head_bytes: &[u8]) -> Result<PbftChainHead> {
    let value: serde_json::Value = serde_json::from_slice(head_bytes)?;
    Ok(PbftChainHead {
        head_hash: parse_head_hash(&value, "head_hash")?,
        size: parse_head_u64(&value, "size")?,
        non_empty_size: parse_head_u64(&value, "non_empty_size")?,
        last_pbft_block_hash: parse_head_hash(&value, "last_pbft_block_hash")?,
        last_non_null_pbft_dag_anchor_hash: H256::zero(),
    })
}

fn parse_head_hash(value: &serde_json::Value, field: &str) -> Result<H256> {
    let raw = value
        .get(field)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow!("missing PBFT head hash field {field}"))?;
    let hex = raw.strip_prefix("0x").unwrap_or(raw);
    if hex.len() != 64 {
        return Err(anyhow!(
            "invalid PBFT head hash field {field}: expected 32-byte hex"
        ));
    }
    Ok(H256::from_slice(&hex_bytes(hex)?))
}

fn parse_head_u64(value: &serde_json::Value, field: &str) -> Result<u64> {
    value
        .get(field)
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| anyhow!("missing PBFT head numeric field {field}"))
}

fn legacy_head_json(head: PbftChainHead) -> String {
    format!(
        "{{\n\t\"head_hash\" : \"{}\",\n\t\"last_pbft_block_hash\" : \"{}\",\n\t\"non_empty_size\" : {},\n\t\"size\" : {}\n}}\n",
        format_hash(head.head_hash),
        format_hash(head.last_pbft_block_hash),
        head.non_empty_size,
        head.size
    )
}

fn format_hash(hash: H256) -> String {
    format!("0x{}", hex_lower(hash.as_bytes()))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hex_bytes(input: &str) -> Result<Vec<u8>> {
    if !input.len().is_multiple_of(2) {
        return Err(anyhow!("hex input has odd length"));
    }
    let mut out = Vec::with_capacity(input.len() / 2);
    for chunk in input.as_bytes().as_chunks::<2>().0 {
        let high = hex_value(chunk[0])?;
        let low = hex_value(chunk[1])?;
        out.push((high << 4) | low);
    }
    Ok(out)
}

fn hex_value(byte: u8) -> Result<u8> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(anyhow!("invalid hex digit")),
    }
}

#[cfg(test)]
mod tests;
