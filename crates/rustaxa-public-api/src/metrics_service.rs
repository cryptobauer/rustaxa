//! Prometheus HTTP service and cancellable sampling for the native daemon.

use crate::http;
use crate::metrics::delivery::WorkerKind;
use crate::metrics::validator::Collector;
use crate::metrics::{FinalizedBlock, Metrics};

use bytes::Bytes;
use flate2::Compression;
use flate2::write::GzEncoder;
use http_body_util::Full;
use hyper::{Method, Request, Response};
use rustaxa_execution::production_owner::ProductionQueryClient;
use rustaxa_execution::production_owner::socket_host::ProductionNetworkHost;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

mod sampling;

#[cfg(test)]
mod tests;

const UPDATE_DELAY_THRESHOLD: Duration = Duration::from_secs(5);
type Finalization = (u64, [u8; 32]);

#[derive(Clone, Copy, Eq, PartialEq)]
enum Update {
    Failed,
    Unchanged,
    Published,
}

#[derive(Default)]
struct UpdateDelay {
    since: Option<Instant>,
    warned: bool,
}

impl UpdateDelay {
    fn observe(&mut self, operation: &'static str, update: Update, now: Instant) {
        match update {
            Update::Failed if !self.warned => {
                let since = *self.since.get_or_insert(now);
                let elapsed = now.duration_since(since);
                if elapsed >= UPDATE_DELAY_THRESHOLD {
                    self.warned = true;
                    tracing::warn!(target: "rustaxa::metrics", event = "metrics_update_delayed",
                        operation, elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX), "Metrics update remains delayed");
                }
            }
            Update::Published => {
                if let Some(since) = self.since.take()
                    && std::mem::take(&mut self.warned)
                {
                    tracing::info!(target: "rustaxa::metrics", event = "metrics_update_resumed",
                        operation, elapsed_ms = u64::try_from(now.duration_since(since).as_millis()).unwrap_or(u64::MAX),
                        "Metrics update resumed");
                }
            }
            Update::Unchanged if !self.warned => self.since = None,
            _ => (),
        }
    }
}

/// Holds the listening socket, the sampler, and the shared scrape registry.
pub struct MetricsService {
    registry: Arc<Metrics>,
    pending_finalization: Arc<Mutex<Option<Finalization>>>,
    listener: http::Listener,
    wake: Option<mpsc::SyncSender<()>>,
    poller: Option<JoinHandle<()>>,
}

impl MetricsService {
    /// Binds metrics when settings are present. Resolve a host name to
    /// the first socket address, as the previous exposer did.
    pub fn bind_configured(
        settings: Option<(&str, u16, u16)>,
        owner: &rustaxa_execution::ProductionApplication,
        network: &Arc<ProductionNetworkHost>,
        restored_period: u64,
        log_drops: Arc<AtomicU64>,
    ) -> anyhow::Result<Option<Self>> {
        use std::net::ToSocketAddrs;
        let Some((address, port, interval_ms)) = settings else {
            return Ok(None);
        };
        let address = address.trim_start_matches('[').trim_end_matches(']');
        let address = (address, port)
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| anyhow::anyhow!("Metrics address does not resolve"))?;
        Ok(Some(Self::bind(
            address,
            Duration::from_millis(interval_ms.into()),
            owner,
            Arc::clone(network),
            restored_period,
            log_drops,
        )?))
    }

    /// Binds the endpoint and starts sampling. Bind or thread creation failures
    /// drop any started work and propagate to the caller.
    pub fn bind(
        address: SocketAddr,
        interval: Duration,
        owner: &rustaxa_execution::ProductionApplication,
        network: Arc<ProductionNetworkHost>,
        restored_period: u64,
        log_drops: Arc<AtomicU64>,
    ) -> io::Result<Self> {
        let registry = Arc::new(Metrics::default());
        registry.initialize_finalized_period(restored_period);
        registry.link_log_drops(log_drops);
        let query = owner.query_client();
        query.enable_consensus_metrics();
        registry.record_operations(query.execution_metrics(), network.sync_metrics_snapshot());
        registry.record_connection_metrics(network.connection_metrics_snapshot());
        let listener = http::Listener::bind_service(
            address,
            2,
            http::Service::Metrics,
            Some(Arc::clone(&registry)),
            {
                let registry = Arc::clone(&registry);
                move |request, remote| {
                    let local = remote.ip().to_canonical().is_loopback();
                    std::future::ready(scrape(Arc::clone(&registry), &request, local))
                }
            },
        )?;
        let pending_finalization = Arc::new(Mutex::new(None));
        let (wake, notifications) = mpsc::sync_channel(1);
        let poller = thread::Builder::new()
            .name("metrics-sample".into())
            .spawn({
                let registry = Arc::clone(&registry);
                let pending_finalization = Arc::clone(&pending_finalization);
                move || {
                    let _worker =
                        http::Worker::new(WorkerKind::MetricsSampler, Some(Arc::clone(&registry)));
                    poll_metrics(
                        &query,
                        &network,
                        &registry,
                        &pending_finalization,
                        interval,
                        notifications,
                    );
                }
            })?;
        http::Service::Metrics.listener_ready("http", listener.address());
        Ok(Self {
            registry,
            pending_finalization,
            listener,
            wake: Some(wake),
            poller: Some(poller),
        })
    }

    /// Returns the bound metrics address.
    pub fn address(&self) -> SocketAddr {
        self.listener.address()
    }

    /// Shares the registry for native HTTP and WebSocket request metrics.
    pub fn registry(&self) -> Arc<Metrics> {
        Arc::clone(&self.registry)
    }

    /// Queues the latest committed identity. The poller reads the block
    /// after the consensus callback releases its reserved storage scope.
    pub fn observe_finalization(&self, number: u64, hash: [u8; 32]) {
        if queue_finalization(&self.registry, &self.pending_finalization, number, hash)
            && let Some(wake) = &self.wake
        {
            let _ = wake.try_send(());
        }
    }

    /// Stops sampling and closes active HTTP connections before returning.
    pub fn stop(&mut self) {
        drop(self.wake.take());
        self.listener.stop();
        if let Some(poller) = self.poller.take() {
            let _ = poller.join();
        }
    }
}

impl Drop for MetricsService {
    fn drop(&mut self) {
        self.stop();
    }
}

fn poll_metrics(
    query: &ProductionQueryClient,
    network: &ProductionNetworkHost,
    registry: &Metrics,
    pending: &Mutex<Option<Finalization>>,
    interval: Duration,
    wake: mpsc::Receiver<()>,
) {
    let mut next_sample = Instant::now();
    let mut finalization_retry: Option<Instant> = None;
    let mut sampler = sampling::Sampler::default();
    let mut finalization_delay = UpdateDelay::default();
    loop {
        if Instant::now() >= next_sample {
            sampler.sample(query, network, registry);
            next_sample = Instant::now() + interval;
        }
        if finalization_retry.is_some_and(|due| Instant::now() >= due) {
            let update = update_finalization(registry, pending, |number, hash| {
                read_finalization(query, number, hash)
            });
            finalization_delay.observe("finalization", update, Instant::now());
            finalization_retry =
                (update == Update::Failed).then(|| Instant::now() + Duration::from_millis(5));
        }

        let due = finalization_retry.map_or(next_sample, |retry| next_sample.min(retry));
        match wake.recv_timeout(due.saturating_duration_since(Instant::now())) {
            Ok(()) => finalization_retry = Some(Instant::now()),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) if interval.is_zero() => thread::yield_now(),
            Err(mpsc::RecvTimeoutError::Timeout) => (),
        }
    }
}

fn queue_finalization(
    registry: &Metrics,
    pending: &Mutex<Option<Finalization>>,
    number: u64,
    hash: [u8; 32],
) -> bool {
    let mut pending = pending.lock().expect("metrics finalization");
    if !registry.advance_finalized_period(number) {
        return false;
    }
    *pending = Some((number, hash));
    true
}

fn update_finalization(
    metrics: &Metrics,
    pending: &Mutex<Option<Finalization>>,
    read: impl FnOnce(u64, [u8; 32]) -> anyhow::Result<Option<FinalizedBlock>>,
) -> Update {
    let latest = *pending.lock().expect("metrics finalization");
    let Some((number, hash)) = latest else {
        return Update::Unchanged;
    };
    let update = match read(number, hash) {
        Ok(Some(block)) => {
            metrics.record_finalized_block(block);
            Update::Published
        }
        Ok(None) => {
            metrics.record_sample_error(Collector::FinalizedDetail);
            Update::Unchanged
        }
        Err(_) => {
            metrics.record_sample_error(Collector::FinalizedDetail);
            return Update::Failed;
        }
    };
    let mut pending = pending.lock().expect("metrics finalization");
    if *pending == latest {
        *pending = None;
    }
    update
}

fn read_finalization(
    query: &ProductionQueryClient,
    number: u64,
    hash: [u8; 32],
) -> anyhow::Result<Option<FinalizedBlock>> {
    let block = query.final_chain_block_by_number(number)?;
    if !block.found || block.hash != hash {
        return Ok(None);
    }
    Ok(Some(FinalizedBlock {
        number,
        transactions_count: query.transaction_count_by_block_number(number)?,
        timestamp: rustaxa_types::codec::rlp::final_chain::legacy_block_timestamp(
            &block.header_rlp,
        )?,
    }))
}

fn scrape(registry: Arc<Metrics>, request: &Request<Bytes>, local: bool) -> Response<Full<Bytes>> {
    if request.method() == Method::GET
        && request.uri().path() == "/diagnostics/validator-signals"
        && local
        && let Some(capture) = rustaxa_types::validator_signals::write_capture()
    {
        return Response::builder()
            .header("Cache-Control", "no-store")
            .header("Content-Type", "text/plain; charset=utf-8")
            .body(Full::new(Bytes::from(capture)))
            .expect("static diagnostics response");
    }
    let started = Instant::now();
    if request.method() != Method::GET || !request.uri().path().starts_with("/metrics") {
        return Response::builder()
            .status(404)
            .header(
                "Cache-Control",
                "no-cache, no-store, must-revalidate, private, max-age=0",
            )
            .header("Expires", "0")
            .header("Pragma", "no-cache")
            .header("Content-Type", "text/plain; charset=utf-8")
            .header(
                "Date",
                httpdate::fmt_http_date(std::time::SystemTime::now()),
            )
            .header("Connection", "close")
            .body(Full::new(Bytes::from_static(
                b"Error 404: Not Found\nNot Found",
            )))
            .expect("static 404 response");
    }

    let mut metrics = registry.scrape();
    rustaxa_types::validator_signals::write_metrics(&mut metrics);
    let plain = metrics.into_bytes();
    let accepts_gzip = request
        .headers()
        .get(hyper::header::ACCEPT_ENCODING)
        .is_some_and(|value| value.as_bytes().windows(4).any(|part| part == b"gzip"));
    let compressed = accepts_gzip.then(|| gzip(&plain)).and_then(Result::ok);
    let mut response =
        Response::builder().header(hyper::header::CONTENT_TYPE, "text/plain; charset=utf-8");
    let body = match compressed {
        Some(body) => {
            response = response.header(hyper::header::CONTENT_ENCODING, "gzip");
            body
        }
        None => plain,
    };
    let size = body.len();
    let mut response = response
        .header(hyper::header::CONTENT_LENGTH, size)
        .body(Full::new(body.into()))
        .expect("static Prometheus response headers");
    response
        .extensions_mut()
        .insert(http::CloseAfterResponseSent(Arc::new(move || {
            registry.record_scrape(size, started.elapsed());
        })));
    response
}

fn gzip(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes)?;
    encoder.finish()
}
