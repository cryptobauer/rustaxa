use super::*;

#[test]
fn taraxa_period_preserves_legacy_json_and_number_conversions() {
    for (value, expected) in [
        (json!("10"), 10),
        (json!("  +10 "), 16),
        (json!("0x4tail"), 4),
        (json!("-1"), u64::MAX),
        (json!(1), 1),
        (json!(1.0), 1),
        (json!(false), 0xfa),
    ] {
        assert_eq!(period(&value).unwrap(), expected);
    }
    for (value, suffix) in [
        (Value::Null, "recognised"),
        (json!(""), "recognised"),
        (json!("latest"), "recognised"),
        (json!("18446744073709551616"), "recognised"),
        (json!({}), "Type is not convertible to string"),
    ] {
        assert!(
            matches!(period(&value), Err(Error::Procedure { code: -32602, message, data: Value::Null }) if message.ends_with(suffix))
        );
    }
}

#[test]
fn taraxa_dag_hash_matches_fixed_hash_length_and_nibble_rules() {
    assert_eq!(dag_hash("0x0").unwrap(), [0; 32]);
    assert_eq!(dag_hash("ab").unwrap(), [0; 32]);
    assert_eq!(dag_hash(&"be".repeat(32)).unwrap(), [0xbe; 32]);
    let odd_hash = dag_hash(&format!("0x1{}", "23".repeat(31))).unwrap();
    assert_eq!(odd_hash[0], 1);
    assert_eq!(odd_hash[1..], [0x23; 31]);
    assert!(dag_hash("0X01").is_err());
    assert!(dag_hash("invalid").is_err());
}

#[test]
fn taraxa_non_finalized_dag_block_uses_negative_period() {
    let view = rustaxa_consensus::DagBlockView {
        has_vdf: true,
        vdf_sol1: vec![0x00, 0xab],
        vdf_sol2: vec![0xff],
        vdf_difficulty: 5,
        ..Default::default()
    };
    let block = dag_block_json(&view);
    assert_eq!(block["period"], "-0x1");
    assert_eq!(block["tips"], json!([]));
    assert_eq!(block["transactions"], json!([]));
    assert_eq!(
        block["vdf"],
        json!({"proof": "0x", "sol1": "0x00ab", "sol2": "0xff", "difficulty": "0x5"})
    );
}

#[test]
fn active_sync_reports_finalized_and_syncing_periods() {
    let status = rustaxa_consensus::ConsensusLiveStatus {
        period: 11,
        round: 1,
        step: 2,
        finalized_chain_size: 10,
        syncing_period: 14,
        sync_queue_size: 4,
    };
    assert_eq!(
        sync_json(status),
        json!({"startingBlock": "0xa", "currentBlock": "0xa", "highestBlock": "0xe"})
    );
}

#[test]
fn pillar_period_obeys_ficus_start_and_interval() {
    assert!(!is_pillar_period(0, 0, 5));
    assert!(is_pillar_period(5, 0, 5));
    assert!(!is_pillar_period(4, 5, 2));
    assert!(!is_pillar_period(5, 5, 2));
    assert!(is_pillar_period(6, 5, 2));
    assert!(!is_pillar_period(10, u64::MAX, 0));
}

#[test]
fn full_dag_payload_uses_legacy_transaction_fields() {
    let hash = "1a9a1275306fbfd894b0829137ea0b39d5291420754ca0190276865de4f68a69";
    let r = "d24cc36497d34f397bf35601155bee6ab2de8f4c438e502d5f356bd77e9f58d9";
    let s = "270b6a3fad2e81d5d13f664736ef85d52f3da78e59550774c44bfdc87e79f6ff";
    let rlp = hex::decode(format!(
        "f86509843b9aca0182520894111111111111111111111111111111111111111101808206baa0{r}a0{s}"
    ))
    .unwrap();
    let view = rustaxa_consensus::TransactionView {
        found: true,
        hash: dag_hash(hash).unwrap(),
        source: rustaxa_consensus::STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR,
        location_found: true,
        block_hash_found: true,
        block_number: 4,
        transaction_rlp: rlp,
        ..Default::default()
    };
    assert_eq!(
        format_transaction_payload(&view).unwrap(),
        json!({
            "hash": format!("0x{hash}"),
            "from": "0xe1fae9b4fab2f5726677ecfa912d96b0b683e6a9",
            "nonce": "0x9",
            "value": "0x1",
            "gasPrice": "0x3b9aca01",
            "gas": "0x5208",
            "sig": format!("0x{r}{s}01"),
            "input": "0x",
            "chainId": "0x34b",
            "r": format!("0x{r}"),
            "s": format!("0x{s}"),
            "v": "0x1",
            "to": "0x1111111111111111111111111111111111111111",
        })
    );
}
