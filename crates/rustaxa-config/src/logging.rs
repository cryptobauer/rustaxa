//! Apply transient CLI overrides to the first logging profile at start and reload.

use crate::host_startup::path_string;
use crate::model::{HostLogChannel, HostLogProfile, HostLogSink, HostLogging};
use crate::node_settings::{
    LOG_FORMAT_ERROR, LOG_LEVEL_ERROR, LogChannel, LogFormat, LogLevel, LogOutput, LogProfile,
    LoggingSettings, NodePaths,
};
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
                ensure!(!values.is_empty(), "{flag} requires TARGET:LEVEL");
                self.replace = flag == "--log-channels";
                for value in values {
                    let (name, level) = value
                        .rsplit_once(':')
                        .context("expected log channel TARGET:LEVEL")?;
                    validate_target(name)?;
                    let level = LogLevel::deserialize(serde::de::value::StrDeserializer::<
                        serde::de::value::Error,
                    >::new(level))
                    .map_err(|_| anyhow::anyhow!(LOG_LEVEL_ERROR))?;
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

pub(super) fn decode_error(message: &str) -> Option<anyhow::Error> {
    [LOG_LEVEL_ERROR, LOG_FORMAT_ERROR]
        .into_iter()
        .find(|error| message.contains(error))
        .map(anyhow::Error::msg)
}

fn validate_target(target: &str) -> Result<()> {
    ensure!(
        target.split("::").all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        }),
        "logging channels require a tracing target such as rustaxa::sync"
    );
    Ok(())
}

fn validate_logging(settings: &LoggingSettings) -> Result<()> {
    if let Some(path) = &settings.log_path {
        let path = path.to_str().context("logging.log_path requires UTF-8")?;
        ensure!(
            !path.is_empty() && !path.contains('\0'),
            "invalid logging.log_path"
        );
    }
    for profile in &settings.configurations {
        for channel in &profile.channels {
            validate_target(&channel.name)?;
        }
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

    /// Returns new settings after an edit. A failed edit leaves the accepted
    /// version unchanged so the host can retry it.
    pub fn poll_logging(&mut self) -> Result<Option<HostLogging>> {
        self.pending = None;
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
        let document: Document = toml_edit::de::from_str(&input).map_err(|error| {
            decode_error(error.message()).unwrap_or_else(|| anyhow::anyhow!("invalid logging TOML"))
        })?;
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
        if settings.configurations.is_empty() {
            settings.configurations.push(LogProfile {
                name: "standard".to_owned(),
                on: true,
                verbosity: LogLevel::Warn,
                channels: vec![LogChannel {
                    name: "rustaxa".to_owned(),
                    verbosity: Some(LogLevel::Info),
                }],
                outputs: vec![LogOutput::Console {
                    format: LogFormat::Compact,
                }],
            });
        }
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
                        verbosity: channel.verbosity.unwrap_or(verbosity),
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
                    verbosity,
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
mod tests;
