//! Authenticated Taraxa frame metadata, raw LZ4 blocks, and packet assembly.

use std::io::{Read, Write};

use anyhow::{Context, Result, ensure};
use bytes::{Bytes, BytesMut};
use lz4_flex::block;
use reth_ecies::algorithm::{ECIES, FrameEgress, FrameIngress};
use rlp::{Rlp, RlpStream};

use super::{FRAME_LIMIT, FrameStats, PACKET_LIMIT};

pub(super) const COMPRESSION_THRESHOLD: usize = 500;
// Aleth allocates each compressed frame with LZ4_compressBound.
const WIRE_FRAME_LIMIT: usize = FRAME_LIMIT + FRAME_LIMIT / 255 + 16;
pub(super) const SINGLE_FRAME: [u8; 13] = [0xc1, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

pub(super) fn read_header(
    socket: &mut impl Read,
    ingress: &mut FrameIngress,
) -> Result<([u8; 13], usize)> {
    let mut header = [0; ECIES::header_len()];
    socket
        .read_exact(&mut header)
        .context("read frame header")?;
    let size = ingress
        .read_header(&mut header)
        .context("verify frame header")?;
    let metadata = header[3..16].try_into().expect("13 metadata bytes");
    Ok((metadata, size))
}

pub(super) fn read_body(
    socket: &mut impl Read,
    ingress: &mut FrameIngress,
    size: usize,
    limit: usize,
) -> Result<Vec<u8>> {
    ensure!(size <= limit, "frame length {size} exceeds {limit}");
    let mut body = vec![0; ingress.body_len()];
    socket.read_exact(&mut body).context("read frame body")?;
    ingress.read_body(&mut body).context("verify frame body")?;
    body.truncate(size);
    Ok(body)
}

pub(super) fn validate_hello_metadata(header: &[u8; 13]) -> Result<()> {
    let metadata = FrameMetadata::decode(header)?;
    ensure!(
        !metadata.compressed && metadata.sequence.unwrap_or(0) == 0 && metadata.total.is_none(),
        "invalid Hello frame metadata"
    );
    Ok(())
}

pub(super) fn write_frame(
    socket: &mut impl Write,
    egress: &mut FrameEgress,
    metadata: [u8; 13],
    body: &[u8],
) -> Result<()> {
    let mut frame =
        BytesMut::with_capacity(ECIES::header_len() + body.len().next_multiple_of(16) + 16);
    egress.write_header_with_data(&mut frame, body.len(), metadata)?;
    egress.write_body(&mut frame, body);
    socket.write_all(&frame).context("write frame")
}

pub(super) fn read_packet(
    socket: &mut impl Read,
    ingress: &mut FrameIngress,
) -> Result<(Bytes, FrameStats)> {
    let mut packet = Vec::new();
    let mut declared = None;
    let mut stats = FrameStats::default();
    loop {
        let (header, size) = read_header(socket, ingress)?;
        let metadata = FrameMetadata::decode(&header)?;
        ensure!(
            metadata.sequence.unwrap_or(0) == stats.frames,
            "out-of-order frame"
        );
        if let Some(size) = metadata.total {
            ensure!(
                stats.frames == 0 && (FRAME_LIMIT..=PACKET_LIMIT).contains(&size),
                "invalid declared packet length {size}"
            );
            declared = Some(size);
        }

        let remaining = declared.unwrap_or(FRAME_LIMIT) - packet.len();
        let max_decoded = FRAME_LIMIT.min(remaining);
        let body = if metadata.compressed {
            let encoded = read_body(socket, ingress, size, WIRE_FRAME_LIMIT)?;
            let mut output = block::decompress(&encoded, max_decoded.min(encoded.len() * 255))?;
            ensure!(!output.is_empty(), "empty compressed frame");
            output.shrink_to_fit();
            stats.compressed += 1;
            output
        } else {
            read_body(socket, ingress, size, max_decoded)?
        };
        stats.frames += 1;

        let Some(total) = declared else {
            ensure!(body.len() < FRAME_LIMIT, "missing declared packet length");
            ensure!(!body.is_empty(), "empty packet");
            return Ok((Bytes::from(body), stats));
        };
        let is_final = body.len() < FRAME_LIMIT;
        if stats.frames == 1 {
            ensure!(body.len() == FRAME_LIMIT, "short first fragment");
            packet = body;
            packet.try_reserve_exact(total - packet.len())?;
        } else {
            packet.extend_from_slice(&body);
        }
        if is_final {
            ensure!(packet.len() == total, "incorrect reassembled length");
            return Ok((Bytes::from(packet), stats));
        }
    }
}

pub(super) fn write_packet(
    socket: &mut impl Write,
    egress: &mut FrameEgress,
    id: u8,
    payload: &[u8],
) -> Result<FrameStats> {
    let size = 1 + payload.len();
    let first_len = size.min(FRAME_LIMIT);
    let mut first = Vec::with_capacity(first_len);
    first.push(id);
    first.extend_from_slice(&payload[..first_len - 1]);
    let mut remaining = &payload[first_len - 1..];

    let mut stats = FrameStats::default();
    let mut fragment = first.as_slice();
    let multiple = size >= FRAME_LIMIT;
    loop {
        let metadata = FrameMetadata {
            compressed: fragment.len() >= COMPRESSION_THRESHOLD,
            sequence: (multiple || fragment.len() >= COMPRESSION_THRESHOLD).then_some(stats.frames),
            total: (multiple && stats.frames == 0).then_some(size),
        };
        if metadata.compressed {
            write_frame(
                socket,
                egress,
                metadata.encode(),
                &block::compress(fragment),
            )?;
            stats.compressed += 1;
        } else {
            write_frame(socket, egress, metadata.encode(), fragment)?;
        }
        stats.frames += 1;
        if fragment.len() < FRAME_LIMIT {
            return Ok(stats);
        }
        let next = remaining.len().min(FRAME_LIMIT);
        (fragment, remaining) = remaining.split_at(next);
    }
}

struct FrameMetadata {
    compressed: bool,
    sequence: Option<usize>,
    total: Option<usize>,
}

impl FrameMetadata {
    fn encode(&self) -> [u8; 13] {
        if self.sequence.is_none() {
            return SINGLE_FRAME;
        }
        let mut stream = RlpStream::new_list(if self.total.is_some() { 3 } else { 2 });
        stream.append(&u8::from(self.compressed));
        stream.append(&self.sequence.expect("sequence exists"));
        if let Some(total) = self.total {
            stream.append(&total);
        }
        let encoded = stream.out();
        let mut bytes = [0; 13];
        bytes[..encoded.len()].copy_from_slice(&encoded);
        bytes
    }

    fn decode(bytes: &[u8; 13]) -> Result<Self> {
        let size = Rlp::new(bytes)
            .payload_info()
            .context("invalid or truncated frame metadata")?
            .total();
        let header = Rlp::new(&bytes[..size]);
        let fields = super::list_len(&header)?;
        ensure!((1..=3).contains(&fields), "invalid frame field count");
        let compression = header.val_at::<u8>(0)?;
        ensure!(compression <= 1, "unknown compression ID {compression}");
        Ok(Self {
            compressed: compression == 1,
            sequence: (fields >= 2).then(|| header.val_at(1)).transpose()?,
            total: (fields == 3).then(|| header.val_at(2)).transpose()?,
        })
    }
}
