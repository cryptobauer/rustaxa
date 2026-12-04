//! Parses bounded detail requests and runs their reads off the HTTP worker.

use bytes::Bytes;
use http_body_util::Full;
use hyper::{Response, StatusCode, Uri};
use rustaxa_types::dashboard::{DetailRequest, DetailStatus, Page};
use serde::Serialize;
use serde_json::Value;
use std::{
    io::{self, Write},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{Semaphore, oneshot};

const READER_LIMIT: usize = 2;
const RESPONSE_LIMIT: usize = 256 * 1024;
const REQUEST_LIMIT: usize = 160;
const WAIT_LIMIT: Duration = Duration::from_secs(4);

type Reply = Response<Full<Bytes>>;
type Query = dyn Fn(DetailRequest) -> anyhow::Result<(DetailStatus, Value)> + Send + Sync;

pub(super) struct Reader {
    slots: Arc<Semaphore>,
    query: Arc<Query>,
}

impl Reader {
    pub(super) fn new(
        query: impl Fn(DetailRequest) -> anyhow::Result<(DetailStatus, Value)> + Send + Sync + 'static,
    ) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(READER_LIMIT)),
            query: Arc::new(query),
        }
    }

    pub(super) async fn reply(&self, uri: &Uri) -> Reply {
        let Some(request) = parse(uri) else {
            return short(StatusCode::BAD_REQUEST, br#"{"status":"invalid"}"#);
        };
        let Ok(slot) = Arc::clone(&self.slots).try_acquire_owned() else {
            return busy();
        };
        let query = Arc::clone(&self.query);
        let (send, receive) = oneshot::channel();
        // Keep the slot until the worker exits, even if the client disconnects.
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            if send.is_closed() {
                return;
            }
            let result = query(request);
            if send.is_closed() {
                return;
            }
            let reply = match result {
                Ok((status, data)) => encode(status, data),
                Err(error) => {
                    tracing::debug!(target: "rustaxa::validator", %error, "Dashboard detail read failed");
                    read_failure()
                }
            };
            let _ = send.send(reply);
        });
        match tokio::time::timeout(WAIT_LIMIT, receive).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => read_failure(),
            Err(_) => busy(),
        }
    }
}

fn parse(uri: &Uri) -> Option<DetailRequest> {
    if uri.path_and_query()?.as_str().len() > REQUEST_LIMIT {
        return None;
    }
    let mut path = uri.path().strip_prefix("/detail/")?.split('/');
    let resource = path.next()?;
    let key = path.next()?;
    let section = path.next();
    if path.next().is_some() {
        return None;
    }
    let query = uri.query();
    match (resource, section) {
        ("dag", None) => Some(DetailRequest::Dag {
            hash: hex_key(key)?,
            page: page(query)?,
        }),
        ("period", None) => {
            let target = match query {
                Some(query) => Some(hex_key(query.strip_prefix("target=")?)?),
                None => None,
            };
            Some(DetailRequest::Period {
                period: number(key)?,
                target,
            })
        }
        ("period", Some("dag")) => Some(DetailRequest::PeriodDag {
            period: number(key)?,
            page: page(query)?,
        }),
        ("period", Some("execution")) => Some(DetailRequest::Execution {
            period: number(key)?,
            page: page(query)?,
        }),
        ("period", Some("certificate")) => Some(DetailRequest::Certificate {
            period: number(key)?,
            page: page(query)?,
        }),
        ("transaction", None) => Some(DetailRequest::Transaction {
            hash: hex_key(key)?,
            page: page(query)?,
        }),
        ("balance", Some(address)) if query.is_none() => Some(DetailRequest::Balance {
            period: number(key)?,
            address: hex_key(address)?,
        }),
        _ => None,
    }
}

fn number<T: std::str::FromStr>(key: &str) -> Option<T> {
    if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    key.parse().ok()
}

pub(super) fn hex_key<const N: usize>(key: &str) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    hex::decode_to_slice(key.strip_prefix("0x")?, &mut bytes).ok()?;
    Some(bytes)
}

fn page(query: Option<&str>) -> Option<Page> {
    let (mut offset, mut limit) = (None, None);
    if let Some(query) = query {
        for field in query.split('&') {
            let (key, value) = field.split_once('=')?;
            match key {
                "offset" if offset.is_none() => offset = Some(number(value)?),
                "limit" if limit.is_none() => limit = Some(number(value)?),
                _ => return None,
            }
        }
    }
    let page = Page {
        offset: offset.unwrap_or(0),
        limit: limit.unwrap_or(Page::DEFAULT_LIMIT),
    };
    page.is_valid().then_some(page)
}

#[derive(Serialize)]
struct Envelope {
    status: &'static str,
    data: Value,
}

struct BoundedBytes(Vec<u8>);

impl Write for BoundedBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > RESPONSE_LIMIT - self.0.len() {
            return Err(io::Error::other("detail response exceeds limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(status: DetailStatus, data: Value) -> Reply {
    if status == DetailStatus::TooLarge {
        return short(StatusCode::PAYLOAD_TOO_LARGE, br#"{"status":"too_large"}"#);
    }
    if status == DetailStatus::Busy {
        return busy();
    }
    encode_bounded(StatusCode::OK, status.label(), data)
        .unwrap_or_else(|| short(StatusCode::PAYLOAD_TOO_LARGE, br#"{"status":"too_large"}"#))
}

pub(super) fn encode_bounded(
    http_status: StatusCode,
    status: &'static str,
    data: Value,
) -> Option<Reply> {
    let mut writer = BoundedBytes(Vec::new());
    serde_json::to_writer(&mut writer, &Envelope { status, data }).ok()?;
    Some(response(http_status, Bytes::from(writer.0)))
}

fn busy() -> Reply {
    short(StatusCode::SERVICE_UNAVAILABLE, br#"{"status":"busy"}"#)
}

fn read_failure() -> Reply {
    short(StatusCode::INTERNAL_SERVER_ERROR, br#"{"status":"error"}"#)
}

pub(super) fn short(status: StatusCode, body: &'static [u8]) -> Reply {
    response(status, Bytes::from_static(body))
}

fn response(status: StatusCode, body: Bytes) -> Reply {
    super::response_builder()
        .status(status)
        .header("Content-Type", "application/json")
        .body(Full::new(body))
        .expect("static response headers")
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    #[test]
    fn validates_keys_and_page_before_reading() {
        let request = |uri: &str| parse(&uri.parse().unwrap());
        assert_eq!(
            request("/detail/period/12/execution?limit=50&offset=1000000"),
            Some(DetailRequest::Execution {
                period: 12,
                page: Page {
                    offset: Page::MAX_OFFSET,
                    limit: Page::MAX_LIMIT
                }
            },)
        );
        assert_eq!(
            request("/detail/period/0/certificate"),
            Some(DetailRequest::Certificate {
                period: 0,
                page: Page {
                    offset: 0,
                    limit: Page::DEFAULT_LIMIT
                }
            },)
        );
        let hash = "ab".repeat(32);
        assert_eq!(
            request(&format!("/detail/period/12?target=0x{hash}")),
            Some(DetailRequest::Period {
                period: 12,
                target: Some([0xab; 32])
            },)
        );
        for uri in [
            "/detail/period/12/dag?limit=51",
            "/detail/period/12/dag?limit=0",
            "/detail/period/12/dag?limit=1&limit=2",
            "/detail/period/12/dag?offset=1000001",
            "/detail/period/12?limit=1",
            "/detail/period/18446744073709551616",
            "/detail/period/+3",
            "/detail/period/1/certificate/",
            "/detail/period/12?target=0x1234",
            "/detail/dag/0x1234",
        ] {
            assert_eq!(request(uri), None, "{uri}");
        }
    }

    #[tokio::test]
    async fn detail_reads_reject_overflow_and_cap_encoded_responses() {
        let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = Arc::new(std::sync::Barrier::new(READER_LIMIT + 1));
        let reader = Arc::new(Reader::new({
            let gate = Arc::clone(&gate);
            move |_| {
                started_tx.send(()).unwrap();
                gate.wait();
                Ok((
                    DetailStatus::Available,
                    Value::String("x".repeat(RESPONSE_LIMIT)),
                ))
            }
        }));
        let mut jobs = Vec::new();
        for _ in 0..READER_LIMIT {
            let reader = Arc::clone(&reader);
            jobs.push(tokio::spawn(async move {
                reader.reply(&"/detail/period/1".parse().unwrap()).await
            }));
            started_rx.recv().await.unwrap();
        }
        assert_eq!(
            reader
                .reply(&"/detail/period/2".parse().unwrap())
                .await
                .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        gate.wait();
        for job in jobs {
            let reply = job.await.unwrap();
            assert_eq!(reply.status(), StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(reply.headers()["Cache-Control"], "no-store");
            assert_eq!(
                reply.into_body().collect().await.unwrap().to_bytes(),
                r#"{"status":"too_large"}"#
            );
        }
    }
}
