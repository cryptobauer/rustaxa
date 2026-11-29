use super::*;

#[test]
fn rejected_process_invocation_clears_attached_and_separate_key_bytes() {
    let mut args = [
        b"--unexpected".to_vec(),
        b"--node-secret".to_vec(),
        vec![b'a'; 64],
        [b"--vrf-secret=".as_slice(), &vec![b'b'; 128]].concat(),
        b"--wallet".to_vec(),
        b"wallet.json".to_vec(),
    ];
    let mut process_args: Vec<_> = args
        .iter_mut()
        .map(|bytes| ProcessArgument { bytes })
        .collect();
    let version = StartupVersion {
        schema_major: 1,
        schema_minor: 2,
        major: 1,
        minor: 14,
        patch: 1,
        network: 6,
    };
    let error = resolve_process_node(&mut process_args, "data", 32, version)
        .err()
        .unwrap();
    assert_eq!(
        error.to_string(),
        "unsupported option for the qualified TOML node start"
    );
    assert!(args[2].iter().all(|byte| *byte == 0));
    assert!(
        args[3][b"--vrf-secret=".len()..]
            .iter()
            .all(|byte| *byte == 0)
    );
    assert_eq!(args[5], b"wallet.json");
}
