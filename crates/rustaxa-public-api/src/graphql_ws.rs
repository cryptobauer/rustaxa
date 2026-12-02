//! Preserve the configured GraphQL WebSocket port for existing clients.
//! The legacy daemon bound the socket without starting an upgrade handler.

use socket2::{Domain, Socket, Type};
use std::io;
use std::net::{SocketAddr, TcpListener};

/// Binds a TCP socket and leaves it in the listen state. TCP connects can
/// succeed, but the node does not accept or answer an upgrade on this port.
pub fn bind(address: SocketAddr) -> io::Result<TcpListener> {
    let socket = Socket::new(Domain::for_address(address), Type::STREAM, None)?;
    socket.set_reuse_address(true)?;
    socket.bind(&address.into())?;
    socket.listen(i32::MAX)?;
    Ok(socket.into())
}
