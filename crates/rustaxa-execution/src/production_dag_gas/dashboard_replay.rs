//! Runs dashboard replay against an owned finalized checkpoint.

use super::*;
use rustaxa_evm::trace_runner::{DashboardReplay, run_dashboard_replay};
use rustaxa_types::dashboard_replay::{ReplayKind, ReplayStatus};
use serde_json::Value;
use std::cell::Cell;

const MAX_STATE_READS: usize = 4096;
const MAX_CODE_ROW_BYTES: u64 = 128 * 1024;
const MAX_CODE_BYTES: usize = 4 * 1024 * 1024;

pub(crate) fn dashboard_replay(
    input: rustaxa_consensus::DashboardReplayInput,
    kind: ReplayKind,
    keep_running: &(dyn Fn() -> bool + Sync),
) -> Result<(ReplayStatus, Value)> {
    let mut transactions = Vec::with_capacity(input.transactions.len());
    for (index, bytes) in input.transactions.iter().enumerate() {
        if !keep_running() {
            return Ok((ReplayStatus::Cancelled, Value::Null));
        }
        transactions.push(decode_legacy_input(
            u32::try_from(index)?.into(),
            bytes,
            LegacyInputKind::Signed,
        )?);
    }
    let block = execution_block(&Rlp::new(&input.block_header), input.period, input.chain_id)?;
    let profile = historical_profile(input.phase);
    let checkpoint = BoundedCheckpoint {
        readers: &input.checkpoint,
        identity: input.parent,
        keep_running,
        remaining_reads: Cell::new(MAX_STATE_READS),
        remaining_code: Cell::new(MAX_CODE_BYTES),
        stopped: Cell::new(None),
    };
    let hashes = Hashes(|number| {
        checkpoint.check_read()?;
        Ok(input.block_hash(number).map(Vec::from))
    });
    let natives = Natives(
        |_, address| input.is_protocol_native(address),
        profile,
        true,
    );
    let result = run_dashboard_replay(
        &checkpoint,
        &hashes,
        &natives,
        &DashboardReplay {
            block: &block,
            transactions: &transactions,
            receipts: &input.receipts,
            envelope_rules: EnvelopeRules {
                cornus: input.cornus,
            },
            profile,
            credit_fees: input.credit_fees,
            kind,
            keep_running,
        },
    );
    if !keep_running() {
        return Ok((ReplayStatus::Cancelled, Value::Null));
    }
    if let Some(status) = checkpoint.stopped.get() {
        return Ok((status, Value::Null));
    }
    result
}

struct BoundedCheckpoint<'a> {
    readers: &'a ConcreteCheckpointReaders,
    identity: ConcreteStateIdentity,
    keep_running: &'a (dyn Fn() -> bool + Sync),
    remaining_reads: Cell<usize>,
    remaining_code: Cell<usize>,
    stopped: Cell<Option<ReplayStatus>>,
}

impl BoundedCheckpoint<'_> {
    fn stop(&self, status: ReplayStatus) -> ConcreteReadError {
        self.stopped.set(Some(status));
        ConcreteReadError::HistoryUnavailable(self.identity)
    }

    fn check_read(&self) -> Result<(), ConcreteReadError> {
        if !(self.keep_running)() {
            return Err(self.stop(ReplayStatus::Cancelled));
        }
        let remaining = self
            .remaining_reads
            .get()
            .checked_sub(1)
            .ok_or_else(|| self.stop(ReplayStatus::Unsupported))?;
        self.remaining_reads.set(remaining);
        Ok(())
    }
}

impl ConcreteStateRead for BoundedCheckpoint<'_> {
    fn identity(&self) -> ConcreteStateIdentity {
        self.identity
    }

    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        self.check_read()?;
        let read = self.readers.account_at(self.identity, address)?;
        if matches!(&read, ConcreteRead::Present(row)
            if row.account.code_size > MAX_CODE_ROW_BYTES || row.physical_rlp.len() > 256)
        {
            return Err(self.stop(ReplayStatus::Unsupported));
        }
        Ok(read)
    }

    fn storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.evm_storage(address, key)
    }

    fn evm_storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.check_read()?;
        let identity = self.identity;
        let readers = self.readers;
        let physical = readers.storage_at(identity, address, key);
        let path = readers.verify_storage_path_at(identity, address, key)?;
        match path.native_value(identity, physical) {
            Ok(ConcreteRead::Present(bytes)) if bytes.len() > 32 => {
                Err(self.stop(ReplayStatus::Unsupported))
            }
            Err(ConcreteReadError::Corrupt(_)) => Err(self.stop(ReplayStatus::Unavailable)),
            read => read,
        }
    }

    fn code(&self, hash: [u8; 32]) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.check_read()?;
        let read = self.readers.code_at(self.identity, hash)?;
        if let ConcreteRead::Present(bytes) = &read {
            let remaining = self
                .remaining_code
                .get()
                .checked_sub(bytes.len())
                .filter(|_| {
                    u64::try_from(bytes.len()).is_ok_and(|count| count <= MAX_CODE_ROW_BYTES)
                })
                .ok_or_else(|| self.stop(ReplayStatus::Unsupported))?;
            self.remaining_code.set(remaining);
        }
        Ok(read)
    }
}
