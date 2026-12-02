//! Authentication and serialization of reward nodes and iterable membership.

use super::*;

#[derive(Clone)]
pub(in crate::final_chain::native_session) enum ExpectedRaw {
    Exact(Vec<u8>),
    OneOf(Vec<Vec<u8>>),
    Empty,
    LittleEndianZero(usize),
}

impl ExpectedRaw {
    pub(in crate::final_chain::native_session) fn matches(
        &self,
        read: &ConcreteRead<Vec<u8>>,
    ) -> bool {
        match self {
            Self::Exact(expected) => match read {
                ConcreteRead::Present(value) => value == expected,
                ConcreteRead::Absent | ConcreteRead::Tombstone => expected.is_empty(),
            },
            Self::OneOf(expected) => match read {
                ConcreteRead::Present(value) => expected.contains(value),
                ConcreteRead::Absent | ConcreteRead::Tombstone => {
                    expected.iter().any(Vec::is_empty)
                }
            },
            Self::Empty => match read {
                ConcreteRead::Present(value) => value.is_empty(),
                ConcreteRead::Absent | ConcreteRead::Tombstone => true,
            },
            Self::LittleEndianZero(width) => match read {
                ConcreteRead::Present(value) => {
                    value.is_empty()
                        || (value.len() == *width && value.iter().all(|byte| *byte == 0))
                }
                ConcreteRead::Absent | ConcreteRead::Tombstone => true,
            },
        }
    }
}

pub(in crate::final_chain::native_session) fn checked_put(
    trace: &mut FinalChainNativeRawTrace<'_>,
    key: ConcreteStorageKey,
    expected: ExpectedRaw,
    replacement: Vec<u8>,
    label: &str,
) -> std::result::Result<(), FinalChainNativeSessionError> {
    let current = trace.expectation(DPOS_CONTRACT_ADDRESS, key)?;
    if !expected.matches(&current) {
        return Err(FinalChainNativeSessionError::RawIntegrity(format!(
            "{label} raw/domain facts disagree"
        )));
    }
    trace.put(DPOS_CONTRACT_ADDRESS, key, replacement)
}

pub(in crate::final_chain::native_session) struct NodeTrace {
    pub(super) nodes: BTreeMap<NodeKey, Node>,
}

impl NodeTrace {
    pub(in crate::final_chain::native_session) fn new(
        snapshot: &DposSnapshot,
    ) -> std::result::Result<Self, FinalChainNativeSessionError> {
        Ok(Self {
            nodes: snapshot
                .reward_reference_graph
                .live_nodes()
                .map_err(domain)?
                .into_iter()
                .collect(),
        })
    }

    pub(in crate::final_chain::native_session) fn contains(
        &self,
        validator: [u8; 20],
        block: u64,
    ) -> bool {
        self.nodes.contains_key(&NodeKey { validator, block })
    }

    pub(in crate::final_chain::native_session) fn decrement_and_write(
        &mut self,
        validator: [u8; 20],
        block: u64,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        let key = NodeKey { validator, block };
        let before = self
            .nodes
            .get(&key)
            .cloned()
            .ok_or_else(|| domain("reward-reference node is absent"))?;
        let count = before
            .count
            .checked_sub(1)
            .ok_or_else(|| domain("reward-reference node count underflow"))?;
        let after = Node {
            reward_per_stake: before.reward_per_stake.clone(),
            count,
        };
        checked_put(
            trace,
            reward_node_key(validator, block),
            ExpectedRaw::Exact(encode_node(&before)),
            if count == 0 {
                Vec::new()
            } else {
                encode_node(&after)
            },
            "decremented reward-reference node",
        )?;
        if count == 0 {
            self.nodes.remove(&key);
        } else {
            self.nodes.insert(key, after);
        }
        Ok(())
    }

    pub(in crate::final_chain::native_session) fn write_final(
        &mut self,
        validator: [u8; 20],
        block: u64,
        after: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        let key = NodeKey { validator, block };
        let final_node = after
            .reward_reference_graph
            .load_node(&key)
            .map_err(domain)?;
        let expected = self
            .nodes
            .get(&key)
            .map(|node| ExpectedRaw::Exact(encode_node(node)))
            .unwrap_or(ExpectedRaw::Empty);
        checked_put(
            trace,
            reward_node_key(validator, block),
            expected,
            encode_node(&final_node),
            "current reward-reference node",
        )?;
        self.nodes.insert(key, final_node);
        Ok(())
    }
}

pub(in crate::final_chain::native_session) fn create_iterable(
    trace: &mut FinalChainNativeRawTrace<'_>,
    prefix: &[u8],
    before: &[Vec<u8>],
    item: Vec<u8>,
) -> std::result::Result<(), FinalChainNativeSessionError> {
    if before.iter().any(|existing| existing == &item) {
        return Err(domain("iterable-map create found an existing item"));
    }
    let position = u32::try_from(before.len() + 1)
        .map_err(|_| domain("iterable-map position exceeds uint32"))?;
    checked_put(
        trace,
        iterable_item_key(prefix, position),
        ExpectedRaw::Empty,
        item.clone(),
        "iterable-map new item",
    )?;
    checked_put(
        trace,
        iterable_position_key(prefix, &item),
        ExpectedRaw::Empty,
        position.to_le_bytes().to_vec(),
        "iterable-map new position",
    )?;
    checked_put(
        trace,
        iterable_count_key(prefix),
        if before.is_empty() {
            ExpectedRaw::LittleEndianZero(4)
        } else {
            ExpectedRaw::Exact((before.len() as u32).to_le_bytes().to_vec())
        },
        position.to_le_bytes().to_vec(),
        "iterable-map create count",
    )
}

pub(super) fn remove_iterable(
    trace: &mut FinalChainNativeRawTrace<'_>,
    prefix: &[u8],
    before: &[Vec<u8>],
    item: &[u8],
) -> std::result::Result<(), FinalChainNativeSessionError> {
    let index = before
        .iter()
        .position(|existing| existing.as_slice() == item)
        .ok_or_else(|| domain("iterable-map remove item is absent"))?;
    let position =
        u32::try_from(index + 1).map_err(|_| domain("iterable-map position exceeds uint32"))?;
    let count =
        u32::try_from(before.len()).map_err(|_| domain("iterable-map count exceeds uint32"))?;
    let last = before
        .last()
        .ok_or_else(|| domain("iterable-map remove has zero count"))?;
    if position == count {
        checked_put(
            trace,
            iterable_item_key(prefix, position),
            ExpectedRaw::Exact(item.to_vec()),
            Vec::new(),
            "iterable-map last item",
        )?;
        checked_put(
            trace,
            iterable_position_key(prefix, item),
            ExpectedRaw::Exact(position.to_le_bytes().to_vec()),
            Vec::new(),
            "iterable-map last position",
        )?;
    } else {
        checked_put(
            trace,
            iterable_position_key(prefix, last),
            ExpectedRaw::Exact(count.to_le_bytes().to_vec()),
            position.to_le_bytes().to_vec(),
            "iterable-map moved position",
        )?;
        checked_put(
            trace,
            iterable_item_key(prefix, position),
            ExpectedRaw::Exact(item.to_vec()),
            last.clone(),
            "iterable-map replacement item",
        )?;
        checked_put(
            trace,
            iterable_position_key(prefix, item),
            ExpectedRaw::Exact(position.to_le_bytes().to_vec()),
            Vec::new(),
            "iterable-map removed position",
        )?;
        checked_put(
            trace,
            iterable_item_key(prefix, count),
            ExpectedRaw::Exact(last.clone()),
            Vec::new(),
            "iterable-map old last item",
        )?;
    }
    checked_put(
        trace,
        iterable_count_key(prefix),
        ExpectedRaw::Exact(count.to_le_bytes().to_vec()),
        (count - 1).to_le_bytes().to_vec(),
        "iterable-map remove count",
    )
}
