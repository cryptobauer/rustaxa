//! Prometheus HTTP service and cancellable sampling for the native daemon.

use crate::http;
use crate::metrics::{Connection, FinalizedBlock, Metrics, StatusSample};
use bytes::Bytes;
use flate2::write::GzEncoder;
use flate2::Compression;
use http_body_util::Full;
use hyper::{Method, Request, Response};
use rustaxa_execution::production_owner::socket_host::ProductionNetworkHost;
use rustaxa_execution::production_owner::ProductionQueryClient;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

type Finalization = (u64, [u8; 32]);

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
        )?))
    }

    /// Binds the endpoint and starts sampling. Bind or thread creation failures
    /// drop any started work and propagate to the caller.
    pub fn bind(
        address: SocketAddr,
        interval: Duration,
        owner: &rustaxa_execution::ProductionApplication,
        network: Arc<ProductionNetworkHost>,
    ) -> io::Result<Self> {
        let registry = Arc::new(Metrics::default());
        let listener = http::Listener::bind(address, 2, {
            let registry = Arc::clone(&registry);
            move |request, _| std::future::ready(scrape(Arc::clone(&registry), &request))
        })?;
        let pending_finalization = Arc::new(Mutex::new(None));
        let (wake, notifications) = mpsc::sync_channel(1);
        let poller = thread::Builder::new()
            .name("metrics-sample".into())
            .spawn({
                let registry = Arc::clone(&registry);
                let query = owner.query_client();
                let pending_finalization = Arc::clone(&pending_finalization);
                move || {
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
        Ok(Self {
            registry,
            pending_finalization,
            listener,
            wake: Some(wake),
            poller: Some(poller),
        })
    }

    /// Shares the registry for native HTTP and WebSocket request metrics.
    pub fn registry(&self) -> Arc<Metrics> {
        Arc::clone(&self.registry)
    }

    /// Records request timing from the legacy RPC transports. Label bytes
    /// that are not UTF-8 are replaced so the exposition stays valid.
    pub fn report_request(&self, request: &[u8], ip: &[u8], websocket: bool, elapsed_us: u64) {
        let connection = if websocket {
            Connection::WebSocket
        } else {
            Connection::Http
        };
        self.registry.observe_request(
            request,
            &String::from_utf8_lossy(ip),
            connection,
            Duration::from_micros(elapsed_us),
        );
    }

    /// Queues the latest committed identity. The poller reads the block
    /// after the consensus callback releases its reserved storage scope.
    pub fn observe_finalization(&self, number: u64, hash: [u8; 32]) {
        *self
            .pending_finalization
            .lock()
            .expect("metrics finalization") = Some((number, hash));
        if let Some(wake) = &self.wake {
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
    loop {
        if Instant::now() >= next_sample {
            if let Ok(status) = sample(query, network) {
                registry.update_status(status);
            }
            next_sample = Instant::now() + interval;
        }
        if finalization_retry.is_some_and(|due| Instant::now() >= due) {
            finalization_retry = (!update_finalization(query, registry, pending))
                .then(|| Instant::now() + Duration::from_millis(5));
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

fn update_finalization(
    query: &ProductionQueryClient,
    metrics: &Metrics,
    pending: &Mutex<Option<Finalization>>,
) -> bool {
    let latest = *pending.lock().expect("metrics finalization");
    let Some((number, hash)) = latest else {
        return true;
    };
    let read = || -> anyhow::Result<()> {
        let block = query.final_chain_block_by_number(number)?;
        if block.found && block.hash == hash {
            metrics.record_finalized_block(FinalizedBlock {
                number,
                transactions_count: query.transaction_count_by_block_number(number)?,
                timestamp: rustaxa_types::codec::rlp::final_chain::legacy_block_timestamp(
                    &block.header_rlp,
                )?,
            });
        }
        Ok(())
    };
    let consumed = read().is_ok();
    if consumed {
        let mut pending = pending.lock().expect("metrics finalization");
        if *pending == latest {
            *pending = None;
        }
    }
    consumed
}

fn sample(
    query: &ProductionQueryClient,
    network: &ProductionNetworkHost,
) -> anyhow::Result<StatusSample> {
    let transactions = query.transaction_pool_status()?;
    let consensus = query.consensus_live_status()?;
    let votes = query.consensus_vote_status()?;
    Ok(StatusSample {
        peers_count: network.ready_peers() as u64,
        discovered_peers_count: network.nodes()?.len() as u64,
        syncing_duration_sec: network.sync_status()?.elapsed_ms / 1000,
        queue_transactions_count: transactions.queue_size,
        gas_price: transactions
            .gas_price_bid
            .iter()
            .fold(0.0, |value, byte| value * 256.0 + f64::from(*byte)),
        pbft_period: consensus.period,
        pbft_round: consensus.round,
        pbft_step: consensus.step,
        pbft_votes_count: votes.current_node_votes.unwrap_or_default(),
    })
}

fn scrape(registry: Arc<Metrics>, request: &Request<Bytes>) -> Response<Full<Bytes>> {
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

    let plain = registry.scrape().into_bytes();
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
