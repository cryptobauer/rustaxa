//! Apply transient CLI overrides to the first logging profile at start and reload.

use crate::host_startup::path_string;
use crate::model::{HostLogChannel, HostLogProfile, HostLogSink, HostLogging};
use crate::node_settings::{LogChannel, LogLevel, LogOutput, LoggingSettings, NodePaths};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::SystemTime;

#[derive(Default)]
pub(super) struct LoggingOverrides {
    profiles: Vec<String>,
    channels: Vec<LogChannel>,
    replace: bool,
}

impl LoggingOverrides {
    pub(super) fn parse_option(&mut self, flag: &str, values: &[&str]) -> Result<bool> {
        match flag {
            "--log-configurations" => {
                ensure!(self.profiles.is_empty(), "duplicate {flag}");
                ensure!(
                    !values.is_empty() && values.iter().all(|v| !v.is_empty()),
                    "{flag} requires a profile name"
                );
                self.profiles
                    .extend(values.iter().map(|name| (*name).to_owned()));
            }
            "--log-channels" | "--log-channels-append" => {
                ensure!(
                    self.channels.is_empty(),
                    "select only one log channel override"
                );
                ensure!(!values.is_empty(), "{flag} requires NAME:LEVEL");
                self.replace = flag == "--log-channels";
                for value in values {
                    let (name, level) = value
                        .split_once(':')
                        .context("expected log channel NAME:LEVEL")?;
                    ensure!(!name.is_empty(), "empty log channel name");
                    let level = LogLevel::deserialize(serde::de::value::StrDeserializer::<
                        serde::de::value::Error,
                    >::new(level))
                    .context("invalid channel verbosity")?;
                    self.channels.push(LogChannel {
                        name: name.to_owned(),
                        verbosity: Some(level),
                    });
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Enables selected profiles and writes channel overrides only in profile zero.
    /// Existing table layout and unrelated profile settings remain in the document.
    pub(super) fn persist(
        &self,
        document: &mut toml_edit::DocumentMut,
        settings: &LoggingSettings,
    ) -> Result<()> {
        use crate::toml_rows::{row_at, set_scalar, truncate};
        if self.profiles.is_empty() && self.channels.is_empty() {
            return Ok(());
        }
        for (index, profile) in settings.configurations.iter().enumerate() {
            if self.profiles.contains(&profile.name) {
                set_scalar(
                    &mut document["logging"]["configurations"][index]["on"],
                    true,
                );
            }
        }
        if self.channels.is_empty() {
            return Ok(());
        }
        let profile = settings
            .configurations
            .first()
            .context("log channels require a logging profile")?;
        let mut channels = profile.channels.clone();
        self.apply_channels(&mut channels);
        let rows = &mut document["logging"]["configurations"][0]["channels"];
        for (index, channel) in channels.iter().enumerate() {
            let row = row_at(rows, index)?;
            set_scalar(&mut row["name"], channel.name.as_str());
            if let Some(level) = channel.verbosity {
                set_scalar(&mut row["verbosity"], level.as_str());
            }
        }
        if self.replace {
            truncate(rows, channels.len())?;
        }
        Ok(())
    }

    fn apply(&self, settings: &mut LoggingSettings) -> Result<()> {
        for profile in &mut settings.configurations {
            profile.on |= self.profiles.contains(&profile.name);
        }
        if !self.channels.is_empty() {
            let channels = &mut settings
                .configurations
                .first_mut()
                .context("log channels require a logging profile")?
                .channels;
            self.apply_channels(channels);
        }
        Ok(())
    }

    /// Updates every matching row in place. A new name takes its first CLI position
    /// and a repeated name takes its last CLI level.
    fn apply_channels(&self, channels: &mut Vec<LogChannel>) {
        if self.replace {
            channels.clear();
        }
        for selected in &self.channels {
            let mut found = false;
            for channel in channels
                .iter_mut()
                .filter(|channel| channel.name == selected.name)
            {
                channel.verbosity = selected.verbosity;
                found = true;
            }
            if !found {
                channels.push(selected.clone());
            }
        }
    }
}

/// Checks file sink paths and the daily rotation time before any operator
/// inputs are replaced. Boost parses formatter expressions when it opens a sink.
fn validate_logging(settings: &LoggingSettings) -> Result<()> {
    if let Some(path) = &settings.log_path {
        let path = path.to_str().context("logging.log_path requires UTF-8")?;
        ensure!(
            !path.is_empty() && !path.contains('\0'),
            "invalid logging.log_path"
        );
    }
    for profile in &settings.configurations {
        for sink in &profile.outputs {
            if let LogOutput::File {
                file_name,
                time_based_rotation,
                ..
            } = sink
            {
                let name = file_name
                    .to_str()
                    .context("logging file_name requires UTF-8")?;
                ensure!(
                    !matches!(name.rsplit('/').next(), Some("" | "." | ".."))
                        && !name.contains('\0'),
                    "logging file_name requires a file path"
                );
                let mut time = time_based_rotation.split(',');
                for limit in [24_u8, 60, 60] {
                    ensure!(
                        time.next()
                            .and_then(|part| part.parse::<u8>().ok())
                            .is_some_and(|n| n < limit),
                        "time_based_rotation requires hour,minute,second"
                    );
                }
                ensure!(
                    time.next().is_none(),
                    "time_based_rotation requires hour,minute,second"
                );
            }
        }
    }
    Ok(())
}

/// Watches the original file and retains only public logging overrides and paths.
pub struct LoggingReload {
    config: PathBuf,
    data: PathBuf,
    modified: SystemTime,
    pending: Option<SystemTime>,
    overrides: LoggingOverrides,
}

impl LoggingReload {
    pub(super) fn new(paths: &NodePaths, overrides: LoggingOverrides) -> Self {
        Self {
            config: paths.config.clone(),
            data: paths.data.clone(),
            modified: paths.config_modified,
            pending: None,
            overrides,
        }
    }

    /// Returns one replacement after an edit, or an empty vector for an unchanged file.
    /// The running host keeps its previous sinks if the edit cannot be read or decoded.
    #[cfg(feature = "legacy_cxx")]
    pub(crate) fn changed_logging(&mut self) -> Result<Vec<HostLogging>> {
        Ok(self.poll_logging()?.into_iter().collect())
    }

    /// Returns new settings after an edit. A failed edit leaves the accepted
    /// version unchanged so the host can retry it.
    pub fn poll_logging(&mut self) -> Result<Option<HostLogging>> {
        #[derive(Deserialize)]
        struct Document {
            #[serde(default)]
            logging: LoggingSettings,
        }
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&self.config)?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file(),
            "logging configuration must be a regular file"
        );
        let modified = metadata.modified()?;
        if self.modified == modified {
            return Ok(None);
        }
        let mut input = String::new();
        file.read_to_string(&mut input)?;
        let document: Document =
            toml_edit::de::from_str(&input).map_err(|_| anyhow::anyhow!("invalid logging TOML"))?;
        let settings = self.project(document.logging)?;
        self.pending = Some(modified);
        Ok(Some(settings))
    }

    /// Marks an edit as applied only after the host installs every new sink.
    pub fn accept_logging(&mut self) {
        if let Some(modified) = self.pending.take() {
            self.modified = modified;
        }
    }

    pub(super) fn project(&self, mut settings: LoggingSettings) -> Result<HostLogging> {
        validate_logging(&settings)?;
        self.overrides.apply(&mut settings)?;
        let log_path = settings
            .log_path
            .take()
            .unwrap_or_else(|| self.data.join("logs"));
        let profiles = settings
            .configurations
            .into_iter()
            .filter(|profile| profile.on);
        let logging = profiles
            .map(|profile| {
                let verbosity = profile.verbosity;
                let channels = profile
                    .channels
                    .into_iter()
                    .map(|channel| HostLogChannel {
                        name: channel.name,
                        verbosity: channel.verbosity.unwrap_or(verbosity) as i8,
                    })
                    .collect();
                let sinks = profile
                    .outputs
                    .into_iter()
                    .map(|sink| match sink {
                        LogOutput::Console { format } => Ok(HostLogSink {
                            file: false,
                            format,
                            file_name: String::new(),
                            max_size: 0,
                            rotation_size: 0,
                            time_based_rotation: String::new(),
                        }),
                        LogOutput::File {
                            format,
                            file_name,
                            max_size,
                            rotation_size,
                            time_based_rotation,
                        } => Ok(HostLogSink {
                            file: true,
                            format,
                            file_name: path_string(&log_path.join(file_name))?,
                            max_size,
                            rotation_size,
                            time_based_rotation,
                        }),
                    })
                    .collect::<Result<_>>()?;
                Ok(HostLogProfile {
                    name: profile.name,
                    verbosity: verbosity as i8,
                    channels,
                    sinks,
                })
            })
            .collect::<Result<_>>()?;
        Ok(HostLogging {
            log_path: path_string(&log_path)?,
            profiles: logging,
        })
    }
}

#[cfg(test)]
mod tests {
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
        assert!(saved.contains(
            "channels = [{ name = \"OLD\" }, { name = \"HTTP\", verbosity = \"DEBUG\" }"
        ));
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
            "[[configurations]]\nname='default'\non=true\nverbosity='INFO'\nchannels=[{name='OLD'}]"
        ).unwrap();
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
}
