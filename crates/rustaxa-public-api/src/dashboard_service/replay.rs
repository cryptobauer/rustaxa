//! Worker admission and cancellation for explicit dashboard replay requests.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{Response, StatusCode, Uri};
use rustaxa_types::dashboard_replay::{ReplayKey, ReplayKind, ReplayStatus};
use serde_json::{Value, json};
use tokio::sync::{Semaphore, oneshot};

use super::detail::{encode_bounded, hex_key, short};

const WORK_LIMIT: Duration = Duration::from_secs(2);
const WAIT_LIMIT: Duration = Duration::from_secs(3);
const REQUEST_LIMIT: usize = 160;

type Reply = Response<Full<Bytes>>;
type Query = dyn Fn(ReplayKey, ReplayKind, &(dyn Fn() -> bool + Sync)) -> anyhow::Result<(ReplayStatus, Value)>
    + Send
    + Sync;

/// One private replay worker per dashboard listener, with no request queue.
pub(super) struct ReplayReader {
    permit: Arc<Semaphore>,
    query: Arc<Query>,
}

impl ReplayReader {
    pub(super) fn new(
        query: impl Fn(
            ReplayKey,
            ReplayKind,
            &(dyn Fn() -> bool + Sync),
        ) -> anyhow::Result<(ReplayStatus, Value)>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            permit: Arc::new(Semaphore::new(1)),
            query: Arc::new(query),
        }
    }

    pub(super) async fn reply(&self, uri: &Uri) -> Reply {
        let Some((key, kind)) = parse(uri) else {
            return short(StatusCode::BAD_REQUEST, br#"{"status":"invalid"}"#);
        };
        let Ok(permit) = Arc::clone(&self.permit).try_acquire_owned() else {
            return status(ReplayStatus::Busy);
        };
        let query = Arc::clone(&self.query);
        let deadline = Instant::now() + WORK_LIMIT;
        let (send, receive) = oneshot::channel();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let keep_running = || !send.is_closed() && Instant::now() < deadline;
            let result = if keep_running() {
                query(key, kind, &keep_running)
            } else {
                Ok((ReplayStatus::Cancelled, Value::Null))
            };
            let response = if !keep_running() {
                status(ReplayStatus::Cancelled)
            } else {
                match result {
                    Ok((
                        state @ (ReplayStatus::Complete | ReplayStatus::Truncated),
                        Value::Object(mut data),
                    )) => {
                        data.insert("key".into(), json!({
                            "block_hash": format!("0x{}", hex::encode(key.block_hash)),
                            "transaction_hash": format!("0x{}", hex::encode(key.transaction_hash)),
                            "index": key.index.to_string(),
                        }));
                        encode_bounded(StatusCode::OK, state.label(), Value::Object(data))
                            .unwrap_or_else(|| status(ReplayStatus::Failed))
                    }
                    Ok((ReplayStatus::Complete | ReplayStatus::Truncated, _)) => {
                        status(ReplayStatus::Failed)
                    }
                    Ok((state, _)) => status(state),
                    Err(error) => {
                        tracing::debug!(target: "rustaxa::validator", %error, "Dashboard replay failed");
                        status(ReplayStatus::Failed)
                    }
                }
            };
            let _ = send.send(response);
        });

        match tokio::time::timeout(WAIT_LIMIT, receive).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => status(ReplayStatus::Failed),
            Err(_) => status(ReplayStatus::Cancelled),
        }
    }
}

fn parse(uri: &Uri) -> Option<(ReplayKey, ReplayKind)> {
    if uri.query().is_some() || uri.path().len() > REQUEST_LIMIT {
        return None;
    }
    let mut fields = uri.path().strip_prefix("/replay/")?.split('/');
    let kind = match fields.next()? {
        "trace" => ReplayKind::Trace,
        "state" => ReplayKind::State,
        _ => return None,
    };
    let block_hash = hex_key(fields.next()?)?;
    let transaction_hash = hex_key(fields.next()?)?;
    let index_text = fields.next()?;
    if !index_text.bytes().all(|byte| byte.is_ascii_digit()) || fields.next().is_some() {
        return None;
    }
    let index = index_text.parse().ok()?;
    Some((
        ReplayKey {
            block_hash,
            transaction_hash,
            index,
        },
        kind,
    ))
}

fn status(state: ReplayStatus) -> Reply {
    let code = if state == ReplayStatus::Busy {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    encode_bounded(code, state.label(), Value::Null).expect("bounded static replay outcome")
}

#[cfg(test)]
mod tests;
