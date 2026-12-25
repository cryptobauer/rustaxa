//! Reuse small durable values and verified accounts within an isolated transition.

use super::{ConcreteAccountRecord, ConcreteRead, ConcreteStateIdentity, PreparedConcreteState};

use std::cell::RefCell;

#[derive(Default)]
pub(super) struct VersionProbe {
    rows: RefCell<[Option<Row>; 16]>,
    extra: Vec<RefCell<[Option<Row>; 16]>>,
}

struct Row {
    prefix: [u8; 32],
    bytes: [u8; 64],
    length: usize,
}

impl VersionProbe {
    pub(super) fn for_accounts(count: usize) -> Self {
        let mut probe = Self::default();
        // Only large preparations need more than one set. Bound the
        // additional space independently of the number of changed accounts.
        if count > 16 {
            probe.extra.resize_with(15, Default::default);
        }
        probe
    }
    fn set(&self, prefix: &[u8; 32]) -> &RefCell<[Option<Row>; 16]> {
        self.extra
            .get(usize::from(prefix[1] & 15))
            .unwrap_or(&self.rows)
    }

    // Siblings can share prefix nibbles. Probe all 16 slots before
    // evicting a value that another proof in this preparation can use.
    fn slot(rows: &[Option<Row>; 16], prefix: &[u8; 32]) -> usize {
        let first = usize::from(prefix[0] & 15);
        (0..16)
            .map(|offset| (first + offset) & 15)
            .find(|&i| rows[i].as_ref().is_none_or(|entry| entry.prefix == *prefix))
            .unwrap_or(first)
    }

    pub(super) fn get(&self, prefix: &[u8; 32]) -> Option<Vec<u8>> {
        let rows = self.set(prefix).borrow();
        let row = rows[Self::slot(&rows, prefix)].as_ref()?;
        (row.prefix == *prefix).then(|| row.bytes[..row.length].to_vec())
    }

    pub(super) fn remember(&self, prefix: [u8; 32], value: &[u8]) {
        let mut bytes = [0; 64];
        if value.len() <= bytes.len() {
            bytes[..value.len()].copy_from_slice(value);
            let mut rows = self.set(&prefix).borrow_mut();
            let slot = Self::slot(&rows, &prefix);
            rows[slot] = Some(Row {
                prefix,
                bytes,
                length: value.len(),
            });
        }
    }
}

// Only an isolated transition owns this probe. It borrows the lifecycle,
// so the owner cannot publish, reopen or change the database during a read.
// An external write invalidates the account rows and proofs. The descriptor
// is only an encoding of the prior and must match every fresh read.
pub(super) struct TransitionVersions {
    prior: super::ConcreteStateIdentity,
    sequence: u64,
    descriptor: Vec<u8>,
    accounts: VersionProbe,
    verified: RefCell<Vec<VerifiedAccount>>,
    proven: Option<((u64, u64), ConcreteStateIdentity)>,
    #[cfg(test)]
    pub(super) post_hits: std::cell::Cell<usize>,
    #[cfg(test)]
    pub(super) hits: std::cell::Cell<usize>,
}

struct VerifiedAccount {
    token: (u64, u64),
    identity: ConcreteStateIdentity,
    address: [u8; 20],
    account: ConcreteRead<ConcreteAccountRecord>,
}

impl TransitionVersions {
    pub(super) fn new(writer: &super::ConcreteStateWriter) -> Self {
        Self {
            prior: writer.prior,
            descriptor: super::encode_descriptor(writer.prior),
            sequence: writer.db.latest_sequence_number(),
            accounts: VersionProbe::for_accounts(256),
            proven: None,
            verified: RefCell::new(Vec::with_capacity(2)),
            #[cfg(test)]
            post_hits: Default::default(),
            #[cfg(test)]
            hits: Default::default(),
        }
    }

    pub(super) fn accounts(&self, writer: &super::ConcreteStateWriter) -> Option<&VersionProbe> {
        self.is_current(writer).then_some(&self.accounts)
    }

    fn is_current(&self, writer: &super::ConcreteStateWriter) -> bool {
        self.prior == writer.prior && self.sequence == writer.db.latest_sequence_number()
    }

    pub(super) fn record_phase(&mut self, prepared: &PreparedConcreteState) {
        self.proven = Some((prepared.token(), prepared.next_identity()));
    }

    // The isolated writer proved the changed accounts against this exact root
    // before sealing the phase. Do not scan a large change set for each read.
    pub(super) fn changed(
        &self,
        writer: &super::ConcreteStateWriter,
        prepared: &PreparedConcreteState,
        address: [u8; 20],
    ) -> Option<ConcreteRead<ConcreteAccountRecord>> {
        let rows = prepared.changed_accounts();
        if rows.len() > 2 || self.proven != Some((prepared.token(), prepared.next_identity())) {
            return None;
        }
        let (_, account) = rows.iter().find(|(key, _)| *key == address)?;
        if !self.is_current(writer) {
            return None;
        }
        #[cfg(test)]
        self.post_hits.set(self.post_hits.get() + 1);
        Some(account.clone())
    }

    pub(super) fn remember_verified(
        &self,
        writer: &super::ConcreteStateWriter,
        prepared: &PreparedConcreteState,
        address: [u8; 20],
        account: &ConcreteRead<ConcreteAccountRecord>,
    ) {
        // Keep at most a transfer pair. Legacy account values have no fixed width.
        if !self.is_current(writer)
            || matches!(account, ConcreteRead::Present(row) if row.physical_rlp.len() > 256)
        {
            return;
        }
        let mut rows = self.verified.borrow_mut();
        let token = prepared.token();
        if rows.first().is_some_and(|row| row.token != token) {
            rows.clear();
        }
        if rows.len() < 2 && !rows.iter().any(|row| row.address == address) {
            rows.push(VerifiedAccount {
                token,
                identity: prepared.next_identity(),
                address,
                account: account.clone(),
            });
        }
    }

    pub(super) fn take_verified(
        &self,
        writer: &super::ConcreteStateWriter,
        prepared: &PreparedConcreteState,
        address: [u8; 20],
    ) -> Option<ConcreteRead<ConcreteAccountRecord>> {
        if !self.is_current(writer) {
            return None;
        }
        let mut rows = self.verified.borrow_mut();
        let index = rows.iter().position(|row| {
            row.token == prepared.token()
                && row.identity == prepared.next_identity()
                && row.address == address
        })?;
        #[cfg(test)]
        self.hits.set(self.hits.get() + 1);
        Some(rows.swap_remove(index).account)
    }

    #[cfg(any(test, feature = "production_integration_test"))]
    pub(super) fn clear_verified(&mut self) {
        self.proven = None;
        self.verified.get_mut().clear();
    }
}

// Fetch the current descriptor even when the writer has not advanced.
// Only the exact canonical encoding can bypass decoding.
pub(super) fn observed_identity(
    db: &rocksdb::DB,
    prior: Option<&TransitionVersions>,
) -> Result<ConcreteStateIdentity, super::ConcreteReadError> {
    use super::{DESCRIPTOR_KEY, corrupt, decode_descriptor, diagnostic_io};
    let bytes = db
        .get_pinned(DESCRIPTOR_KEY)
        .map_err(|e| diagnostic_io(e, "descriptor_get_prior_prepared", "default", "descriptor"))?
        .ok_or_else(|| corrupt("concrete descriptor is missing"))?;
    if let Some(matched) = prior.filter(|p| bytes.as_ref() == p.descriptor) {
        return Ok(matched.prior);
    }
    decode_descriptor(&bytes)
}
