use std::cell::Cell;
use std::pin::{Pin, pin};
use std::task::{Context, Poll};

use super::*;
use crate::test_events::capture;

#[test]
fn slow_session_exits_during_reads_and_writes_while_a_fast_session_continues() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for block_write in [false, true] {
        let rpc = rpc();
        let logs = capture(|| {
            runtime.block_on(async {
                let (phase, phases) = watch::channel(Phase::Running);
                let slow = SocketState::default();
                let fast = SocketState::default();
                let other = SocketState::default();
                let mut slow_session =
                    pin!(serve_messages(slow.connect(), &rpc, "", phases.clone()));
                let mut fast_session =
                    pin!(serve_messages(fast.connect(), &rpc, "", phases.clone()));
                let mut other_session = pin!(serve_messages(other.connect(), &rpc, "", phases));
                assert!(futures_util::poll!(&mut slow_session).is_pending());
                assert!(futures_util::poll!(&mut fast_session).is_pending());
                assert!(futures_util::poll!(&mut other_session).is_pending());
                assert_metrics(&rpc, 3, 0, 3);
                assert_eq!(slow.writes.get(), 1);
                assert_eq!(fast.writes.get(), 1);

                slow.blocked.set(true);
                other.blocked.set(true);
                rpc.events.observe_pending_transaction([0; 32]);
                if block_write {
                    assert!(futures_util::poll!(&mut slow_session).is_pending());
                    assert!(slow.write_blocked.get());
                } else {
                    assert!(!slow.write_blocked.get());
                }
                assert!(futures_util::poll!(&mut fast_session).is_pending());

                for index in 1..=65 {
                    rpc.events.observe_pending_transaction([index; 32]);
                    assert!(futures_util::poll!(&mut fast_session).is_pending());
                    assert_eq!(fast.writes.get(), usize::from(index) + 2);
                }
                assert!(futures_util::poll!(&mut slow_session).is_ready());
                assert!(futures_util::poll!(&mut other_session).is_ready());
                assert_metrics(&rpc, 1, 2, 3);
                rpc.events.observe_pending_transaction([66; 32]);
                assert!(futures_util::poll!(&mut fast_session).is_pending());
                assert_eq!(fast.writes.get(), 68);

                phase.send_replace(Phase::Draining);
                assert!(futures_util::poll!(&mut fast_session).is_ready());
                assert_metrics(&rpc, 0, 2, 3);
            });
        });
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].level, tracing::Level::DEBUG);
        assert_eq!(logs[0].target, "rustaxa::rpc");
        assert_eq!(logs[0].fields["event"], "websocket_subscription_lagged");
    }
}

#[test]
fn normal_session_shutdown_does_not_log_lag() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let rpc = rpc();
    let logs = capture(|| {
        runtime.block_on(async {
            let (phase, phases) = watch::channel(Phase::Running);
            let socket = SocketState::default();
            let mut session = pin!(serve_messages(socket.connect(), &rpc, "", phases));
            assert!(futures_util::poll!(&mut session).is_pending());
            assert_metrics(&rpc, 1, 0, 1);
            phase.send_replace(Phase::Draining);
            assert!(futures_util::poll!(&mut session).is_ready());
            assert_metrics(&rpc, 0, 0, 1);
        });
    });
    assert!(logs.is_empty());
}

fn assert_metrics(rpc: &Rpc, sessions: u64, lag_disconnects: u64, replies: u64) {
    let metrics = rpc.metrics.as_ref().unwrap();
    let scrape = metrics.scrape();
    for (name, count) in [
        ("rustaxa_websocket_active_sessions", sessions),
        ("rustaxa_websocket_lag_disconnects_total", lag_disconnects),
    ] {
        assert!(scrape.lines().any(|line| line == format!("{name} {count}")));
    }
    let lifecycle = metrics.delivery().request_lifecycle()[Endpoint::RpcWebSocket as usize];
    assert_eq!(lifecycle.in_flight, 0);
    assert_eq!(lifecycle.unfinished, 0);
    assert!(scrape.lines().any(|line| line
        == format!(
            "rustaxa_api_requests_total{{{},outcome=\"success\"}} {replies}",
            Endpoint::RpcWebSocket.labels(),
        )));
}

fn rpc() -> Rpc {
    Rpc {
        dispatcher: dispatcher(),
        metrics: Some(Arc::new(Metrics::default())),
        events: Arc::new(Events::default()),
        last_lag_log: Mutex::default(),
    }
}

#[derive(Default)]
struct SocketState {
    writes: Cell<usize>,
    blocked: Cell<bool>,
    write_blocked: Cell<bool>,
}

impl SocketState {
    fn connect(&self) -> Socket<'_> {
        Socket {
            state: self,
            request: Some(Message::text(
                r#"{"jsonrpc":"2.0","id":1,"method":"eth_subscribe","params":["newPendingTransactions"]}"#,
            )),
        }
    }
}

struct Socket<'a> {
    state: &'a SocketState,
    request: Option<Message>,
}

impl Stream for Socket<'_> {
    type Item = sockudo_ws::Result<Message>;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.request.take() {
            Some(request) => Poll::Ready(Some(Ok(request))),
            None => Poll::Pending,
        }
    }
}

impl Sink<Message> for Socket<'_> {
    type Error = sockudo_ws::Error;

    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        if self.state.blocked.get() {
            self.state.write_blocked.set(true);
            Poll::Pending
        } else {
            Poll::Ready(Ok(()))
        }
    }

    fn start_send(self: Pin<&mut Self>, _: Message) -> Result<(), Self::Error> {
        self.state.writes.set(self.state.writes.get() + 1);
        Ok(())
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }
}
