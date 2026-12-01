//! Daemon-owned log sinks and the one-second configuration watcher.

mod file;
mod format;
#[cfg(test)]
mod tests;

use self::file::{FileSink, Retention};
use self::format::{Format, Record};
use anyhow::{Context, Result};
use chrono::{Local, NaiveDateTime};
use rustaxa_config::{HostLogProfile, HostLogging, LogLevel, LoggingReload};
use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const RELOAD_INTERVAL: Duration = Duration::from_secs(1);
const DEFAULT_FORMAT: &str =
    "%ThreadID% %ShortNodeId% %Channel% [%TimeStamp%] %SeverityStr%: %Message%";

/// Writes through the current profile. Copies share one set of sinks across reloads.
#[derive(Clone)]
pub(crate) struct LogWriter {
    state: Arc<Mutex<State>>,
}

impl LogWriter {
    /// Writes one record to every matching sink and returns the first sink error.
    /// After shutdown, retained writers discard records.
    pub(crate) fn write(
        &self,
        level: LogLevel,
        channel: &str,
        message: impl Display,
    ) -> Result<()> {
        let mut state = self.state.lock().expect("logging state");
        let State {
            active,
            line,
            node,
            short_node,
        } = &mut *state;
        if let Some(active) = active {
            *line = line.wrapping_add(1);
            let record = Record {
                level,
                channel,
                message: &message,
                node,
                short_node,
                time: Local::now().naive_local(),
                line: *line,
            };
            active.write(&record)?;
        }
        Ok(())
    }
}

struct State {
    active: Option<Active>,
    line: u32,
    node: String,
    short_node: String,
}

/// Owns the profile watcher and closes all sinks after their producers stop.
pub(crate) struct Logging {
    writer: LogWriter,
    stop: Option<mpsc::Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl Logging {
    /// Opens the initial profile before starting the cancellable watcher.
    /// Invalid formats or inaccessible file sinks fail startup.
    pub(crate) fn start(
        settings: &HostLogging,
        reload: Box<LoggingReload>,
        node: [u8; 20],
    ) -> Result<Self> {
        let mut reload = reload;
        let node = hex::encode(node);
        let state = Arc::new(Mutex::new(State {
            active: Some(Active::open(settings, Local::now().naive_local())?),
            line: 0,
            short_node: format!("{}…", &node[..8]),
            node,
        }));
        let (stop, stopped) = mpsc::channel();
        let reload_state = Arc::clone(&state);
        let worker = thread::Builder::new()
            .name("logging-reload".into())
            .spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) =
                    stopped.recv_timeout(RELOAD_INTERVAL)
                {
                    let result = reload.poll_logging().and_then(|replacement| {
                        if let Some(replacement) = replacement {
                            replace(&reload_state, &replacement)?;
                            reload.accept_logging();
                        }
                        Ok(())
                    });
                    if let Err(error) = result {
                        let _ = writeln!(io::stderr().lock(), "Logging reload failed: {error:#}");
                    }
                }
            })
            .context("start logging reload worker")?;
        Ok(Self {
            writer: LogWriter { state },
            stop: Some(stop),
            worker: Some(worker),
        })
    }

    /// Gets a writer for daemon services. The writer does not own the worker.
    pub(crate) fn writer(&self) -> LogWriter {
        self.writer.clone()
    }

    /// Writes a record from the daemon lifecycle.
    pub(crate) fn write(
        &self,
        level: LogLevel,
        channel: &str,
        message: impl Display,
    ) -> Result<()> {
        self.writer.write(level, channel, message)
    }

    /// Cancels the wait, joins the watcher and flushes the active sinks.
    /// Repeated calls do nothing.
    pub(crate) fn shutdown(&mut self) -> Result<()> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let joined = self.worker.take().map_or(Ok(()), |worker| {
            worker
                .join()
                .map_err(|_| anyhow::anyhow!("logging reload worker panicked"))
        });
        let finished = self
            .writer
            .state
            .lock()
            .expect("logging state poisoned")
            .active
            .take()
            .map_or(Ok(()), |mut active| active.finish(&HashSet::new()));
        joined.and(finished)
    }
}

impl Drop for Logging {
    fn drop(&mut self) {
        if let Err(error) = self.shutdown() {
            let _ = writeln!(io::stderr().lock(), "Logging shutdown failed: {error:#}");
        }
    }
}

fn replace(state: &Mutex<State>, settings: &HostLogging) -> Result<()> {
    let mut state = state.lock().expect("logging state");
    let next = Active::open(settings, Local::now().naive_local())?;
    if let Some(mut previous) = state.active.replace(next) {
        let next_paths = state.active.as_ref().expect("replacement sinks").paths();
        if let Err(error) = previous.finish(&next_paths) {
            let _ = writeln!(io::stderr().lock(), "Logging close failed: {error:#}");
        }
    }
    Ok(())
}

struct Active {
    profiles: Vec<Profile>,
    files: Vec<FileSink>,
    retention: Retention,
}

struct Profile {
    level: LogLevel,
    channels: HashMap<String, LogLevel>,
    sinks: Vec<Sink>,
}

struct Sink {
    format: Format,
    file: Option<usize>,
}

impl Active {
    fn open(settings: &HostLogging, now: NaiveDateTime) -> Result<Self> {
        let dir = Path::new(&settings.log_path);
        fs::create_dir_all(dir)
            .with_context(|| format!("create log directory {}", dir.display()))?;
        let mut active = Self {
            profiles: Vec::with_capacity(settings.profiles.len()),
            files: Vec::new(),
            retention: Retention::new(dir.canonicalize()?),
        };
        for profile in &settings.profiles {
            let opened = active
                .open_profile(profile, now)
                .with_context(|| format!("open logging profile {}", profile.name))?;
            active.profiles.push(opened);
        }
        Ok(active)
    }

    fn open_profile(&mut self, profile: &HostLogProfile, now: NaiveDateTime) -> Result<Profile> {
        let mut sinks = Vec::with_capacity(profile.sinks.len().max(1));
        for sink in &profile.sinks {
            let format = Format::parse(&sink.format)?;
            let file = if sink.file {
                let file = FileSink::open(sink, &mut self.retention, now)?;
                let index = self
                    .files
                    .iter_mut()
                    .position(|current| current.merge(&file));
                Some(index.unwrap_or_else(|| {
                    let index = self.files.len();
                    self.files.push(file);
                    index
                }))
            } else {
                None
            };
            sinks.push(Sink { format, file });
        }
        if sinks.is_empty() {
            sinks.push(Sink {
                format: Format::parse(DEFAULT_FORMAT)?,
                file: None,
            });
        }
        Ok(Profile {
            level: LogLevel::try_from(profile.verbosity)?,
            channels: profile
                .channels
                .iter()
                .map(|channel| Ok((channel.name.clone(), LogLevel::try_from(channel.verbosity)?)))
                .collect::<Result<_>>()?,
            sinks,
        })
    }

    fn write(&mut self, record: &Record<'_>) -> Result<()> {
        let mut text = Vec::new();
        let mut result = Ok(());
        let mut archives = Vec::new();
        for profile in &self.profiles {
            let level = *profile
                .channels
                .get(record.channel)
                .unwrap_or(&profile.level);
            if record.level > level {
                continue;
            }
            for sink in &profile.sinks {
                text.clear();
                let written = sink.format.write(record, &mut text).and_then(|()| {
                    if !text.ends_with(b"\n") {
                        text.push(b'\n');
                    }
                    match sink.file {
                        Some(file) => {
                            archives.extend(self.files[file].write(
                                &self.retention,
                                record.time,
                                &text,
                            )?);
                        }
                        None => {
                            let mut console = io::stdout().lock();
                            console.write_all(&text)?;
                            console.flush()?;
                        }
                    }
                    Ok(())
                });
                result = result.and(written);
            }
        }
        if !archives.is_empty() {
            let pruned = self.retention.prune(&self.paths(), &archives);
            result = result.and(pruned);
        }
        result
    }

    fn paths(&self) -> HashSet<PathBuf> {
        self.files
            .iter()
            .filter_map(FileSink::path)
            .map(Path::to_owned)
            .collect()
    }

    fn finish(&mut self, keep: &HashSet<PathBuf>) -> Result<()> {
        let mut result = Ok(());
        let mut archives = Vec::new();
        for file in &mut self.files {
            let finished = file
                .finish(&self.retention, keep)
                .map(|path| archives.extend(path));
            result = result.and(finished);
        }
        if !archives.is_empty() {
            result = result.and(self.retention.prune(keep, &archives));
        }
        result
    }
}
