use super::*;
use rustaxa_config::HostLogSink;

#[test]
fn diagnostic_time_uses_utc_and_truncates_to_microseconds() {
    let timestamp = "2026-01-01T23:59:59.123456999-05:00".parse().unwrap();
    assert_eq!(
        diagnostic_timestamp(timestamp),
        "2026-01-02T04:59:59.123456Z"
    );
    assert_eq!(
        diagnostic_timestamp(Timestamp::UNIX_EPOCH),
        "1970-01-01T00:00:00.000000Z"
    );
}

#[test]
fn sink_failure_and_recovery_follow_the_same_destination() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let sink = |file_name: &str, rotation_size| HostLogSink {
        file: true,
        format: LogFormat::Compact,
        file_name: path.join(file_name).to_str().unwrap().into(),
        max_size: u64::MAX,
        rotation_size,
        time_based_rotation: "0,0,0".into(),
    };
    let settings = HostLogging {
        log_path: path.to_str().unwrap().into(),
        profiles: vec![HostLogProfile {
            name: "standard".into(),
            verbosity: LogLevel::Info,
            channels: Vec::new(),
            sinks: vec![sink("rotating_%5N.log", 4), sink("stable.log", u64::MAX)],
        }],
    };
    let (_, mut output) = Outputs::open(&settings, None).unwrap();
    let write = |output: &mut Outputs, bytes: &[u8]| {
        output.write(
            Record {
                destinations: vec![0, 1],
                bytes: bytes.to_vec(),
            },
            Zoned::now().datetime(),
            &Default::default(),
        );
    };
    write(&mut output, b"one\n");
    let blocked = path.join("rotating_00001.log");
    fs::create_dir(&blocked).unwrap();
    write(&mut output, b"two\n");
    write(&mut output, b"three\n");
    assert!(output.sinks[0].failed);
    assert!(!output.sinks[1].failed);
    assert_eq!(
        fs::read(path.join("stable.log")).unwrap(),
        b"one\ntwo\nthree\n"
    );

    let (_, mut reloaded) = Outputs::open(&settings, Some(&output)).unwrap();
    reloaded.activate(&mut output);
    assert!(reloaded.sinks[0].failed);
    fs::remove_dir(blocked).unwrap();
    write(&mut reloaded, b"four\n");
    assert!(!reloaded.sinks[0].failed);
    assert_eq!(
        fs::read(path.join("rotating_00001.log")).unwrap(),
        b"four\n"
    );
    fs::create_dir(path.join("rotating_00002.log")).unwrap();
    write(&mut reloaded, b"five\n");
    assert!(reloaded.sinks[0].failed);
    assert!(!reloaded.sinks[1].failed);
}

fn collision_settings(path: &Path, files: &[(&str, LogFormat)]) -> HostLogging {
    HostLogging {
        log_path: path.to_str().unwrap().into(),
        profiles: vec![HostLogProfile {
            name: "standard".into(),
            verbosity: LogLevel::Info,
            channels: Vec::new(),
            sinks: files
                .iter()
                .map(|(name, format)| HostLogSink {
                    file: true,
                    format: *format,
                    file_name: path.join(name).to_str().unwrap().into(),
                    max_size: 1,
                    rotation_size: 4,
                    time_based_rotation: "0,0,0".into(),
                })
                .collect(),
        }],
    }
}

#[test]
fn startup_and_reload_reject_different_patterns_with_one_active_path() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let rotating = ("shared_%5N.log", LogFormat::Json);
    let literal = ("shared_00000.log", LogFormat::Compact);
    let settings = collision_settings(path, &[rotating, literal]);
    let error = Outputs::open(&settings, None).err().unwrap();
    assert!(
        error
            .to_string()
            .contains("Use a different file_name pattern")
    );

    let (_, active) = Outputs::open(&collision_settings(path, &[rotating]), None).unwrap();
    let error = Outputs::open(&collision_settings(path, &[literal]), Some(&active))
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("Use a different file_name pattern")
    );
    assert_eq!(
        active.paths(),
        HashSet::from([path.join("shared_00000.log").canonicalize().unwrap()])
    );
}

#[test]
fn rotation_preserves_the_current_file_when_the_next_path_is_occupied() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let (_, mut outputs) = Outputs::open(
        &collision_settings(
            path,
            &[
                ("shared_%5N.log", LogFormat::Json),
                ("shared_00001.log", LogFormat::Compact),
            ],
        ),
        None,
    )
    .unwrap();
    let now = Zoned::now().datetime();
    let write = |outputs: &mut Outputs, destination, bytes: &[u8]| {
        outputs.write(
            Record {
                destinations: vec![destination],
                bytes: bytes.to_vec(),
            },
            now,
            &HashSet::new(),
        );
    };
    write(&mut outputs, 0, b"old JSON record\n");
    write(&mut outputs, 1, b"compact record\n");
    write(&mut outputs, 0, b"new JSON record\n");
    assert!(outputs.sinks[0].failed);
    assert!(!outputs.sinks[1].failed);
    assert_eq!(
        fs::read(path.join("shared_00000.log")).unwrap(),
        b"old JSON record\n"
    );
    assert_eq!(
        fs::read(path.join("shared_00001.log")).unwrap(),
        b"compact record\n"
    );
}

#[test]
fn archive_pruning_preserves_open_replacement_files() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let (_, mut old) = Outputs::open(
        &collision_settings(path, &[("shared_%5N.log", LogFormat::Json)]),
        None,
    )
    .unwrap();
    let replacement_file = path.join("shared_00004.log");
    fs::write(&replacement_file, b"replacement records\n").unwrap();
    let (_, replacement) = Outputs::open(
        &collision_settings(path, &[("shared_00004.log", LogFormat::Compact)]),
        Some(&old),
    )
    .unwrap();
    let reserved = replacement.paths();
    let now = Zoned::now().datetime();
    for bytes in [b"first\n", b"other\n"] {
        old.write(
            Record {
                destinations: vec![0],
                bytes: bytes.to_vec(),
            },
            now,
            &reserved,
        );
    }
    assert!(path.join("shared_00001.log").is_file(), "rotation must run");
    assert_eq!(
        fs::read(replacement_file).unwrap(),
        b"replacement records\n"
    );
}
