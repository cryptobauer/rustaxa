//! Absolute deadlines for partial TCP reads and writes.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

pub(super) struct DeadlineIo<'a> {
    socket: &'a mut TcpStream,
    timeout: Duration,
    deadline: Option<Instant>,
}

impl<'a> DeadlineIo<'a> {
    pub(super) fn new(socket: &'a mut TcpStream, timeout: Duration) -> io::Result<Self> {
        Ok(Self {
            socket,
            timeout,
            deadline: Some(deadline(timeout)?),
        })
    }

    pub(super) fn after_first_read(socket: &'a mut TcpStream, timeout: Duration) -> Self {
        Self {
            socket,
            timeout,
            deadline: None,
        }
    }

    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .and_then(|deadline| deadline.checked_duration_since(Instant::now()))
            .filter(|duration| !duration.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "RLPx operation timed out"))
    }
}

fn deadline(timeout: Duration) -> io::Result<Instant> {
    Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid RLPx timeout"))
}

impl Read for DeadlineIo<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.deadline.is_some() {
            self.socket.set_read_timeout(Some(self.remaining()?))?;
            return self.socket.read(buf);
        }

        let size = self.socket.read(buf)?;
        if size != 0 {
            self.deadline = Some(deadline(self.timeout)?);
        }
        Ok(size)
    }
}

impl Write for DeadlineIo<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}
