use super::*;

use std::{
    net::{Ipv4Addr, Ipv6Addr},
    thread,
};

const CHAIN_ID: u32 = 841;

fn secret(index: u8) -> SecretKey {
    let mut bytes = [0; 32];
    bytes[31] = index;
    SecretKey::from_byte_array(&bytes).unwrap()
}

fn config(tcp_port: u16) -> DiscoveryConfig {
    DiscoveryConfig {
        bind_addr: SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0),
        advertised_endpoint: DiscoveryEndpoint {
            address: Ipv4Addr::UNSPECIFIED.into(),
            udp_port: 0,
            tcp_port,
        },
        chain_id: CHAIN_ID,
        allow_local_discovery: true,
        max_peers: 16,
        boot_peers: Vec::new(),
        trusted_peers: Vec::new(),
    }
}

fn peer(discovery: &Discovery) -> DiscoveryPeer {
    DiscoveryPeer {
        node: discovery.node_id(),
        endpoint: discovery.advertised_endpoint(),
    }
}

fn run_until(discoveries: &mut [&mut Discovery], predicate: impl Fn(&[&mut Discovery]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        for discovery in &mut *discoveries {
            discovery.poll().unwrap();
        }
        if predicate(discoveries) {
            return;
        }
        assert!(Instant::now() < deadline, "discovery timed out");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn codec_round_trips_signed_packet_types_and_addresses() {
    let key = secret(1);
    let ipv4 = DiscoveryEndpoint {
        address: Ipv4Addr::new(192, 0, 2, 1).into(),
        udp_port: 30303,
        tcp_port: 10001,
    };
    let ipv6 = DiscoveryEndpoint {
        address: Ipv6Addr::LOCALHOST.into(),
        ..ipv4
    };
    let unsigned = [
        Payload::Ping {
            version: PROTOCOL_VERSION,
            chain_id: CHAIN_ID,
            source: ipv4,
            destination: ipv6,
            expires: 1_800_000_000,
            sequence: Some(42),
        },
        Payload::Pong {
            destination: ipv6,
            echo: B256::repeat_byte(7),
            expires: 1_800_000_000,
            sequence: None,
        },
        Payload::FindNode {
            target: node_id(&secret(2)),
            expires: 1_800_000_000,
        },
        Payload::Neighbours {
            peers: vec![DiscoveryPeer {
                node: node_id(&secret(3)),
                endpoint: ipv4,
            }],
            expires: 1_800_000_000,
        },
    ];
    for message in unsigned {
        let (mut encoded, hash) = codec::encode(&message, &key);
        assert_eq!(
            codec::decode(&encoded),
            Some(Packet {
                sender: node_id(&key),
                hash,
                message,
            })
        );
        encoded[33] ^= 1;
        assert!(codec::decode(&encoded).is_none());
    }
}

#[test]
fn configured_peer_retries_a_lost_probe_before_the_wire_expiry() {
    let mut seed = Discovery::bind(config(31001), secret(1)).unwrap();
    let seed_id = seed.node_id();
    let mut observer_config = config(31002);
    observer_config.boot_peers = vec![peer(&seed)];
    let mut observer = Discovery::bind(observer_config, secret(2)).unwrap();

    let start = Instant::now();
    let unix = unix_time().unwrap();
    observer.maintain(start, unix).unwrap();
    let first = observer.records[&seed_id].probe.as_ref().unwrap();
    assert_eq!(first.expires, start + CONFIGURED_PROBE_TIMEOUT);
    let old_hash = first.hash.unwrap();

    let retry = start + CONFIGURED_PROBE_TIMEOUT;
    observer
        .maintain(retry, unix + CONFIGURED_PROBE_TIMEOUT.as_secs() as u32)
        .unwrap();
    let current = observer.records[&seed_id].probe.as_ref().unwrap();
    assert_ne!(current.hash, Some(old_hash));
    assert!(retry < start + REQUEST_TTL);
    assert!(observer.peers().next().is_none());

    run_until(&mut [&mut observer, &mut seed], |nodes| {
        nodes[0].peers().any(|peer| peer.node == seed_id)
    });
}

#[test]
fn signed_ping_moves_an_unproven_cached_route_without_waiting_for_expiry() {
    let mut validator = Discovery::bind(config(31001), secret(1)).unwrap();
    let mut settings = config(31002);
    settings.boot_peers = vec![peer(&validator)];
    let mut observer = Discovery::bind(settings, secret(2)).unwrap();
    let observer_id = observer.node_id();
    let stale_socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let stale = Route::from(DiscoveryEndpoint {
        udp_port: stale_socket.local_addr().unwrap().port(),
        ..observer.advertised_endpoint()
    });

    assert!(validator.register_candidate(observer_id, stale, false));
    validator
        .maintain(Instant::now(), unix_time().unwrap())
        .unwrap();
    let first_probe = validator.records[&observer_id].probe.as_ref().unwrap().hash;
    assert!(first_probe.is_some());
    assert!(validator.peers().next().is_none());

    observer.poll().unwrap();
    validator.poll().unwrap();
    assert_eq!(
        validator.records[&observer_id].candidate.observed,
        observer.local_addr()
    );
    assert!(validator.peers().next().is_none());

    run_until(&mut [&mut validator, &mut observer], |nodes| {
        nodes[0].peers().any(|peer| peer.node == observer_id)
    });
}

#[test]
fn configured_peers_bond_and_preserve_advertised_ports_and_identity() {
    let boot_key = secret(1);
    let mut boot_config = config(31001);
    boot_config.advertised_endpoint.udp_port = 32001;
    let mut boot = Discovery::bind(boot_config, boot_key).unwrap();
    let boot_identity = boot.node_id();
    let mut validator_config = config(31002);
    validator_config.boot_peers = vec![peer(&boot)];
    validator_config.trusted_peers = vec![DiscoveryPeer {
        node: boot_identity,
        endpoint: DiscoveryEndpoint {
            udp_port: boot.local_addr().port(),
            ..boot.advertised_endpoint()
        },
    }];
    validator_config.max_peers = 1;
    let mut validator = Discovery::bind(validator_config, secret(2)).unwrap();

    run_until(&mut [&mut boot, &mut validator], |nodes| {
        nodes.iter().all(|owner| owner.peers().count() == 1)
    });
    assert_eq!(boot.peers().collect::<Vec<_>>(), [peer(&validator)]);
    assert_eq!(validator.peers().collect::<Vec<_>>(), [peer(&boot)]);
    assert!(validator.is_trusted(boot_identity));
    assert_ne!(
        boot.local_addr().port(),
        boot.advertised_endpoint().udp_port
    );

    let previous_addr = boot.local_addr();
    drop(boot);
    let mut restart_config = config(31001);
    restart_config.bind_addr = previous_addr;
    let restart = Discovery::bind(restart_config, boot_key).unwrap();
    assert_eq!(restart.node_id(), boot_identity);
    assert_eq!(restart.local_addr(), previous_addr);
}

#[test]
fn neighbours_are_probed_and_learned_after_findnode() {
    let mut boot = Discovery::bind(config(31001), secret(1)).unwrap();
    let mut first_config = config(31002);
    first_config.boot_peers.push(peer(&boot));
    let mut first = Discovery::bind(first_config, secret(2)).unwrap();
    let mut second_config = config(31003);
    second_config.boot_peers.push(peer(&boot));
    let mut second = Discovery::bind(second_config, secret(3)).unwrap();

    run_until(&mut [&mut boot, &mut first, &mut second], |nodes| {
        nodes[0].peers().count() == 2
            && nodes[1].peers().count() == 1
            && nodes[2].peers().count() == 1
    });
    first.lookup_at = Instant::now();
    run_until(&mut [&mut boot, &mut first, &mut second], |nodes| {
        nodes.iter().all(|owner| owner.peers().count() == 2)
    });
    assert!(first.peers().any(|candidate| candidate == peer(&second)));
}

#[test]
fn wrong_chain_and_over_capacity_peers_do_not_bond() {
    let mut boot_config = config(31001);
    boot_config.max_peers = 1;
    let mut boot = Discovery::bind(boot_config, secret(1)).unwrap();
    let mut wrong_chain = config(31002);
    wrong_chain.chain_id += 1;
    wrong_chain.boot_peers = vec![peer(&boot)];
    let mut wrong_chain = Discovery::bind(wrong_chain, secret(2)).unwrap();
    let mut first_config = config(31003);
    first_config.boot_peers = vec![peer(&boot)];
    let mut first = Discovery::bind(first_config, secret(3)).unwrap();
    let mut excess_config = config(31004);
    excess_config.boot_peers = vec![peer(&boot)];
    let mut excess = Discovery::bind(excess_config, secret(4)).unwrap();

    wrong_chain.poll().unwrap();
    boot.poll().unwrap();
    wrong_chain.poll().unwrap();
    assert!(boot.records.is_empty());
    assert!(wrong_chain.peers().next().is_none());
    run_until(&mut [&mut boot, &mut first], |nodes| {
        nodes.iter().all(|discovery| discovery.peers().count() == 1)
    });
    excess.poll().unwrap();
    boot.poll().unwrap();
    excess.poll().unwrap();
    assert_eq!(boot.peers().collect::<Vec<_>>(), [peer(&first)]);
    assert_eq!(boot.records.len(), 1);
    assert!(excess.peers().next().is_none());
}

#[test]
fn pong_must_match_signer_source_and_challenge() {
    let boot_key = secret(1);
    let boot_socket = UdpSocket::bind(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0)).unwrap();
    boot_socket
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let mut config = config(31002);
    config.boot_peers = vec![DiscoveryPeer {
        node: node_id(&boot_key),
        endpoint: DiscoveryEndpoint {
            address: boot_socket.local_addr().unwrap().ip(),
            udp_port: boot_socket.local_addr().unwrap().port(),
            tcp_port: 31001,
        },
    }];
    let mut validator = Discovery::bind(config, secret(2)).unwrap();
    validator.poll().unwrap();

    let mut buffer = [0; MAX_PACKET_SIZE];
    let (size, _) = boot_socket.recv_from(&mut buffer).unwrap();
    let ping = codec::decode(&buffer[..size]).unwrap();
    let other_socket = UdpSocket::bind(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0)).unwrap();
    for (socket, key, echo, valid) in [
        (&boot_socket, secret(3), ping.hash, false),
        (&other_socket, boot_key, ping.hash, false),
        (&boot_socket, boot_key, B256::ZERO, false),
        (&boot_socket, boot_key, ping.hash, true),
    ] {
        let (packet, _) = codec::encode(
            &Payload::Pong {
                destination: validator.advertised_endpoint(),
                echo,
                expires: expiration(unix_time().unwrap()),
                sequence: None,
            },
            &key,
        );
        socket.send_to(&packet, validator.local_addr()).unwrap();
        validator.poll().unwrap();
        assert_eq!(validator.peers().next().is_some(), valid);
    }

    let Payload::Ping { destination, .. } = ping.message else {
        panic!("expected a ping");
    };
    let (wrong_chain, _) = codec::encode(
        &Payload::Ping {
            version: PROTOCOL_VERSION,
            chain_id: CHAIN_ID + 1,
            source: destination,
            destination: validator.advertised_endpoint(),
            expires: expiration(unix_time().unwrap()),
            sequence: None,
        },
        &boot_key,
    );
    boot_socket
        .send_to(&wrong_chain, validator.local_addr())
        .unwrap();
    validator.poll().unwrap();
    assert!(validator.peers().next().is_none());
}

#[test]
fn neighbour_batches_fit_the_signed_datagram_and_preserve_peer_order() {
    let key = secret(1);
    for (ipv6_count, first_batch_len) in [(0, 13), (12, 13), (16, 12)] {
        let peers: Vec<_> = (2..18)
            .map(|index| DiscoveryPeer {
                node: node_id(&secret(index)),
                endpoint: DiscoveryEndpoint {
                    address: if index - 2 < ipv6_count {
                        Ipv6Addr::LOCALHOST.into()
                    } else {
                        Ipv4Addr::LOCALHOST.into()
                    },
                    udp_port: u16::MAX,
                    tcp_port: u16::MAX,
                },
            })
            .collect();
        let batches: Vec<_> = codec::neighbour_batches(&peers).collect();
        assert_eq!(batches[0].len(), first_batch_len);
        let mut decoded = Vec::new();
        for batch in batches {
            let (bytes, _) = codec::encode(
                &Payload::Neighbours {
                    peers: batch.to_vec(),
                    expires: u32::MAX,
                },
                &key,
            );
            assert!(bytes.len() <= MAX_PACKET_SIZE);
            let Payload::Neighbours { peers, .. } = codec::decode(&bytes).unwrap().message else {
                panic!("expected neighbours");
            };
            decoded.extend(peers);
        }
        assert_eq!(decoded, peers);
    }
}
