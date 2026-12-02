use super::*;
use std::fs;
use std::time::{Duration, UNIX_EPOCH};

const DOCUMENT: &str = r#"
[[logging.configurations]]
name = "standard"
on = false
verbosity = "WARNING"
channels = [{ name = "OLD" }, { name = "HTTP", verbosity = "SILENT" }]
outputs = [{ type = "file", format = "%Message%", file_name = "node.log", rotation_size = 10, max_size = 100, time_based_rotation = "0,0,0" }]

[[logging.configurations]]
name = "secondary"
on = true
verbosity = "INFO"
channels = [{ name = "ONLY" }]
"#;

#[test]
fn reload_rejects_fifo() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config.toml");
    let path = CString::new(config.as_os_str().as_bytes()).unwrap();
    // SAFETY: path is NUL-terminated and remains valid during the call.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let mut watch = LoggingReload {
        config,
        data: directory.path().to_owned(),
        modified: UNIX_EPOCH,
        pending: None,
        overrides: LoggingOverrides::default(),
    };
    assert_eq!(
        watch.poll_logging().err().unwrap().to_string(),
        "logging configuration must be a regular file"
    );
}

#[test]
fn reload_applies_cli_to_the_first_profile_and_preserves_active_sinks_on_error() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("node.toml");
    let mut overrides = LoggingOverrides::default();
    overrides
        .parse_option("--log-configurations", &["standard"])
        .unwrap();
    overrides
        .parse_option("--log-channels-append", &["HTTP:DEBUG", "NEW:TRACE"])
        .unwrap();
    let mut watch = LoggingReload {
        config: config.clone(),
        data: dir.path().into(),
        overrides,
        modified: UNIX_EPOCH,
        pending: None,
    };
    assert!(watch.poll_logging().is_err());
    fs::write(&config, "[").unwrap();
    assert!(watch.poll_logging().is_err());
    fs::write(&config, DOCUMENT).unwrap();
    let result = watch.poll_logging().unwrap().unwrap();
    assert_eq!(result.profiles.len(), 2);
    let first = &result.profiles[0];
    let channels = first
        .channels
        .iter()
        .map(|v| (v.name.as_str(), v.verbosity))
        .collect::<Vec<_>>();
    assert_eq!(channels, [("OLD", 1), ("HTTP", 3), ("NEW", 4)]);
    assert_eq!(
        PathBuf::from(&first.sinks[0].file_name),
        dir.path().join("logs/node.log")
    );
    assert_eq!(result.profiles[1].channels[0].name, "ONLY");
    assert!(watch.poll_logging().unwrap().is_some());
    watch.accept_logging();
    assert!(watch.poll_logging().unwrap().is_none());
    let updated = format!("[logging]\nlog_path = 'relative'\n{DOCUMENT}");
    fs::write(&config, updated).unwrap();
    fs::File::open(&config)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(4))
        .unwrap();
    let result = watch.poll_logging().unwrap().unwrap();
    assert_eq!(result.profiles[0].sinks[0].file_name, "relative/node.log");
}

#[test]
fn malformed_file_settings_fail_before_selecting_sinks() {
    #[derive(Deserialize)]
    struct Document {
        logging: LoggingSettings,
    }
    let check = |input: &str| {
        validate_logging(&toml_edit::de::from_str::<Document>(input).unwrap().logging)
    };
    for name in ["", ".", "..", "/", "logs/", "logs/.", "node\\u0000.log"] {
        assert!(
            check(&DOCUMENT.replace("node.log", name)).is_err(),
            "{name}"
        );
    }
    for time in [
        "",
        "12,0",
        "0,0,0,0",
        "24,0,0",
        "0,60,0",
        "0,0,60",
        "12,minute,0",
        "-1,0,0",
    ] {
        assert!(check(&DOCUMENT.replace("0,0,0", time)).is_err(), "{time}");
    }
    assert!(check(&format!("[logging]\nlog_path = ''\n{DOCUMENT}")).is_err());
    assert!(check(&DOCUMENT.replace("0,0,0", "23,59,59")).is_ok());
}

#[test]
fn explicit_edits_keep_comments_and_preserve_unselected_profiles() {
    #[derive(Deserialize)]
    struct Document {
        logging: LoggingSettings,
    }
    let input = DOCUMENT.replace("on = false", "on = false # switch");
    let settings: Document = toml_edit::de::from_str(&input).unwrap();
    let mut document: toml_edit::DocumentMut = input.parse().unwrap();
    let mut options = LoggingOverrides::default();
    options.persist(&mut document, &settings.logging).unwrap();
    assert_eq!(document.to_string(), input);
    options
        .parse_option("--log-configurations", &["standard"])
        .unwrap();
    options
        .parse_option("--log-channels-append", &["HTTP:DEBUG", "RPC:TRACE"])
        .unwrap();
    options.persist(&mut document, &settings.logging).unwrap();
    let saved = document.to_string();
    assert!(saved.contains("on = true # switch"));
    assert!(
        saved
            .contains("channels = [{ name = \"OLD\" }, { name = \"HTTP\", verbosity = \"DEBUG\" }")
    );
    assert!(saved.contains("channels = [{ name = \"ONLY\" }]"));
    let reparsed: Document = toml_edit::de::from_str(&saved).unwrap();
    let channels = &reparsed.logging.configurations[0].channels;
    assert_eq!(channels.len(), 3);
    assert_eq!(channels[2].name, "RPC");
    let mut replacement = LoggingOverrides::default();
    replacement
        .parse_option("--log-channels", &["NEW:WARNING"])
        .unwrap();
    replacement
        .persist(&mut document, &settings.logging)
        .unwrap();
    let saved = document.to_string();
    let reparsed: Document = toml_edit::de::from_str(&saved).unwrap();
    assert_eq!(reparsed.logging.configurations[0].channels.len(), 1);
    assert_eq!(reparsed.logging.configurations[0].channels[0].name, "NEW");
    assert_eq!(reparsed.logging.configurations[1].channels[0].name, "ONLY");
}

#[test]
fn live_channels_match_the_saved_profile_after_restart() {
    #[derive(Deserialize)]
    struct Document {
        logging: LoggingSettings,
    }
    let input = DOCUMENT.replace(
            r#"channels = [{ name = "OLD" }, { name = "HTTP", verbosity = "SILENT" }]"#,
            r#"channels = [{ name = "HTTP" }, { name = "OLD" }, { name = "HTTP", verbosity = "SILENT" }]"#,
        );
    for (flag, expected) in [
        (
            "--log-channels-append",
            vec![("HTTP", 4), ("OLD", 1), ("HTTP", 4), ("NEW", 2)],
        ),
        ("--log-channels", vec![("HTTP", 4), ("NEW", 2)]),
    ] {
        let mut overrides = LoggingOverrides::default();
        overrides
            .parse_option("--log-configurations", &["standard"])
            .unwrap();
        overrides
            .parse_option(flag, &["HTTP:DEBUG", "NEW:INFO", "HTTP:TRACE"])
            .unwrap();
        let settings: Document = toml_edit::de::from_str(&input).unwrap();
        let mut document = input.parse().unwrap();
        overrides.persist(&mut document, &settings.logging).unwrap();

        let mut reload = LoggingReload {
            config: PathBuf::new(),
            data: PathBuf::new(),
            overrides,
            modified: UNIX_EPOCH,
            pending: None,
        };
        let live = reload.project(settings.logging).unwrap();
        reload.overrides = LoggingOverrides::default();
        let saved: Document = toml_edit::de::from_str(&document.to_string()).unwrap();
        let restarted = reload.project(saved.logging).unwrap();
        for logging in [live, restarted] {
            let channels: Vec<_> = logging.profiles[0]
                .channels
                .iter()
                .map(|channel| (channel.name.as_str(), channel.verbosity))
                .collect();
            assert_eq!(channels, expected, "{flag}");
        }
    }
}

#[test]
fn replace_installs_supplied_channels_and_rejects_conflicts() {
    let mut options = LoggingOverrides::default();
    options
        .parse_option("--log-channels", &["NEW:SILENT"])
        .unwrap();
    assert!(
        options
            .parse_option("--log-channels-append", &["OLD:INFO"])
            .is_err()
    );
    let mut settings: LoggingSettings = toml_edit::de::from_str(
        "[[configurations]]\nname='default'\non=true\nverbosity='INFO'\nchannels=[{name='OLD'}]",
    )
    .unwrap();
    options.apply(&mut settings).unwrap();
    let channels = &settings.configurations[0].channels;
    assert_eq!(channels.len(), 1);
    assert_eq!(channels[0].name, "NEW");
    assert_eq!(channels[0].verbosity.unwrap() as i8, -1);
    for bad in ["", ":INFO", "HTTP", "HTTP:WRONG"] {
        assert!(
            LoggingOverrides::default()
                .parse_option("--log-channels", &[bad])
                .is_err()
        );
    }
}
