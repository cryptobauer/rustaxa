use super::*;
use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::{Offset, TimeZone};
use rustaxa_config::{
    HostLogChannel, HostLogProfile, HostLogSink, LogFormat, LogLevel, StartupVersion,
    resolve_process_arguments,
};
use std::thread;
use std::time::Instant;
use std::{fs, path::Path};

fn file_sink(path: &Path) -> HostLogSink {
    HostLogSink {
        file: true,
        format: LogFormat::Json,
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
            verbosity: LogLevel::Error,
            channels: vec![HostLogChannel {
                name: "rustaxa::rpc".into(),
                verbosity: LogLevel::Debug,
            }],
            sinks: vec![file],
        }],
    }
}

fn write_at(outputs: &mut Outputs, now: DateTime, message: &str) {
    outputs.write(
        Record {
            destinations: vec![0],
            bytes: format!("{message}\n").into_bytes(),
        },
        now,
        &Default::default(),
    );
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

#[test]
fn rotates_on_size_and_daily_time() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let mut file = file_sink(&path.join("node_%5N.log"));
    file.rotation_size = 8;
    let today = Zoned::now().date();
    let first = today.at(23, 59, 57, 0);
    let last = today.tomorrow().unwrap().at(0, 0, 0, 0);
    let (_, mut outputs) = Outputs::open(&settings(path, file), None).unwrap();

    write_at(&mut outputs, first, "one");
    write_at(&mut outputs, first, "two");
    write_at(&mut outputs, first, "three");
    write_at(&mut outputs, last, "four");
    outputs.finish(&Default::default()).unwrap();
    assert_eq!(read(&path.join("node_00000.log")), "one\ntwo\n");
    assert_eq!(read(&path.join("node_00001.log")), "three\n");
    assert_eq!(read(&path.join("node_00002.log")), "four\n");
}

#[test]
fn rotates_at_the_first_record_after_a_dst_gap_and_once_during_a_fold() {
    let zone = TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
    for (rotation_time, instants) in [
        (
            "2,30,0",
            [
                "2026-03-08T06:59:59Z",
                "2026-03-08T07:00:00Z",
                "2026-03-08T07:30:00Z",
                "2026-03-08T08:00:00Z",
            ],
        ),
        (
            "1,30,0",
            [
                "2026-11-01T05:29:59Z",
                "2026-11-01T05:30:00Z",
                "2026-11-01T06:00:00Z",
                "2026-11-01T06:30:00Z",
            ],
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        let mut settings = file_sink(&path.join("node_%5N.log"));
        settings.time_based_rotation = rotation_time.into();
        let mut retention = file::Retention::new(path.to_owned());
        let mut sink = file::FileSink::prepare(&settings, &mut retention).unwrap();
        let times = instants.map(|instant| {
            instant
                .parse::<Timestamp>()
                .unwrap()
                .to_zoned(zone.clone())
                .datetime()
        });
        sink.start(&retention, times[0], |_| false).unwrap();
        for (now, line) in times
            .into_iter()
            .zip(["first\n", "second\n", "third\n", "fourth\n"])
        {
            sink.write(&retention, now, line.as_bytes(), |_| false)
                .unwrap();
        }
        assert_eq!(read(&path.join("node_00000.log")), "first\n");
        assert_eq!(
            read(&path.join("node_00001.log")),
            "second\nthird\nfourth\n"
        );
        assert!(!path.join("node_00002.log").exists());
    }
}

#[test]
fn filename_uses_local_time_and_six_fractional_digits() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let settings = file_sink(&path.join("node_%Y-%y-%m-%d_%H%M%S_%f_%%_%5N.log"));
    let mut retention = file::Retention::new(path.to_owned());
    let mut sink = file::FileSink::prepare(&settings, &mut retention).unwrap();
    let now = "2026-01-01T04:59:59.000001999Z"
        .parse::<Timestamp>()
        .unwrap()
        .to_zoned(Offset::constant(-5).to_time_zone())
        .datetime();
    sink.start(&retention, now, |_| false).unwrap();
    assert!(
        path.join("node_2025-25-12-31_235959_000001_%_00000.log")
            .is_file()
    );
}

#[test]
fn restart_rotates_an_old_active_file_and_prunes_an_older_archive() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let archived = path.join("node_00004.log");
    let active = path.join("node_00005.log");
    let next = path.join("node_00006.log");
    for (file, message) in [(&archived, "one\n"), (&active, "two\n")] {
        fs::write(file, message).unwrap();
        fs::File::open(file)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
    }
    let mut file = file_sink(&path.join("node_%5N.log"));
    file.max_size = 4;
    let (_, mut outputs) = Outputs::open(&settings(path, file), None).unwrap();
    write_at(&mut outputs, Zoned::now().datetime(), "three");
    assert!(!archived.exists());
    assert_eq!(read(&active), "two\n");
    assert_eq!(read(&next), "three\n");
}

#[test]
fn archives_nested_file_and_prunes_only_matching_closed_files() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let log = path.join("sub/node.log");
    let mut file = file_sink(&log);
    file.rotation_size = 4;
    file.max_size = 10;
    let unrelated = path.join("operator.txt");
    fs::write(&unrelated, b"Keep this file").unwrap();
    let now = Zoned::now().datetime();
    let (_, mut outputs) = Outputs::open(&settings(path, file), None).unwrap();

    write_at(&mut outputs, now, "one");
    write_at(&mut outputs, now, "two");
    write_at(&mut outputs, now, "three");
    assert_eq!(read(&log), "three\n");
    assert_eq!(read(&path.join("node.log")), "one\n");
    assert_eq!(read(&path.join("node.log00000")), "two\n");
    fs::File::open(path.join("node.log"))
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
    outputs.finish(&Default::default()).unwrap();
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
channels = [{{ name = "rustaxa::rpc", verbosity = "{log_level}" }}]

[[logging.configurations.outputs]]
type = "file"
file_name = "{file_name}"
format = "json"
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
    let mut logging = Logging::start(&startup.host_settings().logging, reload).unwrap();
    let first = data.join("logs/first.log");
    let blocked = data.join("logs/blocked");
    let next = blocked.join("next.log");

    let request_errors = |message| {
        tracing::error!(
            target: "rustaxa::rpc", event = "test_error", message = %message
        )
    };
    let debug = |message| {
        tracing::debug!(
            target: "rustaxa::rpc", event = "test_debug", period = 4_u64, elapsed_ms = 1_u64, %message
        )
    };

    debug("filtered");
    request_errors("first");
    wait_for_message(&first, "first");

    fs::write(&config, "[logging").unwrap();
    thread::sleep(RELOAD_INTERVAL + Duration::from_millis(100));
    request_errors("invalid TOML");
    wait_for_message(&first, "invalid TOML");

    fs::write(&blocked, b"Prevent the sink directory from opening").unwrap();
    fs::write(&config, reload_config("DEBUG", "blocked/next.log")).unwrap();
    thread::sleep(RELOAD_INTERVAL + Duration::from_millis(100));
    debug("filtered");
    request_errors("failed replacement");
    wait_for_message(&first, "failed replacement");
    assert!(!read(&first).contains("filtered"));

    fs::remove_file(&blocked).unwrap();
    let deadline = Instant::now() + 3 * RELOAD_INTERVAL;
    while !next.is_file() || !read(&next).contains("reloaded") {
        debug("reloaded");
        assert!(Instant::now() < deadline, "logging reload timed out");
        thread::sleep(Duration::from_millis(20));
    }
    request_errors("last");
    logging.shutdown().unwrap();
    logging.shutdown().unwrap();
    request_errors("after shutdown");
    let archived = read(&data.join("logs/next.log"));
    assert!(archived.contains("last"));
    assert!(!archived.contains("after shutdown"));
}

fn wait_for_message(path: &Path, message: &str) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !read(path).contains(message) {
        assert!(Instant::now() < deadline, "missing message {message}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn emits_compact_and_json_and_filters_by_target_and_level() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let json = path.join("json.log");
    let compact = path.join("compact.log");
    let mut settings = settings(path, file_sink(&json));
    let profile = &mut settings.profiles[0];
    let mut second_file = file_sink(&compact);
    second_file.format = LogFormat::Compact;
    profile.sinks.push(second_file);
    profile.channels.push(HostLogChannel {
        name: "rustaxa".into(),
        verbosity: LogLevel::Info,
    });
    let (routes, mut outputs) = Outputs::open(&settings, None).unwrap();
    let (router, receiver) = Router::new(routes, outputs.stderr_format(), 4);
    tracing::subscriber::with_default(subscriber(&router), || {
        tracing::info!(target: "dependency", event = "filtered");
        tracing::debug!(target: "rustaxa::rpc_metrics", event = "filtered");
        tracing::debug!(target: "rustaxa::rpc", event = "request_completed",
            period = 7_u64, elapsed_ms = 20_u64, "Request completed");
    });
    for record in receiver.try_iter() {
        outputs.write(record, Zoned::now().datetime(), &Default::default());
    }
    let text = read(&compact);
    assert_eq!(text.lines().count(), 1);
    assert!(text.contains("DEBUG rustaxa::rpc"));
    assert!(text.contains("event=\"request_completed\""));
    assert!(text.contains("period=7"));
    let event: serde_json::Value = serde_json::from_str(&read(&json)).unwrap();
    assert!(event["timestamp"].as_str().unwrap().ends_with('Z'));
    assert_eq!(event["level"], "DEBUG");
    assert_eq!(event["target"], "rustaxa::rpc");
    assert_eq!(event["fields"]["event"], "request_completed");
    assert_eq!(event["fields"]["period"], 7);
    assert_eq!(event["fields"]["elapsed_ms"], 20);
}

#[test]
fn shared_file_writes_once_and_uses_the_lowest_rotation_size() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let log = path.join("node_%5N.log");
    let mut first = file_sink(&log);
    first.rotation_size = 20;
    let mut second = file_sink(&log);
    second.rotation_size = 8;
    let mut settings = settings(path, first);
    settings.profiles.push(HostLogProfile {
        name: "second".into(),
        verbosity: LogLevel::Trace,
        channels: Vec::new(),
        sinks: vec![second],
    });
    let (routes, mut outputs) = Outputs::open(&settings, None).unwrap();
    let (router, receiver) = Router::new(routes, outputs.stderr_format(), 1);
    let drop_counter = router.drop_counter();
    let mut reported_drops = 0;
    tracing::subscriber::with_default(subscriber(&router), || {
        tracing::error!(target: "rustaxa::rpc", "First record");
        tracing::error!(target: "rustaxa::rpc", "Dropped record");
        let first_record = receiver.try_recv().unwrap();
        assert_eq!(first_record.destinations, [0]);
        assert_eq!(newly_dropped(&drop_counter, &mut reported_drops), 1);
        assert_eq!(newly_dropped(&drop_counter, &mut reported_drops), 0);
        assert_eq!(drop_counter.load(Ordering::Relaxed), 1);
        outputs.write(first_record, Zoned::now().datetime(), &Default::default());
        tracing::error!(target: "rustaxa::rpc", "Second record");
        tracing::error!(target: "rustaxa::rpc", "Second dropped record");
        assert_eq!(newly_dropped(&drop_counter, &mut reported_drops), 1);
        assert_eq!(drop_counter.load(Ordering::Relaxed), 2);
    });
    outputs.write(
        receiver.try_recv().unwrap(),
        Zoned::now().datetime(),
        &Default::default(),
    );
    outputs.finish(&Default::default()).unwrap();
    assert!(read(&path.join("node_00000.log")).contains("First record"));
    assert!(read(&path.join("node_00001.log")).contains("Second record"));
}

#[test]
fn reload_keeps_the_route_that_admitted_an_in_flight_event() {
    use std::cell::RefCell;
    use std::fmt;

    struct DuringFormat<F>(F);

    impl<F: Fn()> fmt::Display for DuringFormat<F> {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            (self.0)();
            formatter.write_str("Before reload")
        }
    }

    for next_format in [LogFormat::Compact, LogFormat::Json] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        let first_file = path.join("first.log");
        let mut first = file_sink(&first_file);
        first.format = LogFormat::Compact;
        let second_file = path.join("second.log");
        let mut second = file_sink(&second_file);
        second.format = next_format;
        let (first_routes, mut first_outputs) =
            Outputs::open(&settings(path, first), None).unwrap();
        let (next_routes, mut second_outputs) =
            Outputs::open(&settings(path, second), None).unwrap();
        let (router, receiver) = Router::new(first_routes, LogFormat::Compact, 4);
        let next_routes = RefCell::new(Some(next_routes));
        let next_receiver = RefCell::new(None);
        let switch = DuringFormat(|| {
            let current = next_routes.take();
            if let Some(routes) = current {
                next_receiver.replace(router.replace(routes, LogFormat::Compact));
            }
        });

        tracing::subscriber::with_default(subscriber(&router), || {
            let _span =
                tracing::debug_span!(target: "rustaxa::rpc", "request", period = 4_u64).entered();
            tracing::info!(target: "rustaxa::rpc", event = "before", message = %switch);
            tracing::info!(target: "rustaxa::rpc", event = "after", "After reload");
        });

        let now = Zoned::now().datetime();
        first_outputs.write(receiver.try_recv().unwrap(), now, &Default::default());
        assert_eq!(
            receiver.try_recv().err(),
            Some(mpsc::TryRecvError::Disconnected)
        );
        let next = next_receiver.into_inner().unwrap();
        second_outputs.write(next.try_recv().unwrap(), now, &Default::default());
        assert_eq!(next.try_recv().err(), Some(mpsc::TryRecvError::Empty));

        let old = read(&first_file);
        assert_eq!(old.lines().count(), 1);
        assert!(old.contains("Before reload"));
        let new = read(&second_file);
        assert_eq!(new.lines().count(), 1);
        assert!(new.contains("After reload"));
        if next_format == LogFormat::Json {
            let record: serde_json::Value = serde_json::from_str(&new).unwrap();
            assert_eq!(record["fields"]["event"], "after");
            assert_eq!(record["span"]["period"], 4);
        }
    }
}
