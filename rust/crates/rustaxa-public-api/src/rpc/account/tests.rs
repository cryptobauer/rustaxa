use serde_json::json;

use super::parameters::{address, block_argument, block_number, slot};
use super::{hex_data, Error, EMPTY_STORAGE_ROOT};

#[test]
fn account_block_tags_keep_legacy_number_parsing() {
    for tag in ["latest", "pending", "safe", "finalized"] {
        assert_eq!(block_number(tag).unwrap(), None);
    }
    for (tag, expected) in [
        ("earliest", 0),
        ("0x", 0),
        ("0x0", 0),
        ("0X4", 4),
        ("010", 10),
        ("2zzz", 2),
        ("  +0x4tail", 4),
        ("-1", u64::MAX),
    ] {
        assert_eq!(block_number(tag).unwrap(), Some(expected), "{tag}");
    }
    for tag in ["", "LATEST", "0x10000000000000000"] {
        assert!(matches!(block_number(tag), Err(Error::Internal(message)) if message == "stoull"));
    }
}

#[test]
fn account_block_objects_use_number_before_hash() {
    let hash = format!("0xff{}", "11".repeat(32));
    let find_hash = |hash| {
        assert_eq!(hash, [0x11; 32]);
        Ok(Some(2))
    };

    assert_eq!(
        block_argument(&json!({"blockHash": hash}), find_hash).unwrap(),
        Some(2)
    );
    assert_eq!(
        block_argument(&json!({"blockNumber": [], "blockHash": hash}), find_hash).unwrap(),
        Some(2)
    );
    assert_eq!(
        block_argument(&json!({"blockNumber": 4, "blockHash": hash}), |_| {
            panic!("blockNumber takes priority")
        })
        .unwrap(),
        Some(4)
    );
    assert!(matches!(
        block_argument(&json!({"blockHash": hash}), |_| Ok(None)),
        Err(Error::Internal(message)) if message == "Resource not found"
    ));
    assert!(matches!(
        block_argument(&json!({}), |_| unreachable!()),
        Err(Error::Procedure { code: -32602, data, .. }) if data.is_null()
    ));
}

#[test]
fn account_address_and_slot_keep_legacy_hex_conversions() {
    assert_eq!(
        address(&format!("0x{}", "11".repeat(20))).unwrap(),
        [0x11; 20]
    );
    let short = address(&"1".repeat(39)).unwrap();
    assert_eq!(short[0], 0x01);
    assert_eq!(short[1..], [0x11; 19]);
    assert!(matches!(
        address(&format!("0X{}", "11".repeat(20))),
        Err(Error::Internal(message)) if message == "InvalidAddress"
    ));

    for (position, expected) in [("0x1", 1), ("010", 8), ("10", 10), ("0xgg", 0)] {
        let word = slot(position).unwrap();
        assert_eq!(word[..31], [0; 31]);
        assert_eq!(word[31], expected);
    }
    assert_eq!(
        slot(&format!("0x1{}", "ff".repeat(32))).unwrap(),
        [0xff; 32]
    );
    assert!(matches!(
        slot("08"),
        Err(Error::Internal(message)) if message == "Unexpected content found while parsing character string."
    ));
    assert_eq!(hex_data(&[0; 32]), format!("0x{}", "00".repeat(32)));
    assert_eq!(hex_data(&[]), "0x");
    assert_eq!(EMPTY_STORAGE_ROOT.len(), 66);
}

#[test]
fn account_block_real_parameters_keep_jsoncpp_digits() {
    for (json, expected) in [
        ("1.0", 1),
        ("1e-4", 0),
        ("1e-5", 1),
        ("4e-7", 3),
        ("4e20", 78),
    ] {
        let value = serde_json::from_str(json).unwrap();
        assert_eq!(
            block_argument(&value, |_| unreachable!()).unwrap(),
            Some(expected),
            "{json}"
        );
    }
}
