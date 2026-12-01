//! HTTP adapter for the native GraphQL schema.

use crate::graphql::Graphql;
use crate::http::{self, Listener};
use crate::metrics::{Connection, Metrics};
use bytes::Bytes;
use http_body_util::Full;
use hyper::Response;
use rustaxa_execution::production_owner::socket_host::ProductionNetworkHost;
use rustaxa_execution::ProductionApplication;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::Instant;

/// Immutable socket and chain inputs for the GraphQL service.
#[derive(serde::Deserialize)]
pub struct GraphqlSettings {
    pub address: IpAddr,
    pub http_port: Option<u16>,
    pub ws_port: Option<u16>,
    pub workers: usize,
    pub chain_id: u64,
}

/// Owns the enabled GraphQL sockets and their bounded daemon log queue.
pub struct GraphqlService {
    http: Option<Listener>,
    websocket: Option<TcpListener>,
    logs: Arc<http::Log>,
}

impl GraphqlService {
    /// Starts GraphQL only when the enabled plugin supplies options.
    pub fn bind_configured(
        settings: &str,
        owner: &ProductionApplication,
        network: &Arc<ProductionNetworkHost>,
        metrics: Option<Arc<Metrics>>,
    ) -> anyhow::Result<Option<Self>> {
        if settings.is_empty() {
            return Ok(None);
        }
        let settings = serde_json::from_str(settings)?;
        Self::start(settings, owner, network, metrics).map(Some)
    }

    /// Binds the configured ports. The WebSocket port keeps its original
    /// TCP-only behavior. HTTP bind or schema errors fail startup.
    pub fn start(
        settings: GraphqlSettings,
        owner: &ProductionApplication,
        network: &Arc<ProductionNetworkHost>,
        metrics: Option<Arc<Metrics>>,
    ) -> anyhow::Result<Self> {
        let logs = Arc::new(http::Log::default());
        let websocket = settings.ws_port.and_then(|port| {
            match crate::graphql_ws::bind(SocketAddr::new(settings.address, port)) {
                Ok(socket) => Some(socket),
                Err(error) => {
                    eprintln!("Cannot listen on the GraphQL WebSocket port: {error}");
                    None
                }
            }
        });
        let http = settings
            .http_port
            .map(|port| {
                bind_http(
                    SocketAddr::new(settings.address, port),
                    settings.workers,
                    settings.chain_id,
                    owner,
                    network,
                    metrics,
                    Arc::clone(&logs),
                )
            })
            .transpose()?;
        Ok(Self {
            http,
            websocket,
            logs,
        })
    }

    /// Closes both sockets and joins HTTP workers. Completed records remain
    /// available through `take_http_logs`. Repeated calls do nothing.
    pub fn stop(&mut self) {
        drop(self.http.take());
        drop(self.websocket.take());
    }

    /// Transfers completed request records to the daemon logging sink.
    pub fn take_http_logs(&self) -> Vec<(bool, String)> {
        self.logs.take()
    }
}

fn bind_http(
    address: SocketAddr,
    workers: usize,
    chain_id: u64,
    owner: &ProductionApplication,
    network: &Arc<ProductionNetworkHost>,
    metrics: Option<Arc<Metrics>>,
    logs: Arc<http::Log>,
) -> anyhow::Result<Listener> {
    let schema = Arc::new(Graphql::new(
        chain_id,
        owner.query_client(),
        {
            let owner = owner.clone();
            move |signed| {
                let report = owner
                    .submit_public_transaction_from_native_state(signed.to_vec())
                    .map_err(|error| error.to_string())?;
                let hash = report.transaction_hash.into();
                if report.accepted {
                    Ok(hash)
                } else {
                    Err(report.message)
                }
            }
        },
        {
            let network = Arc::downgrade(network);
            move || {
                network
                    .upgrade()?
                    .best_peer()
                    .ok()
                    .flatten()
                    .map(|peer| peer.chain_size)
            }
        },
    )?);
    Ok(Listener::bind_with_log(
        address,
        workers,
        Some(Arc::clone(&logs)),
        move |request, remote| {
            let schema = Arc::clone(&schema);
            let metrics = metrics.clone();
            async move {
                let started = Instant::now();
                let response = schema
                    .execute(
                        request
                            .headers()
                            .get(hyper::header::CONTENT_TYPE)
                            .and_then(|value| value.to_str().ok()),
                        request.body(),
                    )
                    .await;
                if let Some(metrics) = metrics {
                    let ip = http::client_ip(&request, remote);
                    metrics.observe_request(
                        request.body(),
                        &ip,
                        Connection::Http,
                        started.elapsed(),
                    );
                }
                Response::builder()
                    .header("Content-Type", "application/json")
                    .header("Access-Control-Allow-Origin", "*")
                    .header(
                        "Access-Control-Allow-Headers",
                        "Accept, Accept-Language, Content-Language, Content-Type",
                    )
                    .header("Connection", "close")
                    .body(Full::new(Bytes::from(response.to_string())))
                    .expect("static GraphQL response headers")
            }
        },
    )?)
}
