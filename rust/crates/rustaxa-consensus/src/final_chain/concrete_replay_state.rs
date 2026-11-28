//! Per-invocation replay borrows and canonical storage maps.

use super::*;

pub(super) struct ConcreteNativeReplayState<'a> {
    pub(super) dpos_snapshot: &'a mut DposSnapshot,
    pub(super) dpos_gas_snapshot: &'a mut DposSnapshot,
    pub(super) accounts: &'a mut HashMap<[u8; 20], Account>,
    pub(super) head_block_number: FinalChainBlockNumber,
    pub(super) dpos_eligibility_read_snapshot:
        &'a mut Option<(DposSnapshot, FinalChainBlockNumber)>,
    pub(super) slashing_validator_snapshot: Option<&'a DposSnapshot>,
    pub(super) slashing_read_snapshot: &'a mut Option<DposSnapshot>,
}

pub(super) type ConcreteRawStorageMap = BTreeMap<([u8; 20], [u8; 32]), Vec<Vec<u8>>>;
#[cfg(any(test, feature = "synthetic-fixtures"))]
pub(super) type AuthenticatedNativeRawCatalog = BTreeMap<([u8; 20], [u8; 32]), Option<Vec<u8>>>;
