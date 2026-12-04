//! Settled EVM writes for private dashboard replay.

use super::{
    ExecutionJournal, JournalAccountOperation, JournalAddress, JournalError, SettledTransaction,
};
use crate::profile::CorrectionStage;
use num_bigint::BigUint;
use rustaxa_types::{
    concrete_state::{
        ConcreteAccount, ConcreteAccountRecord, ConcreteRead, ConcreteReadError,
        ConcreteStateIdentity, ConcreteStorageKey, execution::ConcreteExecutionRead,
    },
    dashboard_replay::ReplayStatus,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAX_ACCOUNTS: usize = 4_096;
const MAX_SLOTS: usize = 8_192;
const MAX_CODE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SCALAR_BYTES: usize = 64;
const MAX_DIFF_ROWS: usize = 512;
const MAX_DIFF_BYTES: usize = 192 * 1024;

type Word = [u8; 32];
type Slots = BTreeMap<ConcreteStorageKey, Word>;

#[derive(Debug)]
pub(crate) enum DashboardStateError {
    Cancelled,
    Unavailable,
    Unsupported,
    Journal(JournalError),
}

impl From<JournalError> for DashboardStateError {
    fn from(error: JournalError) -> Self {
        Self::Journal(error)
    }
}

impl From<ConcreteReadError> for DashboardStateError {
    fn from(error: ConcreteReadError) -> Self {
        Self::Journal(error.into())
    }
}

/// A disposable overlay over a pinned parent. Only settled writes enter it.
pub(crate) struct DashboardState<'a, R> {
    base: &'a R,
    before: Option<&'a Self>,
    accounts: BTreeMap<JournalAddress, ConcreteRead<ConcreteAccountRecord>>,
    slots: BTreeMap<JournalAddress, Slots>,
    slot_count: usize,
    code: BTreeMap<Word, Vec<u8>>,
    code_bytes: usize,
}

impl<'a, R: ConcreteExecutionRead> DashboardState<'a, R> {
    pub(crate) fn new(base: &'a R) -> Self {
        Self {
            base,
            before: None,
            accounts: BTreeMap::new(),
            slots: BTreeMap::new(),
            slot_count: 0,
            code: BTreeMap::new(),
            code_bytes: 0,
        }
    }

    pub(crate) fn journal(&self, stage: CorrectionStage) -> ExecutionJournal<DashboardView<'_, R>> {
        let mut journal = ExecutionJournal::new_with_correction_stage(DashboardView(self), stage);
        journal.staged_storage = Some(|view, address| view.0.has_staged_slots(address));
        journal
    }

    pub(crate) fn apply(
        &mut self,
        settled: SettledTransaction,
        keep_running: &dyn Fn() -> bool,
    ) -> Result<(), DashboardStateError> {
        check_running(keep_running)?;
        if !settled.native_invocations.is_empty() || !settled.writes.raw_storage.is_empty() {
            return Err(DashboardStateError::Unsupported);
        }
        let writes = settled.writes;
        for row in writes.accounts {
            check_running(keep_running)?;
            if self.accounts.len() == MAX_ACCOUNTS && !self.accounts.contains_key(&row.address) {
                return Err(DashboardStateError::Unavailable);
            }

            let prior_root = match self.account(row.address)? {
                ConcreteRead::Present(record) => record.account.storage_root,
                _ => None,
            };

            let record = match row.operation {
                JournalAccountOperation::Delete => {
                    // A deletion can remove slots that were never read by replay.
                    if prior_root.is_some() || self.has_staged_slots(row.address) {
                        return Err(DashboardStateError::Unsupported);
                    }
                    ConcreteRead::Tombstone
                }
                JournalAccountOperation::Upsert {
                    nonce,
                    balance,
                    code_hash,
                    code_size,
                } => {
                    if nonce.to_bytes().len() > MAX_SCALAR_BYTES
                        || balance.value().bits() > (MAX_SCALAR_BYTES * 8) as u64
                    {
                        return Err(DashboardStateError::Unsupported);
                    }
                    ConcreteRead::Present(record(ConcreteAccount {
                        nonce,
                        balance,
                        storage_root: prior_root,
                        code_hash,
                        code_size,
                    }))
                }
            };
            self.accounts.insert(row.address, record);
        }

        for row in writes.ordinary_storage {
            check_running(keep_running)?;
            let value = word(&row.value.to_bytes_be()).ok_or(DashboardStateError::Unsupported)?;
            let slots = self.slots.entry(row.address).or_default();
            if !slots.contains_key(&row.key) {
                if self.slot_count == MAX_SLOTS {
                    return Err(DashboardStateError::Unavailable);
                }
                self.slot_count += 1;
            }
            slots.insert(row.key, value);
        }

        for row in writes.code {
            check_running(keep_running)?;
            if let Some(existing) = self.code.get(&row.code_hash) {
                if existing != &row.code {
                    return Err(DashboardStateError::Unsupported);
                }
                continue;
            }
            self.code_bytes += row.code.len();
            if self.code_bytes > MAX_CODE_BYTES {
                return Err(DashboardStateError::Unavailable);
            }
            self.code.insert(row.code_hash, row.code);
        }
        Ok(())
    }

    pub(crate) fn credit_fee(
        &mut self,
        author: JournalAddress,
        price: &BigUint,
        gas_used: u64,
        stage: CorrectionStage,
        keep_running: &dyn Fn() -> bool,
    ) -> Result<(), DashboardStateError> {
        check_running(keep_running)?;
        // Period execution credits the author in a separate phase with 256-bit arithmetic.
        let modulus = BigUint::from(1_u8) << 256_usize;
        let fee = ((price % &modulus) * BigUint::from(gas_used)) % modulus;
        let mut journal = self.journal(stage);
        journal.add_balance(author, &fee)?;
        let settled = journal.settle_transaction()?;
        self.apply(settled, keep_running)
    }

    pub(crate) fn dashboard_diff_baseline(&self) -> DashboardState<'_, R> {
        DashboardState {
            before: Some(self),
            ..DashboardState::new(self.base)
        }
    }

    pub(crate) fn dashboard_diff(
        &self,
        keep_running: &dyn Fn() -> bool,
    ) -> Result<(ReplayStatus, Value), DashboardStateError> {
        check_running(keep_running)?;
        let before = self.before.ok_or(DashboardStateError::Unsupported)?;
        let mut accounts = Vec::new();
        let mut omitted = 0;
        let mut rows_left = MAX_DIFF_ROWS;
        let mut bytes_left = MAX_DIFF_BYTES;

        for (&address, new) in &self.accounts {
            check_running(keep_running)?;
            let old = before.account(address)?;
            let old_side = side(&old)?;
            let new_side = side(new)?;
            let old_has_storage = before.has_staged_slots(address)
                || matches!(&old, ConcreteRead::Present(row) if row.account.storage_root.is_some());

            let mut slot_rows = Vec::new();
            let mut changed_slots = 0;
            if let Some(slots) = self.slots.get(&address) {
                for (&key, after) in slots {
                    check_running(keep_running)?;
                    let previous = if old_has_storage {
                        match before.read_slot(address, key)? {
                            ConcreteRead::Present(bytes) => {
                                word(&bytes).ok_or(DashboardStateError::Unsupported)?
                            }
                            _ => [0; 32],
                        }
                    } else {
                        [0; 32]
                    };
                    if previous != *after {
                        changed_slots += 1;
                        if changed_slots < rows_left {
                            slot_rows.push(json!({
                                "slot": hex(&key.0),
                                "before": hex(&previous),
                                "after": hex(after),
                            }));
                        }
                    }
                }
            }

            if old_side == new_side && changed_slots == 0 {
                continue;
            }
            let mut row = json!({
                "address": hex(&address),
                "before": old_side,
                "after": new_side,
                "storage": [],
            });
            let row_bytes = row.to_string().len() + 1;
            if rows_left == 0 || row_bytes > bytes_left {
                omitted += 1 + changed_slots;
                continue;
            }
            rows_left -= 1;
            bytes_left -= row_bytes;
            let storage = row["storage"].as_array_mut().expect("storage array");
            for slot in slot_rows {
                let slot_bytes = slot.to_string().len() + 1;
                if slot_bytes > bytes_left {
                    break;
                }
                bytes_left -= slot_bytes;
                rows_left -= 1;
                storage.push(slot);
            }
            omitted += changed_slots - storage.len();
            accounts.push(row);
        }
        check_running(keep_running)?;
        let status = if omitted == 0 {
            ReplayStatus::Complete
        } else {
            ReplayStatus::Truncated
        };
        Ok((status, json!({ "accounts": accounts, "omitted": omitted })))
    }

    fn account(
        &self,
        address: JournalAddress,
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        if let Some(record) = self.accounts.get(&address) {
            return Ok(record.clone());
        }
        match self.before {
            Some(before) => before.account(address),
            None => self.base.account(address),
        }
    }

    fn has_staged_slots(&self, address: JournalAddress) -> bool {
        self.slots.contains_key(&address)
            || self
                .before
                .is_some_and(|before| before.has_staged_slots(address))
    }

    fn read_slot(
        &self,
        address: JournalAddress,
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        if let Some(word) = self.slots.get(&address).and_then(|slots| slots.get(&key)) {
            if *word == [0; 32] {
                return Ok(ConcreteRead::Tombstone);
            }
            return Ok(ConcreteRead::Present(word.to_vec()));
        }
        match self.before {
            Some(before) => before.read_slot(address, key),
            None => self.base.ordinary_storage(address, key),
        }
    }

    fn read_code(&self, hash: Word) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        if let Some(code) = self.code.get(&hash) {
            return Ok(ConcreteRead::Present(code.clone()));
        }
        match self.before {
            Some(before) => before.read_code(hash),
            None => self.base.code(hash),
        }
    }
}

/// Journal-only view. New storage comes from staged slots and the parent root
/// remains the source of authentication for parent account and slot reads.
pub(crate) struct DashboardView<'a, R>(&'a DashboardState<'a, R>);

impl<R: ConcreteExecutionRead> ConcreteExecutionRead for DashboardView<'_, R> {
    fn identity(&self) -> ConcreteStateIdentity {
        self.0.base.identity()
    }

    fn account(
        &self,
        address: JournalAddress,
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        self.0.account(address)
    }

    fn storage(
        &self,
        address: JournalAddress,
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.0.read_slot(address, key)
    }

    fn code(&self, hash: Word) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.0.read_code(hash)
    }
}

fn check_running(keep_running: &dyn Fn() -> bool) -> Result<(), DashboardStateError> {
    if keep_running() {
        Ok(())
    } else {
        Err(DashboardStateError::Cancelled)
    }
}

fn word(bytes: &[u8]) -> Option<Word> {
    let mut word = [0; 32];
    let offset = word.len().checked_sub(bytes.len())?;
    word[offset..].copy_from_slice(bytes);
    Some(word)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut value = String::with_capacity(2 + 2 * bytes.len());
    value.push_str("0x");
    for byte in bytes {
        write!(value, "{byte:02x}").expect("string writes are infallible");
    }
    value
}

fn side(row: &ConcreteRead<ConcreteAccountRecord>) -> Result<Value, DashboardStateError> {
    let ConcreteRead::Present(row) = row else {
        return Ok(json!({ "status": "absent" }));
    };
    let account = &row.account;
    let nonce = account.nonce.to_bytes();
    if nonce.len() > MAX_SCALAR_BYTES
        || account.balance.value().bits() > (MAX_SCALAR_BYTES * 8) as u64
    {
        return Err(DashboardStateError::Unsupported);
    }
    Ok(json!({
        "status": "present",
        "balance_wei": account.balance.value().to_string(),
        "nonce": BigUint::from_bytes_be(&nonce).to_string(),
        "code_hash": account.code_hash.map(|hash| hex(&hash)),
    }))
}

fn record(account: ConcreteAccount) -> ConcreteAccountRecord {
    let mut stream = rlp::RlpStream::new_list(5);
    stream.append(&account.nonce.to_bytes());
    let balance = account.balance.value();
    if balance == &BigUint::default() {
        stream.append_empty_data();
    } else {
        stream.append(&balance.to_bytes_be());
    }
    for hash in [account.storage_root, account.code_hash] {
        if let Some(hash) = hash {
            stream.append(&hash.as_slice());
        } else {
            stream.append_empty_data();
        }
    }
    stream.append(&account.code_size);
    ConcreteAccountRecord {
        account,
        physical_rlp: stream.out().to_vec(),
    }
}

#[cfg(test)]
mod tests;
