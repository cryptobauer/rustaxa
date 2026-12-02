use super::*;
use chrono::NaiveDate;
use rustaxa_config::{HostLogChannel, HostLogSink, StartupVersion, resolve_process_arguments};
use std::thread;
use std::time::Instant;

fn file_sink(path: &Path) -> HostLogSink {
    HostLogSink {
        file: true,
        format: "%Channel% %SeverityStr% %ShortNodeId% %Message%".into(),
        file_name: path.to_str().unwrap().into(),
        max_size: u64::MAX,
        rotation_size: u64::MAX,
        time_based_rotation: "0,0,0".into(),
    }
}

fn settings(path: &Path, file: HostLogSink) -> HostLogging {
    HostLogging {
        log_path: path.to_str().unwrap().into(),
        profiles: vec![HostLogProfile {
            name: "standard".into(),
            verbosity: LogLevel::Error as i8,
            channels: vec![HostLogChannel {
                name: "HTTP".into(),
                verbosity: LogLevel::Debug as i8,
            }],
            sinks: vec![file],
        }],
    }
}

fn record<'a>(time: NaiveDateTime, channel: &'a str, message: &'a &'a str) -> Record<'a> {
    Record {
        level: LogLevel::Debug,
        channel,
        message,
        node: "abcdef0123456789abcdef0123456789abcdef01",
        short_node: "abcdef01…",
        time,
        line: 1,
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

#[test]
fn filters_by_channel_then_rotates_on_size_and_daily_time() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let mut file = file_sink(&path.join("node_%5N.log"));
    file.format = "%Message%".into();
    file.rotation_size = 8;
    let today = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
    let first = today.and_hms_opt(23, 59, 57).unwrap();
    let last = today.succ_opt().unwrap().and_hms_opt(0, 0, 0).unwrap();
    let mut active = Active::open(&settings(path, file), first).unwrap();

    active.write(&record(first, "OTHER", &"filtered")).unwrap();
    active.write(&record(first, "HTTP", &"one")).unwrap();
    active.write(&record(first, "HTTP", &"two")).unwrap();
    active.write(&record(first, "HTTP", &"three")).unwrap();
    active.write(&record(last, "HTTP", &"four")).unwrap();
    active.finish(&HashSet::new()).unwrap();
    assert_eq!(read(&path.join("node_00000.log")), "one\ntwo\n");
    assert_eq!(read(&path.join("node_00001.log")), "three\n");
    assert_eq!(read(&path.join("node_00002.log")), "four\n");
}

#[test]
fn archives_nested_file_and_prunes_only_matching_closed_files() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let log = path.join("sub/node.log");
    let mut file = file_sink(&log);
    file.rotation_size = 4;
    file.max_size = 10;
    file.format = "%Message%".into();
    let unrelated = path.join("operator.txt");
    fs::write(&unrelated, b"Keep this file").unwrap();
    let now = Local::now().naive_local();
    let mut active = Active::open(&settings(path, file), now).unwrap();

    active.write(&record(now, "HTTP", &"one")).unwrap();
    active.write(&record(now, "HTTP", &"two")).unwrap();
    active.write(&record(now, "HTTP", &"three")).unwrap();
    assert_eq!(read(&log), "three\n");
    assert_eq!(read(&path.join("node.log")), "one\n");
    assert_eq!(read(&path.join("node.log00000")), "two\n");
    fs::File::open(path.join("node.log"))
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
    active.finish(&HashSet::new()).unwrap();
    assert_eq!(read(&path.join("node.log00001")), "three\n");
    assert!(!path.join("node.log").exists());
    assert_eq!(read(&path.join("node.log00000")), "two\n");
    assert_eq!(read(&unrelated), "Keep this file");
}

fn reload_config(log_level: &str, file_name: &str) -> String {
    format!(
        r#"
[[logging.configurations]]
name = "standard"
on = true
verbosity = "ERROR"
channels = [{{ name = "HTTP", verbosity = "{log_level}" }}]

[[logging.configurations.outputs]]
type = "file"
file_name = "{file_name}"
format = "%Channel% %SeverityStr% %ShortNodeId% %Message%"
rotation_size = 100000
max_size = 1000000
time_based_rotation = "0,0,0"
"#
    )
}

#[test]
fn watcher_keeps_the_old_sink_and_retries_a_failed_replacement() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let config = root.join("config.toml");
    let data = root.join("data");
    let invoke = |command: &str| {
        let mut args = [
            format!("--command={command}"),
            format!("--config={}", config.display()),
            format!("--genesis={}", root.join("genesis.json").display()),
            format!("--wallet={}", root.join("wallet.json").display()),
            format!("--data-dir={}", data.display()),
            format!("--node-secret={}", "55".repeat(32)),
        ]
        .map(String::into_bytes);
        resolve_process_arguments(
            &mut args,
            "{}",
            4,
            StartupVersion {
                schema_major: 1,
                schema_minor: 2,
                major: 1,
                minor: 14,
                patch: 1,
                network: 6,
            },
        )
        .unwrap()
    };

    assert!(invoke("config").is_none());
    let config_header = read(&config)
        .split("[[logging.configurations]]")
        .next()
        .unwrap()
        .to_owned();
    fs::write(
        &config,
        format!("{config_header}{}", reload_config("ERROR", "first.log")),
    )
    .unwrap();
    let mut startup = invoke("node").unwrap();
    let reload = startup.take_logging_reload().unwrap();
    let mut logging = Logging::start(&startup.host_settings().logging, reload, [0x55; 20]).unwrap();
    let writer = logging.writer();
    let first = data.join("logs/first.log");
    let blocked = data.join("logs/blocked");
    let next = blocked.join("next.log");

    writer.write(LogLevel::Debug, "HTTP", "filtered").unwrap();
    writer.write(LogLevel::Error, "HTTP", "first").unwrap();
    assert_eq!(read(&first), "HTTP ERROR 55555555… first\n");

    fs::write(&config, "[logging").unwrap();
    thread::sleep(RELOAD_INTERVAL + Duration::from_millis(100));
    writer
        .write(LogLevel::Error, "HTTP", "invalid TOML")
        .unwrap();
    assert!(read(&first).contains("invalid TOML"));

    fs::write(&blocked, b"Prevent the sink directory from opening").unwrap();
    fs::write(&config, reload_config("DEBUG", "blocked/next.log")).unwrap();
    thread::sleep(RELOAD_INTERVAL + Duration::from_millis(100));
    writer.write(LogLevel::Debug, "HTTP", "filtered").unwrap();
    writer
        .write(LogLevel::Error, "HTTP", "failed replacement")
        .unwrap();
    assert!(read(&first).contains("failed replacement"));
    assert!(!read(&first).contains("filtered"));

    fs::remove_file(&blocked).unwrap();
    let deadline = Instant::now() + 3 * RELOAD_INTERVAL;
    loop {
        writer.write(LogLevel::Debug, "HTTP", "reloaded").unwrap();
        if next.is_file() && read(&next).contains("HTTP DEBUG 55555555… reloaded\n") {
            break;
        }
        assert!(Instant::now() < deadline, "logging reload timed out");
        thread::sleep(Duration::from_millis(20));
    }
    logging.write(LogLevel::Error, "HTTP", "last").unwrap();
    logging.shutdown().unwrap();
    logging.shutdown().unwrap();
    writer
        .write(LogLevel::Error, "HTTP", "after shutdown")
        .unwrap();
    let archived = read(&data.join("logs/next.log"));
    assert!(archived.contains("HTTP ERROR 55555555… last\n"));
    assert!(!archived.contains("after shutdown"));
}

#[test]
fn renders_reference_fields_arguments_and_escapes() {
    let time = NaiveDate::from_ymd_opt(2026, 4, 1)
        .unwrap()
        .and_hms_micro_opt(2, 3, 4, 5)
        .unwrap();
    let mut rendered = Vec::new();
    Format::parse(
        r#"\x1b\040%TimeStamp(format="%Y", other=1)% %Absent%\%%Channel% %Severity% %_%"#,
    )
    .unwrap()
    .write(&record(time, "HTTP", &"message"), &mut rendered)
    .unwrap();
    assert_eq!(
        &rendered,
        b"\x1b 2026-04-01 02:03:04.000005 %HTTP 3 message"
    );
    for invalid in ["open %Message", "%Message(format=)%", "%%", "escape \\"] {
        assert!(Format::parse(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn profiles_with_the_same_file_share_rotation_state() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let log = path.join("node_%5N.log");
    let mut first = file_sink(&log);
    first.format = "First %Message%".into();
    let mut second = file_sink(&log);
    second.format = "Second %Message%".into();
    second.rotation_size = 12;
    let mut settings = settings(path, first);
    settings.profiles.push(HostLogProfile {
        name: "second".into(),
        verbosity: LogLevel::Trace as i8,
        channels: Vec::new(),
        sinks: vec![second],
    });
    let now = Local::now().naive_local();
    let mut active = Active::open(&settings, now).unwrap();
    active.write(&record(now, "HTTP", &"message")).unwrap();
    active.finish(&HashSet::new()).unwrap();
    assert_eq!(read(&path.join("node_00000.log")), "First message\n");
    assert_eq!(read(&path.join("node_00001.log")), "Second message\n");
}
