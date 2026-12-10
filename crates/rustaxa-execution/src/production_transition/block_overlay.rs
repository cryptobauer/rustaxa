use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use rlp::{Rlp, RlpStream};
use rustaxa_storage::{
    ConcreteAccountMutation, ConcreteBlockOverlayDelta, ConcreteCodeInsertion,
    ConcreteObserverPhaseDelta, ConcreteStorageMutation, decode_physical_account,
};
use rustaxa_types::concrete_state::{
    ConcreteAccountRecord, ConcreteRead, ConcreteReadError, ConcreteStateIdentity,
    ConcreteStorageKey, execution::ConcreteExecutionRead,
};

#[cfg(test)]
mod tests;

type Address = [u8; 20];
type Hash = [u8; 32];
type Read<T> = Result<ConcreteRead<T>, ConcreteReadError>;
type ReadOutcome<T> = Result<T, ConcreteReadError>;
type Slot = (Address, ConcreteStorageKey);
type PredecessorSlot = (bool, ConcreteRead<Vec<u8>>);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct OverlayReadCounters {
    pub(super) predecessor_reads: usize,
    pub(super) cache_hits: usize,
    pub(super) overlay_hits: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct OverlayCounters {
    pub(super) accounts: OverlayReadCounters,
    pub(super) ordinary_slots: OverlayReadCounters,
    pub(super) code: OverlayReadCounters,
    pub(super) phases: usize,
}

struct Reads<K, T> {
    outcomes: RefCell<BTreeMap<K, ReadOutcome<T>>>,
    counters: Cell<OverlayReadCounters>,
}

impl<K, T> Default for Reads<K, T> {
    fn default() -> Self {
        Self {
            outcomes: RefCell::default(),
            counters: Cell::default(),
        }
    }
}

impl<K: Ord + Copy, T: Clone> Reads<K, T> {
    fn read(&self, key: K, fetch: impl FnOnce() -> ReadOutcome<T>) -> ReadOutcome<T> {
        let mut outcomes = self.outcomes.borrow_mut();
        let mut counters = self.counters.get();
        let read = match outcomes.entry(key) {
            std::collections::btree_map::Entry::Occupied(entry) => {
                counters.cache_hits += 1;
                entry.get().clone()
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                counters.predecessor_reads += 1;
                let read = fetch();
                entry.insert(read.clone());
                read
            }
        };
        self.counters.set(counters);
        read
    }

    fn overlay_hit(&self) {
        let mut counters = self.counters.get();
        counters.overlay_hits += 1;
        self.counters.set(counters);
    }
}

#[derive(Default)]
struct AddressSlots {
    changes: BTreeMap<ConcreteStorageKey, SlotWrite>,
    retired: BTreeMap<ConcreteStorageKey, Option<Vec<u8>>>,
    reset: bool,
    live: usize,
}

enum SlotWrite {
    Put(Vec<u8>),
    Delete { previous_put: Option<Vec<u8>> },
}

impl SlotWrite {
    fn physical_read(&self) -> ConcreteRead<Vec<u8>> {
        match self {
            Self::Put(value) => ConcreteRead::Present(value.clone()),
            Self::Delete { .. } => ConcreteRead::Tombstone,
        }
    }
}

impl AddressSlots {
    fn reset(&mut self) {
        self.reset = true;
        self.live = 0;
        for (key, write) in std::mem::take(&mut self.changes) {
            let value = match write {
                SlotWrite::Put(value) => Some(value),
                SlotWrite::Delete { .. } => None,
            };
            self.retired.insert(key, value);
        }
    }

    fn put(&mut self, key: ConcreteStorageKey, value: Vec<u8>) {
        let previous = self.changes.insert(key, SlotWrite::Put(value));
        if !matches!(previous, Some(SlotWrite::Put(_))) {
            self.live += 1;
        }
    }

    fn delete(&mut self, key: ConcreteStorageKey) {
        match self.changes.entry(key) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(SlotWrite::Delete { previous_put: None });
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                if let SlotWrite::Put(value) = entry.get_mut() {
                    let previous_put = Some(std::mem::take(value));
                    entry.insert(SlotWrite::Delete { previous_put });
                    self.live -= 1;
                }
            }
        }
    }
}

/// Holds settled execution writes until the concrete writer derives the period root.
#[derive(Default)]
pub(super) struct BlockOverlay {
    predecessor: Cell<Option<ConcreteStateIdentity>>,
    accounts: BTreeMap<Address, ConcreteRead<ConcreteAccountRecord>>,
    slots: BTreeMap<Address, AddressSlots>,
    code: BTreeMap<Hash, Vec<u8>>,
    account_reads: Reads<Address, ConcreteRead<ConcreteAccountRecord>>,
    slot_reads: Reads<Slot, PredecessorSlot>,
    code_reads: Reads<Hash, ConcreteRead<Vec<u8>>>,
    phases: usize,
}

impl BlockOverlay {
    pub(super) fn view<R: ConcreteExecutionRead>(
        &self,
        prior: R,
        identity: ConcreteStateIdentity,
    ) -> OverlayView<'_, R> {
        let predecessor = prior.identity();
        let expected = self.predecessor.get().unwrap_or_else(|| {
            self.predecessor.set(Some(predecessor));
            predecessor
        });
        let binding = if expected == predecessor {
            Ok(())
        } else {
            Err(ConcreteReadError::IdentityMismatch {
                expected,
                observed: predecessor,
            })
        };
        OverlayView {
            overlay: self,
            prior,
            predecessor,
            identity,
            binding,
        }
    }

    pub(super) fn apply(
        &mut self,
        delta: ConcreteObserverPhaseDelta,
        prior: impl ConcreteExecutionRead,
    ) -> Result<()> {
        let identity = prior.identity();
        let view = self.view(prior, identity);
        view.binding.clone()?;
        let mut code = BTreeMap::new();
        for insertion in delta.code {
            ensure!(
                rustaxa_types::keccak256(&insertion.code).0 == insertion.code_hash,
                "overlay code bytes do not match their hash"
            );
            match view.code(insertion.code_hash) {
                Ok(ConcreteRead::Present(bytes)) => ensure!(
                    bytes == insertion.code,
                    "overlay code bytes differ from the existing code"
                ),
                Ok(ConcreteRead::Absent | ConcreteRead::Tombstone) => {}
                Err(ConcreteReadError::HistoryUnavailable(identity))
                    if identity == view.predecessor => {}
                Err(error) => return Err(error.into()),
            }
            ensure!(
                code.insert(insertion.code_hash, insertion.code).is_none(),
                "duplicate overlay code insertion"
            );
        }

        let mut accounts = BTreeMap::new();
        let mut account_keys = BTreeSet::new();
        let mut reset = BTreeSet::new();
        for mutation in delta.accounts {
            let address = match &mutation {
                ConcreteAccountMutation::Upsert { address, .. }
                | ConcreteAccountMutation::Delete { address } => *address,
            };
            ensure!(
                account_keys.insert(address),
                "duplicate overlay account mutation"
            );
            let prior = view.predecessor_account(address)?;
            let storage_root = match &prior {
                ConcreteRead::Present(record) if !view.storage_was_reset(address) => {
                    record.account.storage_root
                }
                _ => None,
            };
            let read = match mutation {
                ConcreteAccountMutation::Upsert { record, .. } => {
                    if record.account.code_size != 0 {
                        let hash = record
                            .account
                            .code_hash
                            .ok_or_else(|| anyhow::anyhow!("overlay account has no code hash"))?;
                        let bytes = match code.get(&hash) {
                            Some(bytes) => bytes.clone(),
                            None => match view.code(hash)? {
                                ConcreteRead::Present(bytes) => bytes,
                                _ => anyhow::bail!("overlay account references unavailable code"),
                            },
                        };
                        ensure!(
                            bytes.len() as u64 == record.account.code_size,
                            "overlay account code size differs from code bytes"
                        );
                    }
                    ConcreteRead::Present(preserve_storage_root(record, storage_root)?)
                }
                ConcreteAccountMutation::Delete { .. } => {
                    if !matches!(view.account(address)?, ConcreteRead::Present(_)) {
                        continue;
                    }
                    reset.insert(address);
                    ConcreteRead::Tombstone
                }
            };
            accounts.insert(address, read);
        }

        let mut pending = BTreeMap::<Address, BTreeMap<ConcreteStorageKey, bool>>::new();
        let mut slot_ops = Vec::new();
        for mutation in delta.storage {
            ensure!(
                matches!(
                    accounts.get(&mutation.address),
                    Some(ConcreteRead::Present(_))
                ),
                "overlay slot mutation has no account upsert"
            );
            let slots = pending.entry(mutation.address).or_default();
            let live = match &mutation.value {
                Some(value) => {
                    ensure!(!value.is_empty(), "empty overlay storage value");
                    true
                }
                None => {
                    let is_member = match slots.get(&mutation.key) {
                        Some(live) => *live,
                        None => view.storage_member(mutation.address, mutation.key)?,
                    };
                    if !is_member {
                        continue;
                    }
                    false
                }
            };
            slots.insert(mutation.key, live);
            slot_ops.push(mutation);
        }

        // The journal skips ordinary reads when both the predecessor trie and
        // the block-local puts are empty. Preserve that behavior after the last
        // predecessor slot is removed.
        for (address, account) in &mut accounts {
            let ConcreteRead::Present(record) = account else {
                continue;
            };
            if record.account.storage_root.is_none() {
                continue;
            }
            let mut removed = self
                .slots
                .get(address)
                .into_iter()
                .flat_map(|slots| slots.changes.iter())
                .filter_map(|(key, op)| matches!(op, SlotWrite::Delete { .. }).then_some(*key))
                .collect::<BTreeSet<_>>();
            if let Some(writes) = pending.get(address) {
                for (key, live) in writes {
                    if *live {
                        removed.remove(key);
                    } else {
                        removed.insert(*key);
                    }
                }
            }
            if !removed.is_empty()
                && !view.prior.ordinary_storage_remaining(
                    *address,
                    &removed.into_iter().collect::<Vec<_>>(),
                )?
            {
                *record = preserve_storage_root(record.clone(), None)?;
            }
        }

        self.accounts.extend(accounts);
        self.code.extend(code);
        for address in reset {
            self.slots.entry(address).or_default().reset();
        }
        for write in slot_ops {
            let slots = self.slots.entry(write.address).or_default();
            match write.value {
                Some(value) => slots.put(write.key, value),
                None => slots.delete(write.key),
            }
        }
        self.phases += 1;
        Ok(())
    }

    pub(super) fn take_delta(&mut self) -> ConcreteBlockOverlayDelta {
        let accounts = std::mem::take(&mut self.accounts)
            .into_iter()
            .map(|(address, read)| match read {
                ConcreteRead::Present(record) => {
                    ConcreteAccountMutation::Upsert { address, record }
                }
                ConcreteRead::Tombstone => ConcreteAccountMutation::Delete { address },
                ConcreteRead::Absent => unreachable!("absence has no account mutation"),
            })
            .collect();
        let mut storage = Vec::new();
        let mut retired_storage = Vec::new();
        let mut reset_storage = BTreeSet::new();
        for (address, slots) in std::mem::take(&mut self.slots) {
            if slots.reset {
                reset_storage.insert(address);
            }
            retired_storage.extend(slots.retired.into_iter().map(|(key, value)| {
                ConcreteStorageMutation {
                    address,
                    key,
                    value,
                }
            }));
            for (key, write) in slots.changes {
                let value = match write {
                    SlotWrite::Put(value) => Some(value),
                    SlotWrite::Delete { previous_put } => {
                        // The writer emits a tombstone only when the trie contains this key.
                        if let Some(value) = previous_put {
                            storage.push(ConcreteStorageMutation {
                                address,
                                key,
                                value: Some(value),
                            });
                        }
                        None
                    }
                };
                storage.push(ConcreteStorageMutation {
                    address,
                    key,
                    value,
                });
            }
        }
        let code = std::mem::take(&mut self.code)
            .into_iter()
            .map(|(code_hash, code)| ConcreteCodeInsertion { code_hash, code })
            .collect();
        ConcreteBlockOverlayDelta {
            phase: ConcreteObserverPhaseDelta {
                accounts,
                storage,
                code,
            },
            retired_storage,
            reset_storage,
        }
    }

    pub(super) fn counters(&self) -> OverlayCounters {
        OverlayCounters {
            accounts: self.account_reads.counters.get(),
            ordinary_slots: self.slot_reads.counters.get(),
            code: self.code_reads.counters.get(),
            phases: self.phases,
        }
    }
}

/// Execution-only view. The identity and account roots stay provisional until
/// the writer applies the accumulated delta.
pub(super) struct OverlayView<'a, R> {
    overlay: &'a BlockOverlay,
    prior: R,
    predecessor: ConcreteStateIdentity,
    identity: ConcreteStateIdentity,
    binding: Result<(), ConcreteReadError>,
}

impl<R: ConcreteExecutionRead> OverlayView<'_, R> {
    fn predecessor_account(&self, address: Address) -> Read<ConcreteAccountRecord> {
        self.binding.clone()?;
        self.overlay
            .account_reads
            .read(address, || self.prior.account(address))
    }
    fn storage_was_reset(&self, address: Address) -> bool {
        self.overlay
            .slots
            .get(&address)
            .is_some_and(|slots| slots.reset)
    }

    fn predecessor_storage(
        &self,
        address: Address,
        key: ConcreteStorageKey,
    ) -> ReadOutcome<PredecessorSlot> {
        self.overlay.slot_reads.read((address, key), || {
            self.prior.overlay_predecessor_storage(address, key)
        })
    }

    fn storage_member(&self, address: Address, key: ConcreteStorageKey) -> ReadOutcome<bool> {
        if let Some(slots) = self.overlay.slots.get(&address) {
            if let Some(write) = slots.changes.get(&key) {
                return Ok(matches!(write, SlotWrite::Put(_)));
            }
            if slots.reset {
                return Ok(false);
            }
        }
        if !matches!(
            self.predecessor_account(address)?,
            ConcreteRead::Present(record) if record.account.storage_root.is_some(),
        ) {
            return Ok(false);
        }
        self.predecessor_storage(address, key)
            .map(|(member, _)| member)
    }

    // V1 retains physical rows when it discards an account's storage trie.
    fn staged_storage(&self, address: Address, key: ConcreteStorageKey) -> Option<PredecessorSlot> {
        let slots = self.overlay.slots.get(&address)?;
        let read = if let Some(write) = slots.changes.get(&key) {
            (matches!(write, SlotWrite::Put(_)), write.physical_read())
        } else {
            let retired = slots.retired.get(&key)?;
            (
                false,
                retired
                    .clone()
                    .map_or(ConcreteRead::Tombstone, ConcreteRead::Present),
            )
        };
        self.overlay.slot_reads.overlay_hit();
        Some(read)
    }
}

impl<R: ConcreteExecutionRead> ConcreteExecutionRead for OverlayView<'_, R> {
    fn identity(&self) -> ConcreteStateIdentity {
        self.identity
    }

    fn account(&self, address: Address) -> Read<ConcreteAccountRecord> {
        self.binding.clone()?;
        if let Some(account) = self.overlay.accounts.get(&address) {
            self.overlay.account_reads.overlay_hit();
            return Ok(account.clone());
        }
        self.predecessor_account(address)
    }

    fn storage(&self, address: Address, key: ConcreteStorageKey) -> Read<Vec<u8>> {
        self.binding.clone()?;
        match self.staged_storage(address, key) {
            Some((_, value)) => Ok(value),
            None => self.prior.storage(address, key),
        }
    }

    fn native_storage(&self, address: Address, key: ConcreteStorageKey) -> Read<Vec<u8>> {
        self.binding.clone()?;
        let (member, value) = match self.staged_storage(address, key) {
            Some(slot) => slot,
            None => {
                let (member, value) = self.predecessor_storage(address, key)?;
                (member && !self.storage_was_reset(address), value)
            }
        };
        if self.prior.requires_native_storage_membership()
            && !member
            && matches!(value, ConcreteRead::Present(_))
        {
            return Err(ConcreteReadError::Corrupt(
                "Native slot differs from its authenticated storage path".into(),
            ));
        }
        Ok(value)
    }

    fn has_staged_ordinary_storage(&self, address: Address) -> bool {
        self.overlay
            .slots
            .get(&address)
            .is_some_and(|slots| slots.live != 0)
    }

    fn ordinary_storage(&self, address: Address, key: ConcreteStorageKey) -> Read<Vec<u8>> {
        self.binding.clone()?;
        match self.staged_storage(address, key) {
            Some((_, value)) => Ok(value),
            None => self
                .predecessor_storage(address, key)
                .map(|(_, value)| value),
        }
    }

    fn code(&self, code_hash: Hash) -> Read<Vec<u8>> {
        self.binding.clone()?;
        if let Some(code) = self.overlay.code.get(&code_hash) {
            self.overlay.code_reads.overlay_hit();
            return Ok(ConcreteRead::Present(code.clone()));
        }
        self.overlay
            .code_reads
            .read(code_hash, || self.prior.code(code_hash))
    }
}

fn preserve_storage_root(
    record: ConcreteAccountRecord,
    root: Option<Hash>,
) -> Result<ConcreteAccountRecord> {
    ensure!(
        decode_physical_account(&record.physical_rlp)? == record,
        "overlay account fields differ from their physical RLP"
    );
    if record.account.storage_root == root {
        return Ok(record);
    }

    let rlp = Rlp::new(&record.physical_rlp);
    let mut stream = RlpStream::new_list(5);
    stream.append_raw(rlp.at(0)?.as_raw(), 1);
    stream.append_raw(rlp.at(1)?.as_raw(), 1);
    match root {
        Some(root) => stream.append(&root.as_slice()),
        None => stream.append_empty_data(),
    };
    stream.append_raw(rlp.at(3)?.as_raw(), 1);
    stream.append_raw(rlp.at(4)?.as_raw(), 1);
    Ok(decode_physical_account(&stream.out())?)
}
