use anyhow::{Context, Result};
use chrono::NaiveDateTime;
use regex::Regex;
use rustaxa_config::LogLevel;
use std::fmt::Display;
use std::io::Write;
use std::str::Chars;
use std::sync::LazyLock;

// The reference formatter parses optional arguments and uses its default
// attribute rendering because Taraxa registers no custom formatter factories.
static FIELD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?x) ^[[:space:]]* ([[:alnum:]_]+) [[:space:]]* "#,
        r#"(?: \( [[:space:]]* (?: "#,
        r#"[[:alpha:]][[:alnum:]_]* [[:space:]]* = [[:space:]]* "#,
        r#"(?:"(?:[^"\\]|\\[^\x00])*"|[[:alnum:]_+.-]+) [[:space:]]* "#,
        r#"(?: , [[:space:]]* [[:alpha:]][[:alnum:]_]* [[:space:]]* = [[:space:]]* "#,
        r#"(?:"(?:[^"\\]|\\[^\x00])*"|[[:alnum:]_+.-]+) [[:space:]]* )* "#,
        r#")? \) [[:space:]]* )? %"#,
    ))
    .expect("valid log field grammar")
});

pub(super) struct Record<'a> {
    pub(super) level: LogLevel,
    pub(super) channel: &'a str,
    pub(super) message: &'a dyn Display,
    pub(super) node: &'a str,
    pub(super) short_node: &'a str,
    pub(super) time: NaiveDateTime,
    pub(super) line: u32,
}

pub(super) struct Format(Vec<Part>);

enum Part {
    Text(Vec<u8>),
    Message,
    Channel,
    Severity,
    SeverityStr,
    TimeStamp,
    ThreadId,
    ProcessId,
    NodeId,
    ShortNodeId,
    LineId,
}

impl Format {
    pub(super) fn parse(input: &str) -> Result<Self> {
        let mut parts = Vec::new();
        let mut literal = Vec::new();
        let mut chars = input.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '%' => {
                    if !literal.is_empty() {
                        parts.push(Part::Text(std::mem::take(&mut literal)));
                    }
                    let field = FIELD
                        .captures(chars.as_str())
                        .context("invalid log format field")?;
                    let end = field.get(0).expect("matched field").end();
                    let name = field.get(1).expect("attribute name").as_str();
                    chars = chars.as_str()[end..].chars();
                    let part = match name {
                        "Message" | "_" => Part::Message,
                        "Channel" => Part::Channel,
                        "Severity" => Part::Severity,
                        "SeverityStr" => Part::SeverityStr,
                        "TimeStamp" => Part::TimeStamp,
                        "ThreadID" => Part::ThreadId,
                        "ProcessID" => Part::ProcessId,
                        "NodeId" => Part::NodeId,
                        "ShortNodeId" => Part::ShortNodeId,
                        "LineID" => Part::LineId,
                        // Attributes absent from the record produce no text.
                        _ => continue,
                    };
                    parts.push(part);
                }
                '\\' => append_escape(&mut chars, &mut literal)?,
                ch => literal.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes()),
            }
        }
        if !literal.is_empty() {
            parts.push(Part::Text(literal));
        }
        Ok(Self(parts))
    }

    pub(super) fn write(&self, record: &Record<'_>, target: &mut Vec<u8>) -> Result<()> {
        for part in &self.0 {
            match part {
                Part::Text(text) => target.extend_from_slice(text),
                Part::Message => write!(target, "{}", record.message)?,
                Part::Channel => target.extend_from_slice(record.channel.as_bytes()),
                Part::Severity => write!(target, "{}", record.level as i8)?,
                Part::SeverityStr => target.extend_from_slice(match record.level {
                    LogLevel::Silent => b"SILENT",
                    LogLevel::Error => b"ERROR",
                    LogLevel::Warning => b"WARN",
                    LogLevel::Info => b"INFO",
                    LogLevel::Debug => b"DEBUG",
                    LogLevel::Trace => b"TRACE",
                }),
                Part::TimeStamp => {
                    write!(target, "{}", record.time.format("%Y-%m-%d %H:%M:%S%.6f"))?
                }
                Part::ThreadId => {
                    // SAFETY: pthread_self takes no arguments and has no caller requirements.
                    let id = unsafe { libc::pthread_self() } as usize;
                    write!(
                        target,
                        "0x{id:0width$x}",
                        width = size_of::<libc::pthread_t>() * 2
                    )?;
                }
                Part::ProcessId => write!(target, "0x{:08x}", std::process::id())?,
                Part::NodeId => target.extend_from_slice(record.node.as_bytes()),
                Part::ShortNodeId => target.extend_from_slice(record.short_node.as_bytes()),
                Part::LineId => write!(target, "{}", record.line)?,
            }
        }
        Ok(())
    }
}

fn append_escape(input: &mut Chars<'_>, literal: &mut Vec<u8>) -> Result<()> {
    let ch = input.next().context("unclosed log format escape")?;
    let byte = match ch {
        'n' => b'\n',
        'r' => b'\r',
        't' => b'\t',
        'a' => 7,
        'b' => 8,
        'x' => {
            let tail = input.as_str();
            if let Some(value) = tail
                .get(..2)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            {
                *input = tail[2..].chars();
                value
            } else {
                b'x'
            }
        }
        '0'..='7' => {
            let mut value = (ch as u8) - b'0';
            for _ in 0..2 {
                if let Some(digit @ b'0'..=b'7') = input.as_str().bytes().next() {
                    input.next();
                    value = value.wrapping_mul(8) + (digit - b'0');
                }
            }
            value
        }
        ch => {
            literal.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
            return Ok(());
        }
    };
    literal.push(byte);
    Ok(())
}
