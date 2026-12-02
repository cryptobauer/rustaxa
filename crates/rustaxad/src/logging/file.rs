//! Append-only log files with size and local-time rotation and bounded archives.

use anyhow::{Context, Result, ensure};
use chrono::{Local, NaiveDate, NaiveDateTime, NaiveTime};
use regex::Regex;
use rustaxa_config::HostLogSink;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(super) struct FileSink {
    directory: PathBuf,
    pattern: Pattern,
    rotation_size: u64,
    rotation_times: Vec<NaiveTime>,
    counter: u64,
    current: Option<OpenFile>,
}

struct OpenFile {
    file: File,
    path: PathBuf,
    size: u64,
    opened_at: NaiveDateTime,
}

impl FileSink {
    pub(super) fn prepare(settings: &HostLogSink, retention: &mut Retention) -> Result<Self> {
        let path = Path::new(&settings.file_name);
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .context("missing log file name")?;
        let (pattern, archive_pattern) = Pattern::parse(file_name)?;
        let directory = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(directory)
            .with_context(|| format!("create log directory {}", directory.display()))?;
        let directory = directory.canonicalize()?;
        let rotation_time = rotation_time(&settings.time_based_rotation)?;
        retention.add(archive_pattern, settings.max_size);
        Ok(Self {
            directory,
            pattern,
            rotation_size: settings.rotation_size,
            rotation_times: vec![rotation_time],
            counter: 0,
            current: None,
        })
    }

    pub(super) fn start(
        &mut self,
        retention: &Retention,
        now: NaiveDateTime,
        occupied: impl Fn(&Path) -> bool,
    ) -> Result<()> {
        let active = self.pattern.last_counter(&self.directory)?;
        let mut counter = active;
        if self.directory != retention.directory {
            let archived = self.pattern.last_counter(&retention.directory)?;
            if archived.is_some_and(|archived| counter.is_none_or(|active| archived >= active)) {
                counter = archived
                    .map(|archived| {
                        archived
                            .checked_add(1)
                            .context("log file counter exhausted")
                    })
                    .transpose()?;
            }
        }
        self.counter = counter.unwrap_or(0);
        // A new timestamp can start a new file even when the counter is unchanged.
        // Increment the counter when an earlier file already used it.
        let name = self.file_path(now, self.counter);
        if self.pattern.has_counter && counter.is_some() && !name.exists() && active == counter {
            self.counter = self
                .counter
                .checked_add(1)
                .context("log file counter exhausted")?;
        }
        self.open_file(now, &occupied)
    }

    pub(super) fn matches(&self, other: &Self) -> bool {
        self.directory == other.directory && self.pattern.parts == other.pattern.parts
    }

    /// A shared file uses the earliest configured rotation trigger.
    pub(super) fn merge(&mut self, output: Self) {
        self.rotation_size = self.rotation_size.min(output.rotation_size);
        for time in output.rotation_times {
            if !self.rotation_times.contains(&time) {
                self.rotation_times.push(time);
            }
        }
    }

    pub(super) fn resume_from(&mut self, previous: &mut Self) {
        self.counter = previous.counter;
        self.current = previous.current.take();
    }

    pub(super) fn path(&self) -> Option<&Path> {
        self.current.as_ref().map(|current| current.path.as_path())
    }

    pub(super) fn write(
        &mut self,
        retention: &Retention,
        now: NaiveDateTime,
        message: &[u8],
        occupied: impl Fn(&Path) -> bool,
    ) -> Result<Option<PathBuf>> {
        if self.current.is_none() {
            self.open_file(now, &occupied)?;
        }
        let current = self.current.as_ref().expect("open log file");
        let size = message.len() as u64;
        let rotate = current.size > 0
            && (current.size.saturating_add(size.saturating_sub(1)) >= self.rotation_size
                || self.rotation_times.iter().any(|&time| {
                    rotation_date(now, time) > rotation_date(current.opened_at, time)
                }));
        let archive = if rotate {
            let next_counter = self
                .counter
                .checked_add(1)
                .context("log file counter exhausted")?;
            let next_path = self.file_path(now, next_counter);
            check_path(&next_path, &occupied)?;
            let same_name = next_path == current.path;
            let archive = self.close(retention, same_name, &HashSet::new())?;
            self.counter = next_counter;
            self.open_file(now, &occupied)?;
            archive
        } else {
            None
        };
        let current = self.current.as_mut().expect("open log file");
        current
            .file
            .write_all(message)
            .with_context(|| format!("write log file {}", current.path.display()))?;
        current.size = current.size.saturating_add(size);
        Ok(archive)
    }

    pub(super) fn finish(
        &mut self,
        retention: &Retention,
        keep: &HashSet<PathBuf>,
    ) -> Result<Option<PathBuf>> {
        self.close(retention, false, keep)
    }

    fn close(
        &mut self,
        retention: &Retention,
        change_name: bool,
        keep: &HashSet<PathBuf>,
    ) -> Result<Option<PathBuf>> {
        if let Some(mut current) = self.current.take() {
            current
                .file
                .flush()
                .with_context(|| format!("flush log file {}", current.path.display()))?;
            drop(current.file);
            if current.size > 0 && !keep.contains(&current.path) {
                return retention
                    .archive(&current.path, change_name)
                    .map(Some)
                    .with_context(|| format!("archive log file {}", current.path.display()));
            }
        }
        Ok(None)
    }

    fn file_path(&self, now: NaiveDateTime, counter: u64) -> PathBuf {
        self.directory.join(self.pattern.name(now, counter))
    }

    fn open_file(&mut self, now: NaiveDateTime, occupied: &impl Fn(&Path) -> bool) -> Result<()> {
        let path = self.file_path(now, self.counter);
        check_path(&path, occupied)?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(&path)
            .with_context(|| format!("open log file {}", path.display()))?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file(),
            "log path is not a regular file: {}",
            path.display()
        );
        let size = meta.len();
        let started = if size == 0 {
            now
        } else {
            let modified: chrono::DateTime<Local> = meta.modified()?.into();
            modified.naive_local()
        };
        self.current = Some(OpenFile {
            file,
            path,
            size,
            opened_at: started,
        });
        Ok(())
    }
}

fn check_path(path: &Path, occupied: &impl Fn(&Path) -> bool) -> Result<()> {
    ensure!(
        !occupied(path),
        "log file {} is already open for another sink. Use a different file_name pattern",
        path.display(),
    );
    Ok(())
}

fn rotation_time(input: &str) -> Result<NaiveTime> {
    let mut parts = input.split(',');
    let mut number = || parts.next().and_then(|part| part.parse().ok());
    let time = number()
        .and_then(|hour| Some((hour, number()?, number()?)))
        .and_then(|(hour, minute, second)| NaiveTime::from_hms_opt(hour, minute, second))
        .context("log rotation time requires hour,minute,second")?;
    ensure!(
        parts.next().is_none(),
        "log rotation time requires hour,minute,second"
    );
    Ok(time)
}

fn rotation_date(now: NaiveDateTime, rotation_time: NaiveTime) -> NaiveDate {
    if now.time() < rotation_time {
        now.date().pred_opt().unwrap_or(now.date())
    } else {
        now.date()
    }
}

struct Pattern {
    parts: Vec<Part>,
    matcher: Regex,
    has_counter: bool,
}

#[derive(PartialEq, Eq)]
enum Part {
    Literal(String),
    Time(String),
    Counter(usize),
}

impl Pattern {
    fn parse(input: &str) -> Result<(Self, Regex)> {
        let mut parts = Vec::new();
        let mut matcher = String::from("^");
        let mut input = input;
        let mut has_counter = false;
        while let Some(percent) = input.find('%') {
            let literal = &input[..percent];
            matcher.push_str(&regex::escape(literal));
            parts.push(Part::Literal(literal.into()));
            input = &input[percent + 1..];
            let digits = input.bytes().take_while(u8::is_ascii_digit).count();
            let code = input[digits..]
                .chars()
                .next()
                .context("unclosed log file name placeholder")?;
            match code {
                'N' => {
                    ensure!(!has_counter, "log file name contains multiple counters");
                    has_counter = true;
                    let width: usize = if digits == 0 {
                        1
                    } else {
                        input[..digits].parse()?
                    };
                    ensure!(width <= 255, "log file counter width exceeds 255");
                    write!(matcher, "(?P<counter>[0-9]{{{},}})", width.max(1))?;
                    parts.push(Part::Counter(width));
                }
                '%' if digits == 0 => {
                    matcher.push('%');
                    parts.push(Part::Literal("%".into()));
                }
                _ if digits == 0 => {
                    let (format, width) = match code {
                        'Y' => ("%Y", 4),
                        'y' => ("%y", 2),
                        'm' => ("%m", 2),
                        'd' => ("%d", 2),
                        'H' => ("%H", 2),
                        'M' => ("%M", 2),
                        'S' => ("%S", 2),
                        'f' => ("%6f", 6),
                        _ => anyhow::bail!("invalid log file name placeholder %{code}"),
                    };
                    write!(matcher, "[0-9]{{{width}}}")?;
                    parts.push(Part::Time(format.into()));
                }
                _ => anyhow::bail!("invalid log file name placeholder %{code}"),
            }
            input = &input[digits + code.len_utf8()..];
        }
        matcher.push_str(&regex::escape(input));
        parts.push(Part::Literal(input.into()));
        let active = Regex::new(&format!("{matcher}$"))?;
        let archive = Regex::new(&format!("{matcher}(?:[0-9]{{5,}})?$"))?;
        Ok((
            Self {
                parts,
                matcher: active,
                has_counter,
            },
            archive,
        ))
    }

    fn name(&self, now: NaiveDateTime, counter: u64) -> String {
        let mut name = String::new();
        for part in &self.parts {
            match part {
                Part::Literal(text) => name.push_str(text),
                Part::Time(format) => {
                    write!(name, "{}", now.format(format)).expect("valid time format")
                }
                Part::Counter(width) => write!(name, "{counter:0width$}").expect("write string"),
            }
        }
        name
    }

    fn last_counter(&self, directory: &Path) -> io::Result<Option<u64>> {
        if !self.has_counter {
            return Ok(None);
        }
        let mut last = None;
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let counter = name
                .to_str()
                .and_then(|name| self.matcher.captures(name))
                .and_then(|captures| captures["counter"].parse::<u64>().ok());
            if entry.file_type()?.is_file() {
                last = last.max(counter);
            }
        }
        Ok(last)
    }
}

pub(super) struct Retention {
    directory: PathBuf,
    patterns: Vec<Regex>,
    max_size: u64,
}

impl Retention {
    pub(super) fn same_directory(&self, other: &Self) -> bool {
        self.directory == other.directory
    }

    pub(super) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            patterns: Vec::new(),
            max_size: u64::MAX,
        }
    }

    fn add(&mut self, pattern: Regex, max_size: u64) {
        self.patterns.push(pattern);
        self.max_size = self.max_size.min(max_size);
    }

    fn archive(&self, source: &Path, change_name: bool) -> io::Result<PathBuf> {
        if !change_name && source.parent() == Some(self.directory.as_path()) {
            return Ok(source.to_owned());
        }
        let name = source.file_name().expect("log file name").to_string_lossy();
        let preferred = self.directory.join(name.as_ref());
        if preferred != source && move_file(source, &preferred)? {
            return Ok(preferred);
        }
        for counter in 0_u64.. {
            let archive = self.directory.join(format!("{name}{counter:05}"));
            if move_file(source, &archive)? {
                return Ok(archive);
            }
        }
        unreachable!()
    }

    pub(super) fn prune(&self, active: &HashSet<PathBuf>, recent: &[PathBuf]) -> Result<()> {
        if self.max_size == u64::MAX {
            return Ok(());
        }
        let mut files = Vec::new();
        let mut total = 0_u64;
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let path = entry.path();
            if !name
                .to_str()
                .is_some_and(|name| self.patterns.iter().any(|pattern| pattern.is_match(name)))
                || active.contains(&path)
                || !entry.file_type()?.is_file()
            {
                continue;
            }
            let meta = entry.metadata()?;
            total = total.saturating_add(meta.len());
            if !recent.contains(&path) {
                files.push((
                    meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    path,
                    meta.len(),
                ));
            }
        }
        files.sort_unstable();
        for (_, path, size) in files {
            if total <= self.max_size {
                break;
            }
            fs::remove_file(&path)
                .with_context(|| format!("remove old log file {}", path.display()))?;
            total = total.saturating_sub(size);
        }
        Ok(())
    }
}

// A rotated file must never replace an existing archive.
fn move_file(source: &Path, destination: &Path) -> io::Result<bool> {
    match fs::hard_link(source, destination) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
            if !copy_archive(source, destination)? {
                return Ok(false);
            }
        }
        Err(error) => return Err(error),
    }
    if let Err(error) = fs::remove_file(source) {
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    Ok(true)
}

// Create the archive with the source access bits. The process umask still applies.
fn copy_archive(source: &Path, destination: &Path) -> io::Result<bool> {
    let mut input = File::open(source)?;
    let mut output = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(input.metadata()?.permissions().mode() & 0o777)
        .open(destination)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(error),
    };
    if let Err(error) = io::copy(&mut input, &mut output).and_then(|_| output.flush()) {
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_archive_keeps_private_access_and_never_replaces_another_archive() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let archive = directory.path().join("archive");
        fs::write(&source, b"private log").unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).unwrap();

        assert!(copy_archive(&source, &archive).unwrap());
        assert_eq!(
            fs::metadata(&archive).unwrap().permissions().mode() & 0o077,
            0
        );
        fs::write(&source, b"next log").unwrap();
        assert!(!copy_archive(&source, &archive).unwrap());
        assert_eq!(fs::read(archive).unwrap(), b"private log");
    }
}
