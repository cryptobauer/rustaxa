//! Canonical RLP for reward nodes, heads, cursors, and graph metadata.

use super::*;

fn decode_u64(raw: &[u8], field: &'static str) -> Result<u64, DposRewardGraphError> {
    if raw.is_empty() {
        return Ok(0);
    }
    if raw[0] == 0_u8 {
        return Err(DposRewardGraphError::InvalidRlp(format!(
            "{field} uses non-canonical uint encoding"
        )));
    }
    if raw.len() > 8 {
        return Err(DposRewardGraphError::InvalidRlp(format!(
            "{field} out of u64 bounds"
        )));
    }
    let mut bytes = [0_u8; 8];
    bytes[8 - raw.len()..].copy_from_slice(raw);
    Ok(u64::from_be_bytes(bytes))
}

fn decode_address(raw: &[u8], field: &'static str) -> Result<[u8; 20], DposRewardGraphError> {
    if raw.len() != 20 {
        return Err(DposRewardGraphError::InvalidAddress(field));
    }
    let mut out = [0_u8; 20];
    out.copy_from_slice(raw);
    Ok(out)
}

fn decode_u64_vec(raw: &[u8], field: &'static str) -> Result<u64, DposRewardGraphError> {
    decode_u64(raw, field)
}

fn decode_count(raw: &[u8], field: &'static str) -> Result<u32, DposRewardGraphError> {
    let value = decode_u64(raw, field)?;
    u32::try_from(value)
        .map_err(|_| DposRewardGraphError::InvalidRlp(format!("{field} exceeds u32")))
}

fn decode_node_reward(
    raw: &[u8],
    field: &'static str,
) -> Result<DposRewardIndex, DposRewardGraphError> {
    DposRewardIndex::from_canonical_bytes(raw, field)
}

fn encode_node_reward(value: &DposRewardIndex) -> Vec<u8> {
    value.to_canonical_bytes()
}

/// Encode the graph into canonical RLP.
///
/// - item 0: schema version
/// - item 1: nodes as `[[validator,block,reward_per_stake,count], ...]`
/// - item 2: validator heads as `[[validator,head], ...]`
/// - item 3: delegation cursors as `[[validator,delegator,block], ...]`
/// - item 4: stale validator head markers as `[validator, ...]`
/// - item 5: history complete flag
/// - item 6: current block
pub fn encode_dpos_reward_graph(graph: &DposRewardGraph) -> Result<Vec<u8>, DposRewardGraphError> {
    graph.validate_count_contract()?;

    let mut nodes = RlpStream::new_list(graph.nodes.len());
    for (key, node) in &graph.nodes {
        let mut entry = RlpStream::new_list(4);
        entry.append(&key.validator.to_vec());
        entry.append(&key.block);
        entry.append(&encode_node_reward(&node.reward_per_stake));
        entry.append(&node.count);
        nodes.append_raw(&entry.out(), 1);
    }

    let mut heads = RlpStream::new_list(graph.validator_heads.len());
    for (validator, head) in &graph.validator_heads {
        let mut entry = RlpStream::new_list(2);
        entry.append(&validator.to_vec());
        entry.append(head);
        heads.append_raw(&entry.out(), 1);
    }

    let mut cursors = RlpStream::new_list(graph.delegation_cursors.len());
    for ((validator, delegator), head) in &graph.delegation_cursors {
        let mut entry = RlpStream::new_list(3);
        entry.append(&validator.to_vec());
        entry.append(&delegator.to_vec());
        entry.append(head);
        cursors.append_raw(&entry.out(), 1);
    }

    let mut stale = RlpStream::new_list(graph.stale_validator_heads.len());
    for validator in &graph.stale_validator_heads {
        stale.append(&validator.to_vec());
    }

    let mut stream = RlpStream::new_list(7);
    stream.append(&SCHEMA_VERSION);
    stream.append_raw(&nodes.out(), 1);
    stream.append_raw(&heads.out(), 1);
    stream.append_raw(&cursors.out(), 1);
    stream.append_raw(&stale.out(), 1);
    stream.append(&graph.history_complete);
    stream.append(&graph.current_block);
    Ok(stream.out().to_vec())
}

/// Decodes one canonical, seven-field reward-graph RLP payload.
/// Trailing bytes, non-list tables, unsorted/duplicate rows, noncanonical
/// integers, undercounted references, and unexpected dangling references fail.
pub fn decode_dpos_reward_graph(encoded: &[u8]) -> Result<DposRewardGraph, DposRewardGraphError> {
    let raw = Rlp::new(encoded);
    let payload = raw
        .payload_info()
        .map_err(decoder_error("top-level payload"))?;
    if !raw.is_list() || payload.header_len + payload.value_len != encoded.len() {
        return Err(DposRewardGraphError::InvalidRlp(
            "reward-graph must be one canonical top-level list".to_string(),
        ));
    }
    let item_count = raw
        .item_count()
        .map_err(decoder_error("top-level item count"))?;
    if item_count != 7 {
        return Err(DposRewardGraphError::InvalidRlp(
            "reward-graph requires 7 fields".to_string(),
        ));
    }

    let version: u8 = raw.val_at(0).map_err(decoder_error("schema version"))?;
    if version != SCHEMA_VERSION {
        return Err(DposRewardGraphError::UnsupportedSchema(version));
    }
    for (index, field) in [
        "nodes",
        "validator_heads",
        "delegation_cursors",
        "stale_heads",
    ]
    .into_iter()
    .enumerate()
    {
        if !raw.at(index + 1).map_err(decoder_error(field))?.is_list() {
            return Err(DposRewardGraphError::InvalidRlp(format!(
                "{field} must be an RLP list"
            )));
        }
    }

    let mut graph = DposRewardGraph::new();
    graph.history_complete = raw.val_at(5).map_err(decoder_error("history_complete"))?;
    graph.current_block = raw.val_at(6).map_err(decoder_error("current_block"))?;

    let node_list = raw.at(1).map_err(decoder_error("nodes"))?;
    let mut previous_node = None;
    for item in node_list.iter() {
        if item
            .item_count()
            .map_err(decoder_error("node.item_count"))?
            != 4
        {
            return Err(DposRewardGraphError::InvalidRlp(
                "node item must be [validator, block, reward_per_stake, count]".to_string(),
            ));
        }

        let validator = decode_address(
            item.at(0)
                .map_err(decoder_error("node.validator"))?
                .data()
                .map_err(decoder_error("node.validator"))?,
            "node.validator",
        )?;
        let block = decode_u64_vec(
            item.at(1)
                .map_err(decoder_error("node.block"))?
                .data()
                .map_err(decoder_error("node.block"))?,
            "node.block",
        )?;
        let reward_per_stake = decode_node_reward(
            item.at(2)
                .map_err(decoder_error("node.reward_per_stake"))?
                .data()
                .map_err(decoder_error("node.reward_per_stake"))?,
            "node.reward_per_stake",
        )?;
        let count = decode_count(
            item.at(3)
                .map_err(decoder_error("node.count"))?
                .data()
                .map_err(decoder_error("node.count"))?,
            "node.count",
        )?;
        let key = NodeKey { validator, block };
        if previous_node.is_some_and(|previous| previous > key) {
            return Err(DposRewardGraphError::InvalidRlp(
                "reward nodes must be strictly sorted".to_string(),
            ));
        }
        previous_node = Some(key);
        if graph
            .nodes
            .insert(
                key,
                Node {
                    reward_per_stake,
                    count,
                },
            )
            .is_some()
        {
            return Err(DposRewardGraphError::DuplicateNode { validator, block });
        }
    }

    let validator_heads = raw.at(2).map_err(decoder_error("validator_heads"))?;
    let mut previous_head = None;
    for item in validator_heads.iter() {
        if item
            .item_count()
            .map_err(decoder_error("validator_head.item_count"))?
            != 2
        {
            return Err(DposRewardGraphError::InvalidRlp(
                "validator head item must be [validator, head]".to_string(),
            ));
        }
        let validator = decode_address(
            item.at(0)
                .map_err(decoder_error("validator_head.validator"))?
                .data()
                .map_err(decoder_error("validator_head.validator"))?,
            "validator_head.validator",
        )?;
        let block = decode_u64_vec(
            item.at(1)
                .map_err(decoder_error("validator_head.block"))?
                .data()
                .map_err(decoder_error("validator_head.block"))?,
            "validator_head.block",
        )?;
        if previous_head.is_some_and(|previous| previous > validator) {
            return Err(DposRewardGraphError::InvalidRlp(
                "validator heads must be strictly sorted".to_string(),
            ));
        }
        previous_head = Some(validator);
        if graph.validator_heads.insert(validator, block).is_some() {
            return Err(DposRewardGraphError::DuplicateHead { validator });
        }
    }

    let delegation_cursors = raw.at(3).map_err(decoder_error("delegation_cursors"))?;
    let mut previous_cursor = None;
    for item in delegation_cursors.iter() {
        if item
            .item_count()
            .map_err(decoder_error("delegation_cursor.item_count"))?
            != 3
        {
            return Err(DposRewardGraphError::InvalidRlp(
                "delegation cursor item must be [validator, delegator, block]".to_string(),
            ));
        }
        let validator = decode_address(
            item.at(0)
                .map_err(decoder_error("delegation_cursor.validator"))?
                .data()
                .map_err(decoder_error("delegation_cursor.validator"))?,
            "delegation_cursor.validator",
        )?;
        let delegator = decode_address(
            item.at(1)
                .map_err(decoder_error("delegation_cursor.delegator"))?
                .data()
                .map_err(decoder_error("delegation_cursor.delegator"))?,
            "delegation_cursor.delegator",
        )?;
        let block = decode_u64_vec(
            item.at(2)
                .map_err(decoder_error("delegation_cursor.block"))?
                .data()
                .map_err(decoder_error("delegation_cursor.block"))?,
            "delegation_cursor.block",
        )?;
        let cursor_key = (validator, delegator);
        if previous_cursor.is_some_and(|previous| previous > cursor_key) {
            return Err(DposRewardGraphError::InvalidRlp(
                "delegation cursors must be strictly sorted".to_string(),
            ));
        }
        previous_cursor = Some(cursor_key);
        if graph.delegation_cursors.insert(cursor_key, block).is_some() {
            return Err(DposRewardGraphError::DuplicateCursor {
                validator,
                delegator,
            });
        }
    }

    let stale_heads = raw.at(4).map_err(decoder_error("stale_heads"))?;
    let mut previous_stale = None;
    for item in stale_heads.iter() {
        let validator_bytes = item.data().map_err(decoder_error("stale.head"))?;
        if validator_bytes.len() != 20 {
            return Err(DposRewardGraphError::InvalidAddress("stale.head"));
        }
        let validator = decode_address(validator_bytes, "stale.head")?;
        if previous_stale.is_some_and(|previous| previous > validator) {
            return Err(DposRewardGraphError::InvalidRlp(
                "stale heads must be strictly sorted".to_string(),
            ));
        }
        previous_stale = Some(validator);
        if !graph.stale_validator_heads.insert(validator) {
            return Err(DposRewardGraphError::DuplicateStaleHead { validator });
        }
    }

    graph.validate_count_contract()?;
    Ok(graph)
}

fn decoder_error(context: &'static str) -> impl FnOnce(DecoderError) -> DposRewardGraphError {
    move |err| DposRewardGraphError::InvalidRlp(format!("{context}: {err}"))
}
