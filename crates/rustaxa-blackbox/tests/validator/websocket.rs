use super::support::{connect, headers, request, rpc_result};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::net::TcpStream;

pub struct WebSocket(BufReader<TcpStream>);

impl WebSocket {
    pub fn open(port: u16) -> Result<Self> {
        let mut socket = connect(port)?;
        socket.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n")?;
        let mut socket = BufReader::new(socket);
        let (status, fields) = headers(&mut socket)?;
        ensure!(
            status == 101
                && fields
                    .iter()
                    .any(|field| field.split_once(':').is_some_and(|(name, value)| {
                        name.eq_ignore_ascii_case("sec-websocket-accept")
                            && value.trim() == "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
                    })),
            "invalid WebSocket upgrade: {status} {fields:?}"
        );
        Ok(Self(socket))
    }

    pub fn rpc(&mut self, method: &str, params: Value) -> Result<Value> {
        let payload = request(method, params).to_string().into_bytes();
        let mut mask = [0; 4];
        File::open("/dev/urandom")?.read_exact(&mut mask)?;
        let mut frame = vec![0x81];
        if payload.len() < 126 {
            frame.push(0x80 | payload.len() as u8);
        } else {
            frame.push(0xfe);
            frame.extend(u16::try_from(payload.len())?.to_be_bytes());
        }
        frame.extend(mask);
        frame.extend(
            payload
                .into_iter()
                .enumerate()
                .map(|(i, byte)| byte ^ mask[i % 4]),
        );
        self.0.get_mut().write_all(&frame)?;
        let mut header = [0; 2];
        self.0.read_exact(&mut header)?;
        ensure!(
            header[0] == 0x81 && header[1] & 0x80 == 0,
            "expected unmasked WebSocket text response"
        );
        let size = match header[1] {
            126 => {
                let mut bytes = [0; 2];
                self.0.read_exact(&mut bytes)?;
                u16::from_be_bytes(bytes) as usize
            }
            127 => {
                let mut bytes = [0; 8];
                self.0.read_exact(&mut bytes)?;
                usize::try_from(u64::from_be_bytes(bytes))?
            }
            size => size as usize,
        };
        ensure!(size <= 1024 * 1024, "WebSocket response too large");
        let mut payload = vec![0; size];
        self.0.read_exact(&mut payload)?;
        rpc_result(method, serde_json::from_slice(&payload)?)
    }
}
