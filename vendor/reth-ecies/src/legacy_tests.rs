use crate::{
    algorithm::{ECIES, LEGACY_ACK_LEN, LEGACY_AUTH_LEN},
    peer_id::pk2id,
};
use alloy_primitives::bytes::BytesMut;
use secp256k1::{PublicKey, SECP256K1, SecretKey};

#[test]
fn legacy_handshake_preserves_bidirectional_frame_data() {
    let server_key = SecretKey::from_byte_array(&[1; 32]).unwrap();
    let client_key = SecretKey::from_byte_array(&[2; 32]).unwrap();
    let server_id = pk2id(&PublicKey::from_secret_key(SECP256K1, &server_key));
    let client_id = pk2id(&PublicKey::from_secret_key(SECP256K1, &client_key));
    let mut server = ECIES::new_server(server_key).unwrap();
    let mut client = ECIES::new_client(client_key, server_id).unwrap();

    let mut auth = BytesMut::from(&b"prefix"[..]);
    client.write_legacy_auth(&mut auth);
    assert_eq!(auth.len() - 6, LEGACY_AUTH_LEN);
    assert!(server.read_legacy_auth(&mut auth[6..]).is_ok());
    assert_eq!(server.remote_id(), client_id);

    let mut ack = BytesMut::new();
    server.write_legacy_ack(&mut ack);
    assert_eq!(ack.len(), LEGACY_ACK_LEN);
    assert!(client.read_legacy_ack(&mut ack).is_ok());

    exchange(&mut server, &mut client, [0xc1, 0x80], b"hello");
    exchange(&mut client, &mut server, [0xc1, 0x80], b"hello");
    exchange(&mut server, &mut client, [0xc1, 0x01], b"first payload");
    exchange(&mut client, &mut server, [0xc1, 0x02], b"second payload");
}

fn exchange(sender: &mut ECIES, receiver: &mut ECIES, rlp: [u8; 2], payload: &[u8]) {
    let mut metadata = [0; 13];
    metadata[..2].copy_from_slice(&rlp);

    let mut wire = BytesMut::new();
    assert!(
        sender
            .write_header_with_data(&mut wire, 0x100_0000, metadata)
            .is_err()
    );
    assert!(wire.is_empty());
    sender
        .write_header_with_data(&mut wire, payload.len(), metadata)
        .unwrap();
    sender.write_body(&mut wire, payload);

    let body_len = receiver
        .read_header(&mut wire[..ECIES::header_len()])
        .unwrap();
    assert_eq!(body_len, payload.len());
    assert_eq!(wire[3..16], metadata);
    assert_eq!(wire.len() - ECIES::header_len(), receiver.body_len());

    let body = receiver
        .read_body(&mut wire[ECIES::header_len()..])
        .unwrap();
    assert_eq!(body, payload);
}
