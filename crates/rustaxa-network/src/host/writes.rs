//! Writes packets through the ordered writer of an exact peer session.

use std::time::Instant;

use rustaxa_types::validator_signals::network::RelayTiming;

use super::*;

impl SocketHost {
    /// Writes the complete packet through the ordered writer of the exact session.
    ///
    /// Missing or replaced sessions return errors. A deferred write holds
    /// the writer until the host takes its result. A send during that time
    /// returns `WouldBlock`. An I/O failure closes the writer.
    pub fn send(&mut self, peer: &PeerRef, kind: PacketType, payload: &[u8]) -> Result<()> {
        self.send_with_status(peer, kind, payload).1
    }

    /// Returns the local writer outcome and send result. An expired session has no writer outcome.
    pub fn send_with_status(
        &mut self,
        peer: &PeerRef,
        kind: PacketType,
        payload: &[u8],
    ) -> (Option<PacketWriteOutcome>, Result<()>) {
        self.send_observed_with_status(peer, kind, payload, None)
    }

    /// Measures a retained relay at the same local writer boundary as an ordinary send.
    pub fn send_observed_with_status(
        &mut self,
        peer: &PeerRef,
        kind: PacketType,
        payload: &[u8],
        relay: Option<RelayTiming>,
    ) -> (Option<PacketWriteOutcome>, Result<()>) {
        if !self.is_live(peer) {
            return (
                None,
                Err(anyhow::anyhow!("network send target session expired")),
            );
        }
        let session = self.active.get_mut(&peer.node).expect("live session");
        #[cfg(not(feature = "packet_pipeline_bench"))]
        let ActiveIo::Socket(socket) = &mut session.io;
        #[cfg(feature = "packet_pipeline_bench")]
        let socket = match &mut session.io {
            ActiveIo::Socket(socket) => socket,
            ActiveIo::Benchmark(benchmark) => {
                let HostIo::Benchmark(writer) = &mut self.io else {
                    unreachable!("benchmark session on a socket host");
                };
                return benchmark.send(writer, kind, payload);
            }
        };
        let Some(writer) = &mut socket.writer else {
            return (
                Some(PacketWriteOutcome::Rejected),
                Err(std::io::Error::from(std::io::ErrorKind::WouldBlock).into()),
            );
        };
        let started = relay.as_ref().map(|_| Instant::now());
        let (outcome, result) = writer.send_packet_with_status(kind, payload);
        if let (Some(relay), Some(started)) = (relay, started) {
            let completed = Instant::now();
            relay.writing(started);
            if outcome != PacketWriteOutcome::Rejected {
                relay.completed(started, completed);
            }
        }
        if outcome == PacketWriteOutcome::Written
            && let Some(collector) = &self.packet_collector
        {
            collector.outbound(session.lane, kind);
        }
        (Some(outcome), result.map(|_| ()))
    }
}
