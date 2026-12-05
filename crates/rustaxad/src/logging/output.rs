//! Route formatted records to stderr and rotating files.

use super::{
    Record,
    file::{FileSink, Retention},
};
use anyhow::{Context, Result, ensure};
use jiff::civil::DateTime;
use jiff::{Timestamp, Zoned};
use rustaxa_config::{HostLogChannel, HostLogProfile, HostLogging, LogFormat, LogLevel};
use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use tracing::{Level, Metadata};

pub(super) struct Routes {
    sinks: Vec<Route>,
}

impl Routes {
    pub(super) fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.sinks.iter().any(|route| route.enabled(metadata))
    }

    pub(super) fn matches<'a>(
        &'a self,
        format: LogFormat,
        metadata: &'a Metadata<'_>,
    ) -> impl Iterator<Item = usize> + 'a {
        self.sinks
            .iter()
            .enumerate()
            .filter_map(move |(index, route)| {
                (route.format == format && route.enabled(metadata)).then_some(index)
            })
    }
}

struct Route {
    format: LogFormat,
    filters: Vec<ProfileFilter>,
}

impl Route {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        let level = match *metadata.level() {
            Level::ERROR => LogLevel::Error,
            Level::WARN => LogLevel::Warn,
            Level::INFO => LogLevel::Info,
            Level::DEBUG => LogLevel::Debug,
            Level::TRACE => LogLevel::Trace,
        };
        self.filters
            .iter()
            .any(|filter| level <= filter.level_at(metadata.target()))
    }
}

struct ProfileFilter {
    level: LogLevel,
    channels: Vec<HostLogChannel>,
}

impl ProfileFilter {
    fn level_at(&self, target: &str) -> LogLevel {
        self.channels
            .iter()
            .filter(|channel| {
                target
                    .strip_prefix(&channel.name)
                    .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with("::"))
            })
            .max_by_key(|channel| channel.name.len())
            .map_or(self.level, |channel| channel.verbosity)
    }
}

pub(super) struct Outputs {
    sinks: Vec<Destination>,
    retention: Option<Retention>,
    retention_failed: bool,
}

struct Destination {
    output: Output,
    previous: Option<usize>,
    failed: bool,
}

enum Output {
    Stderr(LogFormat),
    File {
        sink: Box<FileSink>,
        format: LogFormat,
        file_name: String,
    },
}

impl Outputs {
    pub(super) fn open(settings: &HostLogging, old: Option<&Self>) -> Result<(Routes, Self)> {
        let retention = if settings
            .profiles
            .iter()
            .flat_map(|profile| &profile.sinks)
            .any(|sink| sink.file)
        {
            let dir = Path::new(&settings.log_path);
            fs::create_dir_all(dir)
                .with_context(|| format!("create log directory {}", dir.display()))?;
            Some(Retention::new(dir.canonicalize()?))
        } else {
            None
        };
        let mut outputs = Self {
            sinks: Vec::new(),
            retention,
            retention_failed: false,
        };
        let mut routes = Routes { sinks: Vec::new() };
        for profile in &settings.profiles {
            outputs
                .add_profile(&mut routes, profile)
                .with_context(|| format!("open logging profile {}", profile.name))?;
        }
        let now = Zoned::now().datetime();
        let mut occupied = old.map_or_else(HashSet::new, Self::paths);
        for destination in &mut outputs.sinks {
            let previous = old.and_then(|old| {
                old.sinks
                    .iter()
                    .position(|old| old.output.matches(&destination.output))
            });
            destination.previous = previous;
            if let Output::File { sink, format, .. } = &mut destination.output {
                if let Some(index) = previous {
                    let previous = &old.expect("previous outputs").sinks[index].output;
                    ensure!(
                        *format == previous.format(),
                        "change file_name when changing the format of an active log file"
                    );
                } else {
                    sink.start(
                        outputs.retention.as_ref().expect("file retention"),
                        now,
                        |path| occupied.contains(path),
                    )?;
                    occupied.extend(sink.path().map(Path::to_owned));
                }
            }
        }
        Ok((routes, outputs))
    }

    fn add_profile(&mut self, routes: &mut Routes, profile: &HostLogProfile) -> Result<()> {
        if profile.sinks.is_empty() {
            self.add_route(routes, Output::Stderr(LogFormat::Compact), profile)?;
        }
        for output in &profile.sinks {
            let sink = if output.file {
                Output::File {
                    sink: Box::new(FileSink::prepare(
                        output,
                        self.retention.as_mut().expect("file retention"),
                    )?),
                    format: output.format,
                    file_name: output.file_name.clone(),
                }
            } else {
                Output::Stderr(output.format)
            };
            self.add_route(routes, sink, profile)?;
        }
        Ok(())
    }

    fn add_route(
        &mut self,
        routes: &mut Routes,
        output: Output,
        profile: &HostLogProfile,
    ) -> Result<()> {
        let format = output.format();
        let existing = self
            .sinks
            .iter_mut()
            .enumerate()
            .find(|(_, existing)| existing.output.matches(&output));
        let index = if let Some((index, existing)) = existing {
            ensure!(
                existing.output.format() == format,
                "use the same logging format for all profiles with the same output path or stderr"
            );
            if let Output::File { sink, .. } = &mut existing.output
                && let Output::File { sink: next, .. } = output
            {
                sink.merge(*next);
            }
            index
        } else {
            let index = self.sinks.len();
            self.sinks.push(Destination {
                output,
                previous: None,
                failed: false,
            });
            routes.sinks.push(Route {
                format,
                filters: Vec::new(),
            });
            index
        };
        routes.sinks[index].filters.push(ProfileFilter {
            level: profile.verbosity,
            channels: profile.channels.clone(),
        });
        Ok(())
    }

    pub(super) fn activate(&mut self, old: &mut Self) {
        for destination in &mut self.sinks {
            if let Some(index) = destination.previous.take() {
                let previous = &mut old.sinks[index];
                destination.failed = previous.failed;
                if let Output::File { sink, .. } = &mut destination.output
                    && let Output::File { sink: old_sink, .. } = &mut previous.output
                {
                    sink.resume_from(old_sink);
                }
            }
        }
        if self
            .retention
            .as_ref()
            .zip(old.retention.as_ref())
            .is_some_and(|(current, previous)| current.same_directory(previous))
        {
            self.retention_failed = old.retention_failed;
        }
    }

    pub(super) fn write(&mut self, record: Record, now: DateTime, reserved: &HashSet<PathBuf>) {
        let mut transitions = Vec::new();
        let mut archives = Vec::new();
        for index in record.destinations {
            let (before, rest) = self.sinks.split_at_mut(index);
            let (destination, after) = rest.split_first_mut().expect("logging destination");
            let occupied = |path: &Path| {
                reserved.contains(path)
                    || before
                        .iter()
                        .chain(after.iter())
                        .any(|destination| destination.output.path() == Some(path))
            };
            let written = match &mut destination.output {
                Output::Stderr(_) => io::stderr()
                    .lock()
                    .write_all(&record.bytes)
                    .context("write logging stderr"),
                Output::File { sink, .. } => sink
                    .write(
                        self.retention.as_ref().expect("file retention"),
                        now,
                        &record.bytes,
                        occupied,
                    )
                    .map(|archive| archives.extend(archive)),
            };
            if let Some(transition) = update_failure(&mut destination.failed, written) {
                transitions.push((index, transition));
            }
        }
        for (index, transition) in transitions {
            let sink = self.sinks[index].output.name();
            let field = Some(DiagnosticField::Sink(sink));
            match transition {
                Transition::Failed(error) => self.diagnostic(
                    Level::WARN,
                    "log_write_failed",
                    &format!("{error:#}"),
                    field,
                ),
                Transition::Recovered => self.diagnostic(
                    Level::INFO,
                    "log_write_recovered",
                    "Log sink recovered",
                    field,
                ),
            }
        }
        if !archives.is_empty() {
            let mut active = self.paths();
            active.extend(reserved.iter().cloned());
            let result = self
                .retention
                .as_ref()
                .expect("file retention")
                .prune(&active, &archives);
            match update_failure(&mut self.retention_failed, result) {
                Some(Transition::Failed(error)) => {
                    self.diagnostic(Level::WARN, "log_prune_failed", &format!("{error:#}"), None)
                }
                Some(Transition::Recovered) => self.diagnostic(
                    Level::INFO,
                    "log_prune_recovered",
                    "Log retention recovered",
                    None,
                ),
                None => {}
            }
        }
    }

    pub(super) fn paths(&self) -> HashSet<PathBuf> {
        self.sinks
            .iter()
            .filter_map(|destination| destination.output.path().map(Path::to_owned))
            .collect()
    }

    pub(super) fn finish(&mut self, keep: &HashSet<PathBuf>) -> Result<()> {
        let Some(retention) = &self.retention else {
            return Ok(());
        };
        let mut result = Ok(());
        let mut archives = Vec::new();
        for destination in &mut self.sinks {
            if let Output::File { sink, .. } = &mut destination.output {
                let finished = sink
                    .finish(retention, keep)
                    .map(|path| archives.extend(path));
                result = result.and(finished);
            }
        }
        if !archives.is_empty() {
            result = result.and(retention.prune(keep, &archives));
        }
        result
    }

    pub(super) fn stderr_format(&self) -> LogFormat {
        self.sinks
            .iter()
            .find_map(|destination| match destination.output {
                Output::Stderr(format) => Some(format),
                Output::File { .. } => None,
            })
            .unwrap_or(LogFormat::Compact)
    }

    /// Report writer failures directly because the queue or a file can fail.
    pub(super) fn diagnostic(
        &self,
        level: Level,
        event: &str,
        message: &str,
        field: Option<DiagnosticField<'_>>,
    ) {
        emit_diagnostic(
            self.stderr_format(),
            level,
            "rustaxa::logging",
            event,
            message,
            field,
        );
    }
}

pub(super) fn emit_diagnostic(
    format: LogFormat,
    level: Level,
    target: &str,
    event: &str,
    message: &str,
    field: Option<DiagnosticField<'_>>,
) {
    let timestamp = diagnostic_timestamp(Timestamp::now());
    let mut stderr = io::stderr().lock();
    match format {
        LogFormat::Compact => {
            let _ = write!(
                stderr,
                "{timestamp} {level} {target}: {message:?} event={event:?}"
            );
            match field {
                Some(DiagnosticField::Dropped(count)) => {
                    let _ = write!(stderr, " dropped_records={count}");
                }
                Some(DiagnosticField::Sink(sink)) => {
                    let _ = write!(stderr, " sink={sink:?}");
                }
                None => {}
            }
            let _ = writeln!(stderr);
        }
        LogFormat::Json => {
            let mut fields = serde_json::json!({"event": event, "message": message});
            match field {
                Some(DiagnosticField::Dropped(count)) => fields["dropped_records"] = count.into(),
                Some(DiagnosticField::Sink(sink)) => fields["sink"] = sink.into(),
                None => {}
            }
            let _ = writeln!(
                stderr,
                "{}",
                serde_json::json!({
                    "timestamp": timestamp, "level": level.as_str(), "target": target, "fields": fields,
                })
            );
        }
    }
}

fn diagnostic_timestamp(timestamp: Timestamp) -> String {
    format!("{timestamp:.6}")
}

pub(super) enum DiagnosticField<'a> {
    Dropped(u64),
    Sink(&'a str),
}

pub(super) enum Transition {
    Failed(anyhow::Error),
    Recovered,
}

pub(super) fn update_failure(failed: &mut bool, result: Result<()>) -> Option<Transition> {
    match (std::mem::replace(failed, result.is_err()), result) {
        (false, Err(error)) => Some(Transition::Failed(error)),
        (true, Ok(())) => Some(Transition::Recovered),
        _ => None,
    }
}

impl Output {
    fn path(&self) -> Option<&Path> {
        match self {
            Self::Stderr(_) => None,
            Self::File { sink, .. } => sink.path(),
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Stderr(_) => "stderr",
            Self::File { file_name, .. } => file_name,
        }
    }

    fn format(&self) -> LogFormat {
        match self {
            Self::Stderr(format) | Self::File { format, .. } => *format,
        }
    }

    fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Stderr(_), Self::Stderr(_)) => true,
            (Self::File { sink, .. }, Self::File { sink: other, .. }) => sink.matches(other),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests;
