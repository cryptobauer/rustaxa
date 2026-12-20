use super::REQUEST_LIMIT;
use bytes::{Bytes, BytesMut};
use http_body_util::{BodyExt, Limited};
use hyper::StatusCode;
use hyper::body::{Body, Incoming};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const CONNECTIONS: usize = 8192;
const ACTIVE_CONNECTIONS: usize = 3072;
pub(super) const HTTP_READ_BUFFER: usize = 32 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const SMALL_BODY: usize = 4 * 1024;
pub(super) const LARGE_BODIES: usize = 32;
pub(super) const REPLIES: usize = 64;

pub(super) struct RpcLimits {
    pub(super) connections: usize,
    pub(super) active: Semaphore,
    pub(super) io_timeout: Duration,
    pub(super) dispatch: Semaphore,
    large_bodies: Arc<Semaphore>,
    replies: Arc<Semaphore>,
}

impl RpcLimits {
    pub(super) fn new(workers: usize) -> Self {
        Self {
            connections: CONNECTIONS,
            active: Semaphore::new(ACTIVE_CONNECTIONS),
            io_timeout: IO_TIMEOUT,
            dispatch: Semaphore::new(workers),
            large_bodies: Arc::new(Semaphore::new(LARGE_BODIES)),
            replies: Arc::new(Semaphore::new(REPLIES)),
        }
    }

    // Prefetched sockets must not reserve an HTTP parser before any bytes arrive.
    pub(super) async fn begin_request(
        &self,
        stream: &tokio::net::TcpStream,
        deadline: tokio::time::Instant,
    ) -> Option<tokio::sync::SemaphorePermit<'_>> {
        tokio::time::timeout_at(deadline, async {
            if stream.peek(&mut [0]).await.ok()? == 0 {
                return None;
            }
            self.active.acquire().await.ok()
        })
        .await
        .ok()?
    }

    pub(super) async fn read(
        &self,
        body: Incoming,
        expects_continue: bool,
    ) -> Result<(Bytes, Option<OwnedSemaphorePermit>), StatusCode> {
        let length = body.size_hint().exact().map_or(REQUEST_LIMIT, |length| {
            usize::try_from(length).unwrap_or(usize::MAX)
        });
        let oversize = length > REQUEST_LIMIT;
        if oversize && expects_continue {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        let limit = length.min(REQUEST_LIMIT);
        // Reserve before polling the body. A chunked body reserves the full limit.
        tokio::time::timeout(self.io_timeout, async {
            let permit = if limit > SMALL_BODY {
                Some(
                    Arc::clone(&self.large_bodies)
                        .acquire_owned()
                        .await
                        .expect("open HTTP budget"),
                )
            } else {
                None
            };
            let mut body = Limited::new(body, limit);
            let mut data = BytesMut::with_capacity(if oversize { 0 } else { limit });
            while let Some(frame) = body.frame().await {
                let frame = frame.map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
                if !oversize && let Ok(bytes) = frame.into_data() {
                    data.extend_from_slice(&bytes);
                }
            }
            if oversize {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            Ok((data.freeze(), permit))
        })
        .await
        .unwrap_or(Err(StatusCode::REQUEST_TIMEOUT))
    }

    pub(super) async fn reply_slot(&self) -> OwnedSemaphorePermit {
        Arc::clone(&self.replies)
            .acquire_owned()
            .await
            .expect("open HTTP budget")
    }
}
