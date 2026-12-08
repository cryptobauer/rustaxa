use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const CAPACITY: usize = 1536;
const FINALIZATION_CAPACITY: usize = 512;
static CAPTURE: OnceLock<Capture> = OnceLock::new();

struct Capture {
    origin: Instant,
    unix_ns: u128,
    events: Mutex<History>,
    finalizations: Mutex<History>,
    dropped: AtomicU64,
}

struct History {
    events: VecDeque<(u64, Event)>,
    limit: usize,
    emitted: u64,
}

impl History {
    fn new(limit: usize) -> Self {
        Self {
            events: VecDeque::with_capacity(limit),
            limit,
            emitted: 0,
        }
    }

    fn push(&mut self, offset: u64, event: Event) {
        if self.events.len() == self.limit {
            self.events.pop_front();
        }
        self.events.push_back((offset, event));
        self.emitted += 1;
    }
}

#[derive(Clone, Copy)]
enum Value {
    Number(u64),
    Label(&'static str),
    Digest([u8; 32]),
}

#[derive(Clone)]
pub struct Event {
    component: &'static str,
    stage: &'static str,
    fields: Vec<(&'static str, Value)>,
}

impl Event {
    pub fn new(component: &'static str, stage: &'static str) -> Self {
        Self {
            component,
            stage,
            fields: Vec::new(),
        }
    }

    pub fn number(mut self, key: &'static str, value: u64) -> Self {
        self.fields.push((key, Value::Number(value)));
        self
    }

    pub fn label(mut self, key: &'static str, value: &'static str) -> Self {
        self.fields.push((key, Value::Label(value)));
        self
    }

    pub fn digest(mut self, key: &'static str, value: [u8; 32]) -> Self {
        self.fields.push((key, Value::Digest(value)));
        self
    }
}

pub fn configure_capture() {
    CAPTURE.get_or_init(|| Capture {
        origin: Instant::now(),
        unix_ns: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        events: Mutex::new(History::new(CAPACITY)),
        finalizations: Mutex::new(History::new(FINALIZATION_CAPACITY)),
        dropped: AtomicU64::new(0),
    });
}

#[inline]
pub fn capture_enabled() -> bool {
    CAPTURE.get().is_some()
}

pub fn monotonic_ns(instant: Instant) -> u64 {
    CAPTURE.get().map_or(0, |capture| {
        u64::try_from(instant.saturating_duration_since(capture.origin).as_nanos())
            .unwrap_or(u64::MAX)
    })
}

#[inline]
pub fn record(event: impl FnOnce() -> Event) {
    let Some(capture) = CAPTURE.get() else { return };
    let offset = monotonic_ns(Instant::now());
    let event = event();
    let Ok(mut events) = capture.events.try_lock() else {
        capture.dropped.fetch_add(1, Relaxed);
        return;
    };
    events.push(offset, event);
}

/// Retains durable observations in a separate history after the progress lock is released.
pub fn record_finalization(period: u64, hash: [u8; 32], observed: Instant) {
    let Some(capture) = CAPTURE.get() else { return };
    let offset = monotonic_ns(observed);
    let event = Event::new("finalization", "durable_head_advanced")
        .number("period", period)
        .digest("block", hash)
        .number("observed_ns", offset);
    capture
        .finalizations
        .lock()
        .expect("finalization capture")
        .push(offset, event);
}

pub fn write_capture() -> Option<String> {
    let capture = CAPTURE.get()?;
    let (mut events, mut emitted) = {
        let history = capture.events.lock().ok()?;
        (Vec::from(history.events.clone()), history.emitted)
    };
    {
        let history = capture.finalizations.lock().ok()?;
        events.extend(history.events.iter().cloned());
        emitted += history.emitted;
    }
    events.sort_unstable_by_key(|(offset, _)| *offset);
    let mut text = String::new();
    writeln!(
        text,
        "pid={} origin_unix_ns={} emitted={} retained={} overwritten={} dropped={}",
        std::process::id(),
        capture.unix_ns,
        emitted,
        events.len(),
        emitted.saturating_sub(events.len() as u64),
        capture.dropped.load(Relaxed),
    )
    .ok()?;
    for (offset, event) in events {
        write!(
            text,
            "monotonic_ns={offset} component={} stage={}",
            event.component, event.stage
        )
        .ok()?;
        for (key, value) in event.fields {
            write!(text, " {key}=").ok()?;
            match value {
                Value::Number(value) => write!(text, "{value}").ok()?,
                Value::Label(label) => text.push_str(label),
                Value::Digest(digest) => {
                    for byte in digest {
                        write!(text, "{byte:02x}").ok()?;
                    }
                }
            }
        }
        text.push('\n');
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_latest_records_and_counts_overwrites() {
        let mut history = History::new(2);
        for sequence in 0..=2 {
            history.push(sequence, Event::new("test", "sample"));
        }
        assert_eq!(history.emitted, 3);
        assert_eq!(history.events.len(), 2);
        assert_eq!(history.events.front().unwrap().0, 1);
        assert_eq!(history.events.back().unwrap().0, 2);
    }
}
