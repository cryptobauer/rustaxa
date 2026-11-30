use super::*;
use k256::ecdsa::SigningKey;

fn address_from_signing_key(signing_key: &SigningKey) -> H160 {
    let public_key = signing_key.verifying_key().to_encoded_point(false);
    let public_key_hash = keccak256(&public_key.as_bytes()[1..]);
    H160::from_slice(&public_key_hash.as_bytes()[12..])
}

fn signed_legacy_transaction_rlp(
    signing_key: &SigningKey,
    nonce: u64,
    gas: u64,
    data: Vec<u8>,
    chain_id: u64,
) -> Vec<u8> {
    let mut signature_stream = RlpStream::new_list(9);
    signature_stream.append(&U256::from(nonce));
    signature_stream.append(&U256::from(2u64));
    signature_stream.append(&gas);
    signature_stream.append(&H160::from([0x44u8; 20]));
    signature_stream.append(&U256::from(3u64));
    signature_stream.append(&data);
    signature_stream.append(&U256::from(chain_id));
    signature_stream.append(&U256::zero());
    signature_stream.append(&U256::zero());
    let message_hash = keccak256(&signature_stream.out());
    let (signature, recovery_id) = signing_key
        .sign_prehash_recoverable(message_hash.as_bytes())
        .expect("test transaction should sign");
    let signature = signature.to_bytes();
    let r = U256::from_big_endian(&signature[..32]);
    let s = U256::from_big_endian(&signature[32..]);
    let v = U256::from(chain_id * 2 + 35 + u64::from(recovery_id.to_byte()));

    let mut stream = RlpStream::new_list(9);
    stream.append(&U256::from(nonce));
    stream.append(&U256::from(2u64));
    stream.append(&gas);
    stream.append(&H160::from([0x44u8; 20]));
    stream.append(&U256::from(3u64));
    stream.append(&data);
    stream.append(&v);
    stream.append(&r);
    stream.append(&s);
    stream.out().to_vec()
}

fn system_transaction_rlp(nonce: u64) -> Vec<u8> {
    let mut stream = RlpStream::new_list(9);
    stream.append(&U256::from(nonce));
    stream.append(&U256::zero());
    stream.append(&0u64);
    stream.append(&H160::zero());
    stream.append(&U256::zero());
    stream.append(&Vec::<u8>::new());
    stream.append(&U256::from(1u64));
    stream.append(&U256::zero());
    stream.append(&U256::zero());
    stream.out().to_vec()
}

#[test]
fn legacy_transaction_envelope_recovers_sender_and_fields() {
    let signing_key = SigningKey::from_slice(&[0x31u8; 32]).unwrap();
    let sender = address_from_signing_key(&signing_key);
    let rlp = signed_legacy_transaction_rlp(&signing_key, 7, 21_100, vec![0, 1], 2999);

    let envelope = LegacyTransactionEnvelope::decode(&rlp).unwrap();

    assert_eq!(envelope.hash, keccak256(&rlp));
    assert_eq!(envelope.sender, Some(sender));
    assert!(envelope.signature_valid);
    assert_eq!(envelope.nonce, U256::from(7u64));
    assert_eq!(envelope.gas_price, U256::from(2u64));
    assert_eq!(envelope.gas, 21_100);
    assert_eq!(envelope.receiver, Some(H160::from([0x44u8; 20])));
    assert_eq!(envelope.value, U256::from(3u64));
    assert_eq!(envelope.data, vec![0, 1]);
    assert_eq!(envelope.chain_id, 2999);
    assert_eq!(envelope.cost().unwrap(), U256::from(42_203u64));
    assert!(envelope.intrinsic_gas_covered);
}

#[test]
fn legacy_transaction_envelope_reports_intrinsic_gas_failure() {
    let signing_key = SigningKey::from_slice(&[0x32u8; 32]).unwrap();
    let rlp = signed_legacy_transaction_rlp(&signing_key, 1, 21_000, vec![1], 2999);
    let envelope = LegacyTransactionEnvelope::decode(&rlp).unwrap();

    assert!(!envelope.intrinsic_gas_covered);
    assert_eq!(intrinsic_gas(&[1], false).unwrap(), 21_068);
}

#[test]
fn legacy_transaction_envelope_handles_unsigned_chain_id_shape() {
    let mut stream = RlpStream::new_list(9);
    stream.append(&U256::from(1u64));
    stream.append(&U256::zero());
    stream.append(&21_000u64);
    stream.append(&H160::from([0x44u8; 20]));
    stream.append(&U256::zero());
    stream.append(&Vec::<u8>::new());
    stream.append(&U256::from(2999u64));
    stream.append(&U256::zero());
    stream.append(&U256::zero());
    let envelope = LegacyTransactionEnvelope::decode(&stream.out()).unwrap();

    assert_eq!(envelope.chain_id, 2999);
    assert_eq!(envelope.sender, None);
    assert!(!envelope.signature_valid);
}

#[test]
fn legacy_transaction_envelope_accepts_zero_padded_signature_scalars() {
    let mut stream = RlpStream::new_list(9);
    stream.append(&U256::from(1u64));
    stream.append(&U256::zero());
    stream.append(&21_000u64);
    stream.append(&H160::from([0x44u8; 20]));
    stream.append(&U256::zero());
    stream.append(&Vec::<u8>::new());
    stream.append(&U256::from(2999u64));
    stream.append(&vec![0u8; 32]);
    stream.append(&vec![0u8; 32]);
    let envelope = LegacyTransactionEnvelope::decode(&stream.out()).unwrap();

    assert_eq!(envelope.chain_id, 2999);
    assert_eq!(envelope.sender, None);
    assert!(!envelope.signature_valid);
}

#[test]
fn legacy_transaction_envelope_decodes_system_sender() {
    let envelope = LegacyTransactionEnvelope::decode_system(&system_transaction_rlp(3)).unwrap();

    assert_eq!(envelope.sender, Some(H160::from(TARAXA_SYSTEM_ACCOUNT)));
    assert_eq!(envelope.nonce, U256::from(3u64));
    assert!(envelope.signature_valid);
}

#[test]
fn legacy_system_transaction_encoder_matches_cpp_unsigned_shape() {
    let receiver = H160::from([0x77u8; 20]);
    let data = vec![0x13, 0x37, 0xaa, 0xbb];
    let rlp = encode_legacy_system_transaction(&LegacySystemTransactionInput {
        nonce: U256::from(4u64),
        value: U256::zero(),
        gas_price: U256::zero(),
        gas: 1_000_000,
        data: data.clone(),
        receiver: Some(receiver),
        chain_id: 0,
    });
    let envelope = LegacyTransactionEnvelope::decode_system(&rlp).unwrap();

    assert_eq!(envelope.sender, Some(H160::from(TARAXA_SYSTEM_ACCOUNT)));
    assert_eq!(envelope.nonce, U256::from(4u64));
    assert_eq!(envelope.gas_price, U256::zero());
    assert_eq!(envelope.gas, 1_000_000);
    assert_eq!(envelope.receiver, Some(receiver));
    assert_eq!(envelope.value, U256::zero());
    assert_eq!(envelope.data, data);
    assert_eq!(envelope.chain_id, 0);
    assert!(envelope.signature_valid);
}

#[test]
fn legacy_transaction_envelope_rejects_bad_receiver_shape() {
    let mut stream = RlpStream::new_list(9);
    stream.append(&U256::zero());
    stream.append(&U256::zero());
    stream.append(&21_000u64);
    stream.append(&vec![1u8, 2u8]);
    stream.append(&U256::zero());
    stream.append(&Vec::<u8>::new());
    stream.append(&U256::from(27u64));
    stream.append(&U256::one());
    stream.append(&U256::one());

    assert!(
        LegacyTransactionEnvelope::decode(&stream.out())
            .unwrap_err()
            .to_string()
            .contains("receiver")
    );
}

#[test]
fn signs_the_legacy_coin_transaction_from_the_rpc_fixture() {
    let signer = LegacyTransactionSigner::new(&[0x55; 32]).unwrap();
    let input = LegacyTransactionInput {
        nonce: 12.into(),
        value: 1.into(),
        gas_price: 1_000_000_001.into(),
        gas: 21_000,
        data: Vec::new(),
        receiver: Some(H160([0x11; 20])),
        chain_id: 843,
    };
    let signed = signer.sign(&input).unwrap();
    assert_eq!(
        signed
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>(),
        concat!(
            "f8650c843b9aca0182520894111111111111111111111111111111111111111101808206ba",
            "a0c95ae9c96c6e15aeedbeb15be6e69b84334452b6cc9e26af3ff2cef06a6924f9",
            "a057d82c159461e9f8ff765444c87449c5a918be325d2dc3a1b9213bc591dce664"
        )
    );
    let transaction = LegacyTransactionEnvelope::decode(&signed).unwrap();
    assert_eq!(transaction.sender, Some(signer.address()));
    assert_eq!(transaction.chain_id, input.chain_id);
    assert_eq!(transaction.nonce, input.nonce);
}
