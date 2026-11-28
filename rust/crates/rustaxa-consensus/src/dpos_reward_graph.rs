//! Deterministic DPoS reward-graph codec and mutation helpers.
//!
//! The module owns a compact persistence-ready snapshot of validator reward
//! bookkeeping used by reward-claim flows. All mutation helpers are explicit and
//! validate dangling refs, duplicate keys, and count bounds before mutating
//! in-memory state.

use num_bigint::BigUint;
use rlp::{DecoderError, Rlp, RlpStream};
use rustaxa_types::DposTokenAmount;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Ethereum-style address type for validator identity.
mod codec;
mod cursors;
mod error;
mod heads;

pub use codec::{decode_dpos_reward_graph, encode_dpos_reward_graph};
pub use error::DposRewardGraphError;

pub type Validator = [u8; 20];

/// Ethereum-style address type for delegator identity.
pub type Delegator = [u8; 20];

/// Exact cumulative reward-per-stake index used by DPoS reward accounting.
///
/// The value is deliberately arbitrary width: consensus arithmetic must not
/// truncate at the EVM `uint256` boundary. Snapshot and graph codecs decide
/// how the value is represented as bytes; this type owns only its mathematical
/// meaning and the rounding rules applied while advancing or settling it.
#[repr(transparent)]
#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct DposRewardIndex(BigUint);

impl DposRewardIndex {
    /// Returns the zero reward index.
    pub(crate) fn zero() -> Self {
        Self(BigUint::from(0_u8))
    }

    /// Builds an index from canonical minimal big-endian bytes.
    ///
    /// Empty bytes encode zero. Nonzero values must not contain a leading zero;
    /// there is intentionally no maximum width.
    pub(crate) fn from_canonical_bytes(
        raw: &[u8],
        field: &'static str,
    ) -> Result<Self, DposRewardGraphError> {
        if raw.first() == Some(&0_u8) {
            return Err(DposRewardGraphError::InvalidRlp(format!(
                "{field} uses non-canonical bigint bytes"
            )));
        }
        Ok(Self(BigUint::from_bytes_be(raw)))
    }

    /// Encodes the index using canonical minimal big-endian bytes.
    pub(crate) fn to_canonical_bytes(&self) -> Vec<u8> {
        if self.0 == BigUint::from(0_u8) {
            return Vec::new();
        }
        self.0.to_bytes_be()
    }

    #[cfg(test)]
    fn into_biguint_for_boundary(self) -> BigUint {
        self.0
    }

    /// Advances this cumulative index using legacy floor rounding.
    pub(crate) fn advance(
        &self,
        pool: BigUint,
        maximum_stake: BigUint,
        total_stake: BigUint,
    ) -> Result<Self, DposRewardGraphError> {
        if total_stake == BigUint::from(0_u8) {
            return Err(DposRewardGraphError::ZeroDenominator);
        }
        Ok(Self(&self.0 + (pool * maximum_stake / total_stake)))
    }

    /// Computes the exact floor-rounded reward accrued since `cursor`.
    pub(crate) fn reward_since(
        &self,
        cursor: &Self,
        principal: BigUint,
        maximum_stake: BigUint,
    ) -> Result<BigUint, DposRewardGraphError> {
        if self < cursor {
            return Err(DposRewardGraphError::ArithmeticUnderflow {
                left: "current_rps",
                right: "cursor_rps",
            });
        }
        if maximum_stake == BigUint::from(0_u8) {
            return Ok(BigUint::from(0_u8));
        }
        Ok((&self.0 - &cursor.0) * principal / maximum_stake)
    }
}

impl From<BigUint> for DposRewardIndex {
    fn from(value: BigUint) -> Self {
        Self(value)
    }
}

#[cfg(test)]
impl PartialEq<BigUint> for DposRewardIndex {
    fn eq(&self, other: &BigUint) -> bool {
        &self.0 == other
    }
}

/// Key used for reward nodes: `(validator, block)`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct NodeKey {
    pub validator: Validator,
    pub block: u64,
}

/// Internal reward node value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Node {
    pub(crate) reward_per_stake: DposRewardIndex,
    pub count: u32,
}

const SCHEMA_VERSION: u8 = 1;

/// In-memory deterministic storage shape for DPoS reward graph state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DposRewardGraph {
    nodes: BTreeMap<NodeKey, Node>,
    validator_heads: BTreeMap<Validator, u64>,
    delegation_cursors: BTreeMap<(Validator, Delegator), u64>,
    history_complete: bool,

    stale_validator_heads: BTreeSet<Validator>,
    current_block: u64,
}

impl Default for DposRewardGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl DposRewardGraph {
    /// Creates an empty, history-complete graph at block zero.
    /// Initial nodes and references must be added through `bootstrap_node`.
    pub fn new() -> Self {
        Self {
            nodes: BTreeMap::new(),
            validator_heads: BTreeMap::new(),
            delegation_cursors: BTreeMap::new(),
            history_complete: true,
            stale_validator_heads: BTreeSet::new(),
            current_block: 0,
        }
    }

    /// Returns the checkpoint block, or rejects incomplete legacy provenance.
    pub fn current_block(&self) -> Result<u64, DposRewardGraphError> {
        self.ensure_complete()?;
        Ok(self.current_block)
    }

    /// Constructs provenance for a legacy snapshot whose reward-reference
    /// history cannot be reconstructed locally. Incomplete graphs may be
    /// encoded and decoded, but cannot serve reads or mutations.
    pub fn incomplete() -> Self {
        Self {
            history_complete: false,
            ..Self::new()
        }
    }

    fn ensure_complete(&self) -> Result<(), DposRewardGraphError> {
        if self.history_complete {
            Ok(())
        } else {
            Err(DposRewardGraphError::GraphHistoryIncomplete)
        }
    }

    /// Reports the explicitly permitted legacy stale-head state.
    /// Incomplete provenance cannot answer this query.
    pub(crate) fn is_stale_head(
        &self,
        validator: &Validator,
    ) -> Result<bool, DposRewardGraphError> {
        self.ensure_complete()?;
        Ok(self.stale_validator_heads.contains(validator))
    }

    /// Loads one arbitrary-width reward node by validator and block.
    /// Missing nodes and incomplete history are hard errors.
    pub fn load_node(&self, key: &NodeKey) -> Result<Node, DposRewardGraphError> {
        self.ensure_complete()?;
        self.nodes
            .get(key)
            .cloned()
            .ok_or(DposRewardGraphError::MissingNode {
                validator: key.validator,
                block: key.block,
            })
    }

    fn apply_mutation<F>(&mut self, mutator: F) -> Result<(), DposRewardGraphError>
    where
        F: FnOnce(&mut Self) -> Result<(), DposRewardGraphError>,
    {
        if !self.history_complete {
            return Err(DposRewardGraphError::GraphHistoryIncomplete);
        }
        let mut graph = self.clone();
        mutator(&mut graph)?;
        if graph.history_complete {
            graph.validate_count_contract()?;
        }
        *self = graph;
        Ok(())
    }

    /// Returns the canonical live reward-state rows needed to bind the native
    /// DPoS snapshot to the concrete precompile storage projection.
    ///
    /// The returned keys and nodes are ordered exactly as the graph's internal
    /// maps. Incomplete legacy provenance is rejected because it cannot prove
    /// which historical reward-state rows remain live. Callers must encode the
    /// rows using the legacy DPoS storage-key and RLP contracts.
    pub(crate) fn live_nodes(&self) -> Result<Vec<(NodeKey, Node)>, DposRewardGraphError> {
        self.ensure_complete()?;
        Ok(self
            .nodes
            .iter()
            .map(|(key, node)| (*key, node.clone()))
            .collect())
    }

    /// Advances the graph block monotonically without recomputing counts.
    pub fn next_block(&mut self, next_block: u64) -> Result<(), DposRewardGraphError> {
        self.apply_mutation(|graph| {
            if next_block < graph.current_block {
                return Err(DposRewardGraphError::CheckpointRegression {
                    current: graph.current_block,
                    next: next_block,
                });
            }
            graph.current_block = next_block;
            Ok(())
        })
    }

    /// Computes exact cumulative reward-per-stake from typed token inputs.
    /// Intermediates remain arbitrary-width; zero total stake fails while all
    /// input widths have already been validated by `DposTokenAmount`.
    pub(crate) fn reward_per_stake(
        &self,
        head_rps: &DposRewardIndex,
        pool: DposTokenAmount,
        max_stake: DposTokenAmount,
        total_stake: DposTokenAmount,
    ) -> Result<DposRewardIndex, DposRewardGraphError> {
        self.ensure_complete()?;
        head_rps.advance(
            token_amount_biguint(pool),
            token_amount_biguint(max_stake),
            token_amount_biguint(total_stake),
        )
    }

    /// Computes the exact floor-rounded reward from cumulative cursor values.
    /// Principal and maximum stake are checked uint256 domain inputs.
    pub(crate) fn reward_from_cursor(
        &self,
        cursor_rps: &DposRewardIndex,
        current_rps: DposRewardIndex,
        principal: DposTokenAmount,
        max_stake: DposTokenAmount,
    ) -> Result<BigUint, DposRewardGraphError> {
        self.ensure_complete()?;
        current_rps.reward_since(
            cursor_rps,
            token_amount_biguint(principal),
            token_amount_biguint(max_stake),
        )
    }

    /// Returns the low 256 bits as an ABI word, the model's sole modulo boundary.
    pub fn reward_to_u256_abi(value: &BigUint) -> [u8; 32] {
        let bytes = value.to_bytes_be();
        let mut out = [0_u8; 32];
        let take = bytes.len().min(32);
        out[32 - take..].copy_from_slice(&bytes[bytes.len() - take..]);
        out
    }

    fn increment_count(&mut self, node: &NodeKey) -> Result<(), DposRewardGraphError> {
        let node_key = *node;
        let node = self
            .nodes
            .get_mut(node)
            .ok_or(DposRewardGraphError::MissingNode {
                validator: node_key.validator,
                block: node_key.block,
            })?;
        node.count = node
            .count
            .checked_add(1)
            .ok_or(DposRewardGraphError::CountOverflow {
                validator: node_key.validator,
                block: node_key.block,
            })?;
        Ok(())
    }

    fn decrement_count(&mut self, node: &NodeKey) -> Result<(), DposRewardGraphError> {
        let node_key = *node;
        let next_count = {
            let node = self
                .nodes
                .get_mut(node)
                .ok_or(DposRewardGraphError::MissingNode {
                    validator: node_key.validator,
                    block: node_key.block,
                })?;
            let next_count =
                node.count
                    .checked_sub(1)
                    .ok_or(DposRewardGraphError::CountUnderflow {
                        validator: node_key.validator,
                        block: node_key.block,
                    })?;
            node.count = next_count;
            next_count
        };
        if next_count == 0 {
            self.nodes.remove(&node_key);
        }
        Ok(())
    }

    fn validate_count_contract(&self) -> Result<(), DposRewardGraphError> {
        if !self.history_complete {
            return Ok(());
        }

        let mut required: std::collections::BTreeMap<NodeKey, u32> = BTreeMap::new();
        for (cursor_key, block) in &self.delegation_cursors {
            let node_key = NodeKey {
                validator: cursor_key.0,
                block: *block,
            };
            if !self.nodes.contains_key(&node_key) {
                return Err(DposRewardGraphError::DanglingCursor {
                    validator: cursor_key.0,
                    delegator: cursor_key.1,
                    block: *block,
                });
            }
            let entry = required.entry(node_key).or_insert(0);
            *entry = entry
                .checked_add(1)
                .ok_or(DposRewardGraphError::CountOverflow {
                    validator: cursor_key.0,
                    block: *block,
                })?;
        }

        for (validator, block) in &self.validator_heads {
            let node_key = NodeKey {
                validator: *validator,
                block: *block,
            };
            if self.stale_validator_heads.contains(validator) {
                continue;
            }
            if !self.nodes.contains_key(&node_key) {
                return Err(DposRewardGraphError::DanglingHead {
                    validator: *validator,
                    block: *block,
                });
            }
            let entry = required.entry(node_key).or_insert(0);
            *entry = entry
                .checked_add(1)
                .ok_or(DposRewardGraphError::CountOverflow {
                    validator: *validator,
                    block: *block,
                })?;
        }

        for (node_key, node) in &self.nodes {
            let required_count = required.get(node_key).copied().unwrap_or(0);
            if node.count == 0 || node.count < required_count {
                return Err(DposRewardGraphError::CountMismatch {
                    validator: node_key.validator,
                    block: node_key.block,
                });
            }
        }

        for validator in self.stale_validator_heads.iter() {
            self.validator_heads.get(validator).copied().ok_or(
                DposRewardGraphError::MissingStaleHead {
                    validator: *validator,
                },
            )?;
        }
        Ok(())
    }
}

fn token_amount_biguint(amount: DposTokenAmount) -> BigUint {
    BigUint::from_bytes_be(&amount.to_fixed_be_bytes())
}

/// Computes `current_rps = head_rps + floor(pool * max_stake / total_stake)`
/// with arbitrary-width unsigned arithmetic. A zero denominator fails.
#[cfg(test)]
fn reward_per_stake(
    head_rps: &BigUint,
    pool: BigUint,
    max_stake: BigUint,
    total_stake: BigUint,
) -> Result<BigUint, DposRewardGraphError> {
    DposRewardIndex::from(head_rps.clone())
        .advance(pool, max_stake, total_stake)
        .map(DposRewardIndex::into_biguint_for_boundary)
}

/// Computes `floor((current_rps - cursor_rps) * principal / max_stake)` exactly.
/// A regressed cursor fails; zero maximum stake returns zero for legacy parity.
#[cfg(test)]
fn reward_from_cursor_principal(
    current_rps: &BigUint,
    cursor_rps: &BigUint,
    principal: BigUint,
    max_stake: BigUint,
) -> Result<BigUint, DposRewardGraphError> {
    DposRewardIndex::from(current_rps.clone()).reward_since(
        &DposRewardIndex::from(cursor_rps.clone()),
        principal,
        max_stake,
    )
}

#[cfg(test)]
mod tests;
