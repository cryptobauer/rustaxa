//! Bind the listener and initialize its packet and worker state.

use super::*;

/// Configuration for the bounded TCP host, including its authenticated identity.
pub struct HostConfig {
    /// Local TCP address. Port zero requests an available port.
    pub listen: SocketAddr,
    /// Static RLPx secret key.
    pub secret: [u8; 32],
    /// Maximum number of authenticated and handshaking sockets.
    pub max_peers: usize,
}

/// Public settings for the bounded TCP host.
pub struct SocketSettings {
    /// Local TCP address. Port zero requests an available port.
    pub listen: SocketAddr,
    /// Maximum number of authenticated and handshaking sockets.
    pub max_peers: usize,
}

impl SocketHost {
    /// Binds before returning. Invalid key, limits, or address fail before starting workers.
    pub fn bind(config: HostConfig) -> Result<Self> {
        Self::bind_with_key(
            SocketSettings {
                listen: config.listen,
                max_peers: config.max_peers,
            },
            &config.secret,
        )
    }

    /// Binds the TCP listener with a borrowed static key. The host keeps the
    /// parsed key for authentication. An invalid key or peer limit fails to bind.
    pub fn bind_with_key(settings: SocketSettings, key: &[u8; 32]) -> Result<Self> {
        ensure!(
            settings.max_peers > 0,
            "network host needs at least one peer slot"
        );
        let secret = SecretKey::from_byte_array(key).context("invalid RLPx secret")?;
        let listener = TcpListener::bind(settings.listen).context("bind RLPx listener")?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        Self::with_io(
            HostIo::Socket {
                listener,
                secret,
                local_node: crate::transport::node_id(&secret),
            },
            address,
            settings.max_peers,
        )
    }

    pub(super) fn with_io(io: HostIo, address: SocketAddr, max_peers: usize) -> Result<Self> {
        let (wake, wakeups) = sync_channel(1);
        Ok(Self {
            io,
            address,
            max_peers,
            registry: Arc::new(PeerRegistry::new()),
            deep_sync: Arc::new(AtomicBool::new(false)),
            packets: Arc::new(PacketQueue::new()?),
            packet_collector: None,
            pending: Vec::new(),
            active: HashMap::new(),
            idle_sync_writers: Vec::new(),
            deferred_writer_usage: Default::default(),
            lifecycle: VecDeque::new(),
            wake,
            wakeups,
            shutdown: SocketShutdown::default(),
            connection_metrics: ConnectionMetrics::default(),
            pressure: Arc::new(Pressure::new(PressureConfig::default())),
        })
    }
}
