//! Apply transient CLI overrides to the first logging profile at start and reload.

use crate::ffi::{HostLogChannel, HostLogProfile, HostLogSink, HostLogging};
use crate::host_startup::path_string;
use crate::node_settings::{LogChannel, LogLevel, LogOutput, LoggingSettings, NodePaths};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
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
            if self.replace {
                channels.clear();
            }
            for selected in &self.channels {
                channels.retain(|channel| channel.name != selected.name);
                channels.push(LogChannel {
                    name: selected.name.clone(),
                    verbosity: selected.verbosity,
                });
            }
        }
        Ok(())
    }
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
    pub(crate) fn changed_logging(&mut self) -> Result<Vec<HostLogging>> {
        #[derive(Deserialize)]
        struct Document {
            #[serde(default)]
            logging: LoggingSettings,
        }
        let modified = std::fs::metadata(&self.config)?.modified()?;
        if self.modified == modified {
            return Ok(Vec::new());
        }
        let input = std::fs::read_to_string(&self.config)?;
        let document: Document =
            toml_edit::de::from_str(&input).map_err(|_| anyhow::anyhow!("invalid logging TOML"))?;
        let settings = self.project(document.logging)?;
        self.pending = Some(modified);
        Ok(vec![settings])
    }

    /// Marks an edit as applied only after the host installs every new sink.
    pub(crate) fn accept_logging(&mut self) {
        if let Some(modified) = self.pending.take() {
            self.modified = modified;
        }
    }

    pub(super) fn project(&self, mut settings: LoggingSettings) -> Result<HostLogging> {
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
                        } => {
                            let mut time = time_based_rotation.split(',');
                            for limit in [24_u8, 60, 60] {
                                ensure!(
                                    time.next()
                                        .and_then(|s| s.parse::<u8>().ok())
                                        .is_some_and(|n| n < limit),
                                    "time_based_rotation requires hour,minute,second"
                                );
                            }
                            ensure!(
                                time.next().is_none(),
                                "time_based_rotation requires hour,minute,second"
                            );
                            Ok(HostLogSink {
                                file: true,
                                format,
                                file_name: path_string(&log_path.join(file_name))?,
                                max_size,
                                rotation_size,
                                time_based_rotation,
                            })
                        }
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
verbosity = "WARN"
channels = [{ name = "OLD" }, { name = "HTTP", verbosity = "SILENT" }]
outputs = [{ type = "file", format = "%Message%", file_name = "node.log", rotation_size = 10, max_size = 100, time_based_rotation = "0,0,0" }]

[[logging.configurations]]
name = "secondary"
on = true
verbosity = "INFO"
channels = [{ name = "ONLY" }]
"#;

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
        assert!(watch.changed_logging().is_err());
        fs::write(&config, "[").unwrap();
        assert!(watch.changed_logging().is_err());
        fs::write(&config, DOCUMENT).unwrap();
        let result = watch.changed_logging().unwrap().pop().unwrap();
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
        assert_eq!(watch.changed_logging().unwrap().len(), 1);
        watch.accept_logging();
        assert!(watch.changed_logging().unwrap().is_empty());
        let updated = format!("[logging]\nlog_path = 'relative'\n{DOCUMENT}");
        fs::write(&config, updated).unwrap();
        fs::File::open(&config)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(4))
            .unwrap();
        let result = watch.changed_logging().unwrap().pop().unwrap();
        assert_eq!(result.profiles[0].sinks[0].file_name, "relative/node.log");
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
