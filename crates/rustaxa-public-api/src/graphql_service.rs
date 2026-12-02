//! HTTP adapter for the native GraphQL schema.

use crate::graphql::Graphql;
use crate::http::{self, Listener};
use crate::metrics::delivery::Outcome;
use crate::metrics::{Connection, Metrics};
use bytes::Bytes;
use http_body_util::Full;
use hyper::Response;
use rustaxa_execution::ProductionApplication;
use rustaxa_execution::production_owner::socket_host::ProductionNetworkHost;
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

/// Owns the enabled GraphQL sockets.
pub struct GraphqlService {
    http: Option<Listener>,
    websocket: Option<(TcpListener, SocketAddr)>,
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
        let websocket = settings.ws_port.and_then(|port| {
            let address = SocketAddr::new(settings.address, port);
            match crate::graphql_ws::bind(address).and_then(|socket| {
                let address = socket.local_addr()?;
                Ok((socket, address))
            }) {
                Ok(socket) => Some(socket),
                Err(error) => {
                    http::Service::Graphql.bind_failed("tcp", address, &error);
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
                )
            })
            .transpose()?;
        if let Some(listener) = &http {
            http::Service::Graphql.listener_ready("http", listener.address());
        }
        if let Some((_, address)) = &websocket {
            http::Service::Graphql.listener_ready("tcp", *address);
        }
        Ok(Self { http, websocket })
    }

    /// Closes both sockets and joins HTTP workers. Repeated calls do nothing.
    pub fn stop(&mut self) {
        drop(self.http.take());
        drop(self.websocket.take());
    }

    /// Returns the bound HTTP address when it is available.
    pub fn http_address(&self) -> Option<SocketAddr> {
        self.http.as_ref().map(Listener::address)
    }

    /// Returns the bound address of the TCP-only WebSocket port.
    pub fn websocket_address(&self) -> Option<SocketAddr> {
        self.websocket.as_ref().map(|(_, address)| *address)
    }
}

fn bind_http(
    address: SocketAddr,
    workers: usize,
    chain_id: u64,
    owner: &ProductionApplication,
    network: &Arc<ProductionNetworkHost>,
    metrics: Option<Arc<Metrics>>,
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
    Ok(Listener::bind_service(
        address,
        workers,
        http::Service::Graphql,
        metrics.clone(),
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
                let protocol = request
                    .extensions()
                    .get::<http::ObserveRequest>()
                    .filter(|_| response.get("errors").is_some())
                    .map(|_| http::ProtocolResult {
                        outcome: Some(Outcome::GraphqlError),
                        ..http::ProtocolResult::default()
                    });
                let mut response = Response::builder()
                    .header("Content-Type", "application/json")
                    .header("Access-Control-Allow-Origin", "*")
                    .header(
                        "Access-Control-Allow-Headers",
                        "Accept, Accept-Language, Content-Language, Content-Type",
                    )
                    .header("Connection", "close")
                    .body(Full::new(Bytes::from(response.to_string())))
                    .expect("static GraphQL response headers");
                if let Some(protocol) = protocol {
                    response.extensions_mut().insert(protocol);
                }
                response
            }
        },
    )?)
}
