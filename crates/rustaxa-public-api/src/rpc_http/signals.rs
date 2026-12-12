//! Correlate HTTP submission and receipt measurements with the active request.

use hyper::HeaderMap;
use rustaxa_types::validator_signals::rpc::*;
use rustaxa_types::validator_signals::{
    Event, capture_enabled, metrics_enabled, monotonic_ns, record,
};
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

pub(crate) const SUBMIT: &str = "eth_sendRawTransaction";
const RECEIPT: &str = "eth_getTransactionReceipt";
const RUN_ID: &str = "x-rustaxa-run-id";
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
pub(crate) struct Trace {
    run_id: u64,
    request_id: u64,
}

impl Trace {
    pub(crate) fn dispatch<T>(self, call: impl FnOnce() -> T) -> T {
        with_request_id(self.request_id, call)
    }

    fn from_headers(headers: &HeaderMap) -> Option<Self> {
        if !capture_enabled() {
            return None;
        }
        let mut values = headers.get_all(RUN_ID).iter();
        let run_id = parse_run_id(values.next()?.as_bytes())?;
        if values.next().is_some() {
            return None;
        }
        Some(Self {
            run_id,
            request_id: NEXT_REQUEST.fetch_add(1, Relaxed),
        })
    }

    fn stage(self, stage: &'static str, at: Instant, fields: impl FnOnce(Event) -> Event) {
        record(|| {
            fields(
                Event::new("rpc", stage)
                    .number("run_id", self.run_id)
                    .number("request_id", self.request_id)
                    .number("at_ns", monotonic_ns(at)),
            )
        });
    }
}

fn parse_run_id(raw: &[u8]) -> Option<u64> {
    if raw.is_empty() || raw.len() > 20 || raw[0] == b'0' {
        return None;
    }
    raw.iter().try_fold(0_u64, |value, byte| {
        byte.is_ascii_digit()
            .then(|| value.checked_mul(10)?.checked_add(u64::from(byte - b'0')))
            .flatten()
    })
}

pub(crate) struct Connection {
    accepted: Instant,
    worker_started: Option<Instant>,
    saw_headers: bool,
}

impl Connection {
    pub(crate) fn new(accepted: Instant) -> Self {
        Self {
            accepted,
            worker_started: None,
            saw_headers: false,
        }
    }

    pub(crate) fn start(&mut self) {
        let started = Instant::now();
        CONNECTION_QUEUE.observe(0, started.duration_since(self.accepted));
        self.worker_started = Some(started);
    }

    pub(crate) fn headers(&mut self, headers: &HeaderMap, is_post: bool) -> BodyRead {
        self.saw_headers = true;
        let trace = is_post.then(|| Trace::from_headers(headers)).flatten();
        if let Some(trace) = trace {
            trace.stage("accepted", self.accepted, |event| event);
            if let Some(started) = self.worker_started {
                trace.stage("connection_worker_started", started, |event| event);
            }
            trace.stage("headers", Instant::now(), |event| event);
        }
        BodyRead {
            context: RequestContext {
                trace,
                connection_queue: self
                    .worker_started
                    .map(|started| started.duration_since(self.accepted)),
            },
            reading: is_post,
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if !self.saw_headers {
            PRE_DISPATCH_END.increment(0);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct RequestContext {
    pub(crate) trace: Option<Trace>,
    connection_queue: Option<Duration>,
}

pub(crate) struct BodyRead {
    context: RequestContext,
    reading: bool,
}

impl BodyRead {
    pub(crate) fn complete(mut self, success: bool) -> RequestContext {
        if std::mem::take(&mut self.reading) && !success {
            PRE_DISPATCH_END.increment(1);
            if let Some(trace) = self.context.trace {
                trace.stage("body_read_failed", Instant::now(), Event::incomplete);
            }
        }
        self.context
    }
}

impl Drop for BodyRead {
    fn drop(&mut self) {
        if self.reading {
            PRE_DISPATCH_END.increment(2);
            if let Some(trace) = self.context.trace {
                trace.stage("body_read_cancelled", Instant::now(), Event::incomplete);
            }
        }
    }
}

pub(crate) struct Dispatch {
    parsed: Instant,
    first: bool,
    trace: Option<Trace>,
    class: RpcClass,
    undecided: u64,
    item: usize,
}

impl Dispatch {
    pub(crate) fn new(request: Option<&Value>, context: Option<RequestContext>) -> Self {
        let parsed = Instant::now();
        let batch = request.and_then(Value::as_array);
        let method_is =
            |entry: &Value, name| entry.get("method").and_then(Value::as_str) == Some(name);
        let receipt_count = batch
            .filter(|batch| {
                !batch.is_empty() && batch.iter().all(|entry| method_is(entry, RECEIPT))
            })
            .map_or(0, Vec::len) as u64;
        let submits = request.map_or(0, |request| {
            let entries = batch.map_or_else(|| std::slice::from_ref(request), Vec::as_slice);
            entries
                .iter()
                .filter(|entry| method_is(entry, SUBMIT))
                .count() as u64
        });
        let class = if submits != 0 {
            RpcClass::Submit
        } else if receipt_count != 0 {
            RECEIPT_BATCH_SIZE.observe_value(0, receipt_count);
            RpcClass::ReceiptBatch
        } else {
            RpcClass::Other
        };
        if request.is_some()
            && let Some(queue) = context.and_then(|context| context.connection_queue)
        {
            CONNECTION_QUEUE_BY_CLASS.observe(class as usize, queue);
        }
        let trace = context.and_then(|context| context.trace);
        SUBMIT_UNFINISHED.increase(0, submits);
        SUBMIT_PARSED.add(0, submits);
        if let Some(trace) = trace {
            trace.stage("parsed", parsed, |event| {
                event
                    .label("class", class.name())
                    .number("submit_items", submits)
                    .number("receipt_items", receipt_count)
            });
        }
        Self {
            parsed,
            first: true,
            trace,
            class,
            undecided: submits,
            item: 0,
        }
    }

    pub(crate) fn next_item(&mut self, item: usize) {
        self.item = item;
    }

    pub(crate) fn method_started(&mut self) -> Instant {
        let now = Instant::now();
        if std::mem::take(&mut self.first) {
            DISPATCH_DELAY.observe(self.class as usize, now.duration_since(self.parsed));
            if let Some(trace) = self.trace {
                trace.stage("method_started", now, |event| {
                    event.label("class", self.class.name())
                });
            }
        }
        now
    }

    pub(crate) fn method_finished(&self, started: Instant) {
        ACTIVE_METHOD.observe(self.class as usize, started.elapsed());
    }

    pub(crate) fn decision(&mut self, outcome: SubmitOutcome) {
        self.undecided -= 1;
        SUBMIT_OUTCOMES.increment(outcome as usize);
        SUBMIT_UNFINISHED.decrease(0, 1);
        if let Some(trace) = self.trace {
            trace.stage("admission", Instant::now(), |event| {
                event
                    .number("item", self.item as u64)
                    .label("outcome", outcome.name())
            });
        }
    }

    pub(crate) fn reply(&self) -> Reply {
        Reply {
            built: Instant::now(),
            trace: self.trace,
            class: self.class,
        }
    }
}

impl Drop for Dispatch {
    fn drop(&mut self) {
        if self.undecided != 0 {
            SUBMIT_OUTCOMES.add(SubmitOutcome::FailedBeforeDecision as usize, self.undecided);
            SUBMIT_UNFINISHED.decrease(0, self.undecided);
            if let Some(trace) = self.trace {
                trace.stage("dispatch_ended", Instant::now(), |event| {
                    event.incomplete().number("undecided_items", self.undecided)
                });
            }
        }
    }
}

pub(crate) fn enabled() -> bool {
    metrics_enabled() || capture_enabled()
}

#[derive(Clone)]
pub(crate) struct Reply {
    built: Instant,
    trace: Option<Trace>,
    class: RpcClass,
}

impl Reply {
    fn record(self, outcome: usize) {
        let names = ["flushed", "write_failed", "unflushed"];
        REPLY_OUTCOMES.increment(self.class as usize * names.len() + outcome);
        if let Some(trace) = self.trace {
            trace.stage("reply", Instant::now(), |event| {
                let event = event
                    .label("class", self.class.name())
                    .label("outcome", names[outcome]);
                if outcome == 0 {
                    event
                } else {
                    event.incomplete()
                }
            });
        }
    }
}

pub(crate) struct PendingReply(Option<Reply>);

impl PendingReply {
    pub(crate) fn new(reply: Reply) -> Self {
        Self(Some(reply))
    }

    pub(crate) fn finish(mut self, flushed: bool) {
        if let Some(reply) = self.0.take() {
            if flushed {
                REPLY_COMPLETION.observe(reply.class as usize, reply.built.elapsed());
            }
            reply.record(usize::from(!flushed));
        }
    }
}

impl Drop for PendingReply {
    fn drop(&mut self) {
        if let Some(reply) = self.0.take() {
            reply.record(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_id_requires_canonical_nonzero_decimal() {
        assert_eq!(parse_run_id(b"17"), Some(17));
        assert_eq!(parse_run_id(b"18446744073709551615"), Some(u64::MAX));
        for invalid in [
            b"".as_slice(),
            b"0",
            b"01",
            b"+4",
            b"4 ",
            b"a4",
            b"18446744073709551616",
        ] {
            assert_eq!(parse_run_id(invalid), None);
        }
    }
}
