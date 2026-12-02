//! Pin each event to the routing configuration used to format and queue it.

use super::{Record, output::Routes};
use rustaxa_config::LogFormat;
use std::cell::RefCell;
use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock, mpsc};
use tracing::{Event, Metadata, Subscriber, span, subscriber::Interest};
use tracing_subscriber::{
    fmt,
    layer::{Context, Layer},
    prelude::*,
};

pub(super) struct Router {
    current: RwLock<Current>,
    capacity: usize,
    dropped: Arc<AtomicU64>,
}

struct Current {
    generation: Option<Arc<Generation>>,
    stderr_format: LogFormat,
}

struct Generation {
    routes: Routes,
    sender: mpsc::SyncSender<Record>,
    dropped: Arc<AtomicU64>,
}

impl Router {
    pub(super) fn new(
        routes: Routes,
        stderr_format: LogFormat,
        capacity: usize,
    ) -> (Arc<Self>, mpsc::Receiver<Record>) {
        let dropped = Arc::new(AtomicU64::new(0));
        let (sender, receiver) = mpsc::sync_channel(capacity);
        let generation = Arc::new(Generation {
            routes,
            sender,
            dropped: Arc::clone(&dropped),
        });
        let router = Arc::new(Self {
            current: RwLock::new(Current {
                generation: Some(generation),
                stderr_format,
            }),
            capacity,
            dropped,
        });
        (router, receiver)
    }

    /// Closes the previous queue once its last admitted event finishes formatting.
    pub(super) fn replace(
        &self,
        routes: Routes,
        stderr_format: LogFormat,
    ) -> Option<mpsc::Receiver<Record>> {
        let mut current = self.current.write().expect("logging routes");
        current.generation.as_ref()?;
        let (sender, receiver) = mpsc::sync_channel(self.capacity);
        current.generation = Some(Arc::new(Generation {
            routes,
            sender,
            dropped: Arc::clone(&self.dropped),
        }));
        current.stderr_format = stderr_format;
        Some(receiver)
    }

    pub(super) fn stderr_format(&self) -> LogFormat {
        self.current.read().expect("logging routes").stderr_format
    }

    pub(super) fn is_running(&self) -> bool {
        self.current
            .read()
            .expect("logging routes")
            .generation
            .is_some()
    }

    pub(super) fn stop(&self) {
        self.current
            .write()
            .expect("logging routes")
            .generation
            .take();
    }

    pub(super) fn take_dropped(&self) -> u64 {
        self.dropped.swap(0, Ordering::Relaxed)
    }
}

pub(super) fn subscriber(router: &Arc<Router>) -> impl Subscriber + Send + Sync + use<> {
    tracing_subscriber::registry().with(RouteLayer {
        router: Arc::clone(router),
        compact: fmt::layer()
            .compact()
            .with_ansi(false)
            .with_writer(MakeQueueWriter),
        json: fmt::layer()
            .json()
            .with_ansi(false)
            .with_writer(MakeQueueWriter),
    })
}

struct RouteLayer<Compact, Json> {
    router: Arc<Router>,
    compact: Compact,
    json: Json,
}

impl<S, Compact, Json> Layer<S> for RouteLayer<Compact, Json>
where
    S: Subscriber,
    Compact: Layer<S>,
    Json: Layer<S>,
{
    fn register_callsite(&self, _: &'static Metadata<'static>) -> Interest {
        Interest::sometimes()
    }

    fn enabled(&self, meta: &Metadata<'_>, _: Context<'_, S>) -> bool {
        let current = self.router.current.read().expect("logging routes");
        current
            .generation
            .as_ref()
            .is_some_and(|generation| generation.routes.enabled(meta))
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let current = self
            .router
            .current
            .read()
            .expect("logging routes")
            .generation
            .clone();
        let Some(generation) = current else { return };
        let meta = event.metadata();
        for (format, formatter) in [
            (LogFormat::Compact, &self.compact as &dyn Layer<S>),
            (LogFormat::Json, &self.json as &dyn Layer<S>),
        ] {
            let destinations: Vec<_> = generation.routes.matches(format, meta).collect();
            if !destinations.is_empty() {
                let _restore = PendingWrite::install(Arc::clone(&generation), destinations);
                formatter.on_event(event, ctx.clone());
            }
        }
    }

    fn on_new_span(&self, attrs: &span::Attributes<'_>, id: &span::Id, ctx: Context<'_, S>) {
        // A live format change can leave spans created with the previous format.
        self.compact.on_new_span(attrs, id, ctx.clone());
        self.json.on_new_span(attrs, id, ctx);
    }

    fn on_record(&self, id: &span::Id, values: &span::Record<'_>, ctx: Context<'_, S>) {
        self.compact.on_record(id, values, ctx.clone());
        self.json.on_record(id, values, ctx);
    }
}

thread_local! {
    static PENDING_WRITE: RefCell<Option<PendingWrite>> = const { RefCell::new(None) };
}

struct PendingWrite {
    generation: Arc<Generation>,
    destinations: Vec<usize>,
}

impl PendingWrite {
    fn install(generation: Arc<Generation>, destinations: Vec<usize>) -> RestorePendingWrite {
        let next = Self {
            generation,
            destinations,
        };
        RestorePendingWrite(PENDING_WRITE.replace(Some(next)))
    }
}

/// A value's Display implementation can emit a nested event during formatting.
struct RestorePendingWrite(Option<PendingWrite>);

impl Drop for RestorePendingWrite {
    fn drop(&mut self) {
        PENDING_WRITE.replace(self.0.take());
    }
}

struct MakeQueueWriter;

impl<'a> fmt::MakeWriter<'a> for MakeQueueWriter {
    type Writer = QueueWriter;

    fn make_writer(&'a self) -> Self::Writer {
        QueueWriter {
            pending: PENDING_WRITE.take(),
            bytes: Vec::new(),
        }
    }
}

struct QueueWriter {
    pending: Option<PendingWrite>,
    bytes: Vec<u8>,
}

impl Write for QueueWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.pending.is_some() {
            self.bytes.extend_from_slice(bytes);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for QueueWriter {
    fn drop(&mut self) {
        if !self.bytes.is_empty()
            && let Some(write) = self.pending.take()
            && let Err(mpsc::TrySendError::Full(_)) = write.generation.sender.try_send(Record {
                destinations: write.destinations,
                bytes: std::mem::take(&mut self.bytes),
            })
        {
            write.generation.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}
