//! Bounded records for the daemon's existing HTTP logging channel.

use std::sync::Mutex;

const MAX_RECORDS: usize = 128;
const MAX_REQUEST_BYTES: usize = 8192;

#[derive(Default)]
pub(crate) struct Log(Mutex<Vec<(bool, String)>>);

impl Log {
    pub(crate) fn take(&self) -> Vec<(bool, String)> {
        std::mem::take(&mut *self.0.lock().expect("HTTP log queue"))
    }

    pub(super) fn request(&self, body: &[u8]) {
        let bytes = &body[..body.len().min(MAX_REQUEST_BYTES)];
        self.push(false, || {
            format!("Received: {}", String::from_utf8_lossy(bytes))
        });
    }

    pub(super) fn read_failed(&self) {
        self.push(true, || "HttpConnection connection read fail".into());
    }

    fn push(&self, error: bool, message: impl FnOnce() -> String) {
        let mut records = self.0.lock().expect("HTTP log queue");
        if records.len() < MAX_RECORDS {
            records.push((error, message()));
        }
    }
}
