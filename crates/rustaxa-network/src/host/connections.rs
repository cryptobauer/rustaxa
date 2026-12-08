//! Accepts TCP sockets and turns successful RLPx handshakes into active sessions.

use std::io::ErrorKind;

use crate::transport::SessionConfig;

use super::*;

pub(super) enum HandshakeSource {
    Inbound(TcpStream),
    Outbound { peer: NodeId, address: SocketAddr },
}

impl HandshakeSource {
    fn direction(&self) -> Direction {
        match self {
            Self::Inbound(_) => Direction::Inbound,
            Self::Outbound { .. } => Direction::Outbound,
        }
    }
}

impl SocketHost {
    pub(super) fn accept_connections(&mut self) -> Result<()> {
        while self.active.len() + self.pending.len() < self.max_peers {
            let listener = match &self.io {
                HostIo::Socket { listener, .. } => listener,
                #[cfg(feature = "packet_pipeline_bench")]
                HostIo::Benchmark(_) => return Ok(()),
            };
            let (socket, _) = match listener.accept() {
                Ok(connection) => connection,
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => return Err(error).context("accept RLPx socket"),
            };
            self.connection_metrics.attempt(Direction::Inbound);
            self.start_handshake(HandshakeSource::Inbound(socket))?;
        }
        Ok(())
    }

    pub(super) fn start_handshake(&mut self, source: HandshakeSource) -> Result<()> {
        let direction = source.direction();
        let (target, socket) = match &source {
            HandshakeSource::Inbound(socket) => (
                None,
                Some(socket.try_clone().inspect_err(|_| {
                    self.connection_metrics
                        .record(direction, Outcome::SetupFailed);
                })?),
            ),
            HandshakeSource::Outbound { peer, .. } => (Some(*peer), None),
        };
        let cancel = Arc::new(Mutex::new(PendingSocket {
            stopped_at: None,
            socket,
        }));
        self.shutdown.register(&cancel).inspect_err(|_| {
            if direction == Direction::Inbound {
                self.connection_metrics
                    .record(direction, Outcome::Cancelled);
            }
        })?;
        let pending_io = cancel.clone();
        let metrics = self.connection_metrics.clone();
        let secret = match &self.io {
            HostIo::Socket { secret, .. } => *secret,
            #[cfg(feature = "packet_pipeline_bench")]
            HostIo::Benchmark(_) => unreachable!("benchmark host cannot start a handshake"),
        };
        let port = self.address.port();
        let wake = self.wake.clone();
        let worker = thread::Builder::new()
            .name("rlpx-handshake".into())
            .spawn(move || {
                let config = SessionConfig {
                    listen_port: port,
                    ..SessionConfig::default()
                };
                let result = run_handshake(source, secret, &config, &pending_io, &metrics);
                let _ = wake.try_send(());
                result
            })
            .inspect_err(|_| {
                if direction == Direction::Inbound {
                    record_failure(
                        &self.connection_metrics,
                        &cancel,
                        direction,
                        Outcome::SetupFailed,
                    );
                }
            })?;
        self.pending.push(Pending {
            cancel,
            target,
            direction,
            worker,
        });
        Ok(())
    }

    pub(super) fn start_sessions(&mut self) {
        let mut index = 0;
        while index < self.pending.len() {
            if !self.pending[index].worker.is_finished() {
                index += 1;
                continue;
            }
            let pending = self.pending.swap_remove(index);
            if let Ok(Ok(session)) = pending.worker.join() {
                self.start_session(
                    session,
                    pending.cancel,
                    pending.direction,
                    |receive, reader| {
                        thread::Builder::new()
                            .name("rlpx-reader".into())
                            .spawn(move || receive.run(reader))
                    },
                );
            }
        }
    }

    fn start_session(
        &mut self,
        session: Session,
        cancellation: Arc<Mutex<PendingSocket>>,
        direction: Direction,
        spawn_reader: impl FnOnce(SessionIngress, SessionReader) -> std::io::Result<ReaderWorker>,
    ) {
        let (info, reader, mut writer) = session.into_parts();
        if !self
            .pressure
            .may_open(info.version.into(), self.packets.len())
        {
            self.connection_metrics
                .record(direction, Outcome::PressureRefused);
            let _ = writer.send_disconnect(0x10);
            return;
        }
        let Ok(peer) = self.registry.connect_socket(info.peer) else {
            return;
        };
        let receive = self.session_ingress(peer.clone(), info.version.into());
        let alive = receive.alive.clone();
        let ready = receive.ready.clone();
        let fault_due = receive.fault_due.clone();
        let pong_due = receive.pong_due.clone();
        let processing = receive.processing.clone();
        match spawn_reader(receive, reader) {
            Ok(worker) => {
                self.active.insert(
                    peer.node,
                    Active {
                        peer: peer.clone(),
                        ready,
                        lane: info.version.into(),
                        alive,
                        fault_due,
                        processing,
                        io: ActiveIo::Socket(SocketIo {
                            direction,
                            writer: Some(writer),
                            deferred: None,
                            worker,
                            pong_due,
                            cancellation,
                        }),
                    },
                );
                self.lifecycle.push_back(HostEvent::Open(peer, info));
            }
            Err(_) => {
                self.connection_metrics
                    .record(direction, Outcome::SetupFailed);
                let _ = self.registry.disconnect_session(&peer);
            }
        }
    }
}

fn run_handshake(
    source: HandshakeSource,
    secret: SecretKey,
    config: &SessionConfig<'_>,
    pending_io: &Mutex<PendingSocket>,
    metrics: &ConnectionMetrics,
) -> Result<Session> {
    let direction = source.direction();
    let result = match source {
        HandshakeSource::Inbound(socket) => Session::accept(socket, secret, config),
        HandshakeSource::Outbound { peer, address } => {
            metrics.attempt(direction);
            let socket =
                TcpStream::connect_timeout(&address, Duration::from_secs(2)).inspect_err(|_| {
                    record_failure(metrics, pending_io, direction, Outcome::TcpDialFailed)
                })?;
            let setup: Result<()> = (|| {
                let mut pending = pending_io.lock().expect("handshake cancellation lock");
                ensure!(pending.stopped_at.is_none(), "host stopped during TCP dial");
                pending.socket = Some(socket.try_clone()?);
                Ok(())
            })();
            setup.inspect_err(|_| {
                record_failure(metrics, pending_io, direction, Outcome::SetupFailed)
            })?;
            Session::connect(socket, secret, peer, config)
        }
    };
    if result.is_ok() {
        metrics.record(direction, Outcome::Authenticated);
    } else {
        record_failure(metrics, pending_io, direction, Outcome::HandshakeFailed);
    }
    result
}

fn record_failure(
    metrics: &ConnectionMetrics,
    pending_io: &Mutex<PendingSocket>,
    direction: Direction,
    outcome: Outcome,
) {
    let pending = pending_io.lock().expect("handshake cancellation lock");
    metrics.record(
        direction,
        if pending.stopped_at.is_some() {
            Outcome::Cancelled
        } else {
            outcome
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_start_failure_after_authentication_releases_the_session() {
        let mut host = SocketHost::bind(HostConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            secret: [1; 32],
            max_peers: 1,
        })
        .unwrap();
        let remote_secret = SecretKey::from_byte_array(&[2; 32]).unwrap();
        let remote = crate::transport::node_id(&remote_secret);
        let local = crate::transport::node_id(&SecretKey::from_byte_array(&[1; 32]).unwrap());
        let socket = TcpStream::connect(host.address()).unwrap();
        let dial = thread::spawn(move || {
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            Session::connect(socket, remote_secret, local, &SessionConfig::default()).unwrap()
        });
        host.accept_connections().unwrap();
        let pending = host.pending.pop().unwrap();
        let session = pending.worker.join().unwrap().unwrap();
        let _remote_session = dial.join().unwrap();
        host.start_session(session, pending.cancel, pending.direction, |_, _| {
            Err(std::io::ErrorKind::WouldBlock.into())
        });
        let snapshot = host.connection_metrics().snapshot();
        assert_eq!(
            snapshot.inbound,
            ConnectionDirectionMetrics {
                attempts: 1,
                authenticated: 1,
                setup_failed: 1,
                ..Default::default()
            }
        );
        assert_eq!(snapshot.outbound, ConnectionDirectionMetrics::default());
        assert_eq!(host.registry.connected(remote).unwrap(), None);
        assert!(host.active.is_empty());
        assert!(host.lifecycle.is_empty());
    }
}
