//! Native source inputs from one application database sequence.
//! A capture retains its owner lifetime without reserving mutable state.

#[cfg(test)]
use super::native_session::FinalChainNativeExecutionProbe;
use super::native_session::{FinalChainNativeSessionError, FinalChainPreparedNativeSession};
use super::{DposSnapshot, FinalChain, ValidatorRowAuthority, decode_dpos_snapshot_rlp};
use anyhow::{Context, Result, ensure};
use rlp::{Rlp, RlpStream};
use rustaxa_storage::{Column, StorageReadSnapshot};
use rustaxa_types::codec::rlp::final_chain::StoredBlockHeaderRlp;
use rustaxa_types::evm_correction::CorrectionStage;
use rustaxa_types::{FinalChainBlockNumber, StoredFinalChainBlockHeader};
use std::sync::Arc;

/// A raw-source retention limit. Point reads and decoded states can allocate
/// more memory than this limit.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NativePredecessorLimits {
    pub(crate) max_retained_source_bytes: usize,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum NativePredecessorUnavailable {
    PendingGenesis,
    MissingHead,
    HeadMismatch {
        expected: FinalChainBlockNumber,
        actual: FinalChainBlockNumber,
    },
    PublicationPending,
    MissingPairing,
    MissingHeader(FinalChainBlockNumber),
    MissingNativeSnapshot(FinalChainBlockNumber),
    UnsupportedNativeLayout(FinalChainBlockNumber),
    RetainedSourceLimit,
}

pub(crate) enum NativePredecessorCapture<'a> {
    Ready(PreparedNativePredecessor<'a>),
    Unavailable(NativePredecessorUnavailable),
}

pub(crate) struct PreparedNativePredecessor<'a> {
    owner: &'a FinalChain,
    pending_period: FinalChainBlockNumber,
    correction_stage: CorrectionStage,
    head_raw: [u8; 8],
    pairing_raw: Vec<u8>,
    pairing: RecordedPairing,
    current: Arc<NativeSource>,
    delayed: Arc<NativeSource>,
    retained_source_bytes: usize,
}

impl<'a> PreparedNativePredecessor<'a> {
    pub(crate) fn committed_identity(
        &self,
    ) -> rustaxa_types::concrete_state::ConcreteStateIdentity {
        rustaxa_types::concrete_state::ConcreteStateIdentity {
            period: self.current.period,
            state_root: self.current.header.state_root.0,
        }
    }

    pub(crate) fn delayed_identity(&self) -> rustaxa_types::concrete_state::ConcreteStateIdentity {
        rustaxa_types::concrete_state::ConcreteStateIdentity {
            period: self.delayed.period,
            state_root: self.delayed.header.state_root.0,
        }
    }

    pub(crate) fn pairing_identity(
        &self,
    ) -> rustaxa_types::concrete_lifecycle::FinalChainConcreteIdentity {
        rustaxa_types::concrete_lifecycle::FinalChainConcreteIdentity {
            policy_version: u64::from(self.pairing.policy_version),
            database_id: self.pairing.database_id,
            chain_id: self.pairing.chain_id,
        }
    }

    pub(crate) fn pairing_storage_genesis(&self) -> [u8; 32] {
        self.pairing.storage_genesis
    }

    pub(crate) fn matches_owner(&self, owner: &FinalChain) -> bool {
        std::ptr::eq(self.owner, owner)
    }

    #[cfg(test)]
    pub(crate) fn retained_source_bytes(&self) -> usize {
        self.retained_source_bytes
    }

    #[cfg(test)]
    pub(crate) fn same_sources(&self, other: &Self) -> bool {
        std::ptr::eq(self.owner, other.owner)
            && self.pending_period == other.pending_period
            && self.correction_stage == other.correction_stage
            && self.head_raw == other.head_raw
            && self.pairing_raw == other.pairing_raw
            && self.current.period == other.current.period
            && self.current.header_raw == other.current.header_raw
            && self.current.native_raw == other.current.native_raw
            && self.delayed.period == other.delayed.period
            && self.delayed.header_raw == other.delayed.header_raw
            && self.delayed.native_raw == other.delayed.native_raw
    }

    pub(crate) fn source_digest(&self) -> [u8; 32] {
        use tiny_keccak::{Hasher, Keccak};
        let mut hash = Keccak::v256();
        hash.update(b"rustaxa-captured-native-predecessor-v1");
        hash.update(&self.pending_period.as_u64().to_be_bytes());
        let stage = format!("{:?}", self.correction_stage);
        for value in [
            stage.as_bytes(),
            self.head_raw.as_slice(),
            self.pairing_raw.as_slice(),
            self.current.header_raw.as_slice(),
            self.current.native_raw.as_slice(),
            self.delayed.header_raw.as_slice(),
            self.delayed.native_raw.as_slice(),
        ] {
            hash.update(&(value.len() as u64).to_be_bytes());
            hash.update(value);
        }
        let mut digest = [0; 32];
        hash.finalize(&mut digest);
        digest
    }

    pub(crate) fn into_owned_transition(
        self,
        owner: &Arc<FinalChain>,
        request_id: [u8; 32],
        state_api_epoch: u64,
        generation: u64,
        reader: Arc<rustaxa_storage::ConcreteCheckpointReaders>,
    ) -> std::result::Result<FinalChainPreparedNativeSession, FinalChainNativeSessionError> {
        if !self.matches_owner(owner.as_ref()) {
            return Err(FinalChainNativeSessionError::Domain(
                "native session owner mismatch".into(),
            ));
        }
        let committed = super::FinalChainExternalEvmCommittedStateDescriptor {
            period: self.current.period,
            state_root: self.current.header.state_root.0,
        };
        let selected = self.delayed_identity();
        let session = self.owner.native_session_from_captured_states(
            request_id,
            self.pending_period,
            self.current.native.clone(),
            self.delayed.period,
            self.delayed.native.clone(),
        )?;
        let parent = Arc::new(self.current.native.clone());
        let source = self.into_owned_source(owner)?;
        FinalChainPreparedNativeSession::from_captured_session(
            session,
            owner,
            source,
            parent,
            committed,
            selected,
            state_api_epoch,
            generation,
            reader,
        )
    }

    fn into_owned_source(
        self,
        owner: &Arc<FinalChain>,
    ) -> std::result::Result<CapturedNativePredecessor, FinalChainNativeSessionError> {
        if !self.matches_owner(owner) {
            return Err(FinalChainNativeSessionError::Domain(
                "native session owner mismatch".into(),
            ));
        }
        Ok(CapturedNativePredecessor {
            owner: Arc::clone(owner),
            pending_period: self.pending_period,
            correction_stage: self.correction_stage,
            head_raw: self.head_raw,
            pairing_raw: self.pairing_raw,
            current: self.current,
            delayed: self.delayed,
            retained_source_bytes: self.retained_source_bytes,
        })
    }

    /// Uses captured native states in a detached probe. The caller must still
    /// qualify the concrete reader and the ordinary account read source.
    #[cfg(test)]
    pub(crate) fn into_execution_probe(
        self,
        request_id: [u8; 32],
        state_api_epoch: u64,
        generation: u64,
        reader: Arc<rustaxa_storage::ConcreteCheckpointReaders>,
    ) -> std::result::Result<FinalChainNativeExecutionProbe<'a>, FinalChainNativeSessionError> {
        if self.owner.correction_stage_at(self.pending_period) != self.correction_stage {
            return Err(FinalChainNativeSessionError::Domain(
                "native probe correction stage unavailable".into(),
            ));
        }
        let committed = super::FinalChainExternalEvmCommittedStateDescriptor {
            period: self.current.period,
            state_root: self.current.header.state_root.0,
        };
        let delayed = rustaxa_types::concrete_state::ConcreteStateIdentity {
            period: self.delayed.period,
            state_root: self.delayed.header.state_root.0,
        };
        let session = self.owner.native_session_from_captured_states(
            request_id,
            self.pending_period,
            self.current.native.clone(),
            self.delayed.period,
            self.delayed.native.clone(),
        )?;
        FinalChainNativeExecutionProbe::from_captured_session(
            session,
            committed,
            delayed,
            state_api_epoch,
            generation,
            reader,
        )
    }
}

pub(super) struct CapturedNativePredecessor {
    owner: Arc<FinalChain>,
    pending_period: FinalChainBlockNumber,
    correction_stage: CorrectionStage,
    head_raw: [u8; 8],
    pairing_raw: Vec<u8>,
    current: Arc<NativeSource>,
    delayed: Arc<NativeSource>,
    retained_source_bytes: usize,
}

impl CapturedNativePredecessor {
    pub(in crate::final_chain) fn validate(
        &self,
        owner: &FinalChain,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        if !std::ptr::eq(self.owner.as_ref(), owner) {
            return Err(FinalChainNativeSessionError::Domain(
                "native captured owner mismatch".into(),
            ));
        }
        let fresh = capture(
            owner,
            self.pending_period,
            NativePredecessorLimits {
                max_retained_source_bytes: self.retained_source_bytes,
            },
        )
        .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        let NativePredecessorCapture::Ready(fresh) = fresh else {
            return Err(FinalChainNativeSessionError::Domain(
                "native captured source unavailable".into(),
            ));
        };
        if self.pending_period != fresh.pending_period
            || self.correction_stage != fresh.correction_stage
            || self.head_raw != fresh.head_raw
            || self.pairing_raw != fresh.pairing_raw
            || self.current.period != fresh.current.period
            || self.current.header_raw != fresh.current.header_raw
            || self.current.native_raw != fresh.current.native_raw
            || self.delayed.period != fresh.delayed.period
            || self.delayed.header_raw != fresh.delayed.header_raw
            || self.delayed.native_raw != fresh.delayed.native_raw
        {
            return Err(FinalChainNativeSessionError::Domain(
                "native captured source changed".into(),
            ));
        }
        Ok(())
    }
}

struct NativeSource {
    period: FinalChainBlockNumber,
    header_raw: Vec<u8>,
    header: StoredFinalChainBlockHeader,
    native_raw: Vec<u8>,
    native: DposSnapshot,
}

struct RawNativeSource {
    period: FinalChainBlockNumber,
    header_raw: Vec<u8>,
    header: StoredFinalChainBlockHeader,
    native_raw: Vec<u8>,
}

impl RawNativeSource {
    fn decode(self) -> Result<NativeSource> {
        let native = decode_dpos_snapshot_rlp(&self.native_raw)
            .with_context(|| format!("native predecessor snapshot {}", self.period.as_u64()))?;
        Ok(NativeSource {
            period: self.period,
            header_raw: self.header_raw,
            header: self.header,
            native_raw: self.native_raw,
            native,
        })
    }
}

#[derive(Debug, Eq, PartialEq)]
struct RecordedPairing {
    policy_version: u32,
    storage_genesis: [u8; 32],
    database_id: [u8; 32],
    chain_id: [u8; 32],
}

struct RetainedSourceBudget {
    used: usize,
    limit: usize,
}

impl RetainedSourceBudget {
    fn add(&mut self, bytes: usize) -> bool {
        match self.used.checked_add(bytes) {
            Some(total) if total <= self.limit => {
                self.used = total;
                true
            }
            _ => false,
        }
    }
}

enum SourceRead {
    Present(RawNativeSource),
    Unavailable(NativePredecessorUnavailable),
}

struct NativeSourceReader<'a> {
    owner: &'a FinalChain,
    snapshot: StorageReadSnapshot<'a>,
    budget: RetainedSourceBudget,
}

impl<'a> NativeSourceReader<'a> {
    fn new(owner: &'a FinalChain, limits: NativePredecessorLimits) -> Self {
        Self {
            owner,
            snapshot: owner.storage.read_snapshot(),
            budget: RetainedSourceBudget {
                used: 0,
                limit: limits.max_retained_source_bytes,
            },
        }
    }

    fn source(&mut self, period: FinalChainBlockNumber) -> Result<SourceRead> {
        let Some(header_raw) = self.snapshot.get(
            Column::FinalChainBlkByNumber,
            &period.as_u64().to_le_bytes(),
        )?
        else {
            return Ok(SourceRead::Unavailable(
                NativePredecessorUnavailable::MissingHeader(period),
            ));
        };
        if !self.budget.add(header_raw.len()) {
            return Ok(SourceRead::Unavailable(
                NativePredecessorUnavailable::RetainedSourceLimit,
            ));
        }
        exact_list(&header_raw, 7).context("native predecessor stored header framing")?;
        let header = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&header_raw))?;
        let Some(native_raw) = self.snapshot.dpos_snapshot_raw(period.as_u64())? else {
            return Ok(SourceRead::Unavailable(
                NativePredecessorUnavailable::MissingNativeSnapshot(period),
            ));
        };
        if !self.budget.add(native_raw.len()) {
            return Ok(SourceRead::Unavailable(
                NativePredecessorUnavailable::RetainedSourceLimit,
            ));
        }
        Ok(SourceRead::Present(RawNativeSource {
            period,
            header_raw,
            header,
            native_raw,
        }))
    }

    fn capture(
        mut self,
        pending_period: FinalChainBlockNumber,
    ) -> Result<NativePredecessorCapture<'a>> {
        use NativePredecessorCapture::{Ready, Unavailable};
        use NativePredecessorUnavailable as Missing;

        let Some(parent) = pending_period.checked_sub_distance(1) else {
            return Ok(Unavailable(Missing::PendingGenesis));
        };
        let delayed_period = parent.saturating_sub_distance(self.owner.dpos_delegation_delay);
        let Some(raw) = self.snapshot.get(
            Column::FinalChainMeta,
            &FinalChain::DB_META_LAST_NUMBER.to_le_bytes(),
        )?
        else {
            return Ok(Unavailable(Missing::MissingHead));
        };
        let head_raw: [u8; 8] = raw
            .as_slice()
            .try_into()
            .map_err(|_| anyhow::anyhow!("native predecessor head must contain eight bytes"))?;
        let actual = FinalChainBlockNumber::new(u64::from_le_bytes(head_raw));
        if actual != parent {
            return Ok(Unavailable(Missing::HeadMismatch {
                expected: parent,
                actual,
            }));
        }
        if !self.budget.add(head_raw.len()) {
            return Ok(Unavailable(Missing::RetainedSourceLimit));
        }
        if self
            .snapshot
            .external_evm_pending_publication_raw()?
            .is_some()
        {
            return Ok(Unavailable(Missing::PublicationPending));
        }
        let Some(pairing_raw) = self.snapshot.concrete_state_pairing_raw()? else {
            return Ok(Unavailable(Missing::MissingPairing));
        };
        if !self.budget.add(pairing_raw.len()) {
            return Ok(Unavailable(Missing::RetainedSourceLimit));
        }
        let pairing = recorded_pairing(&pairing_raw)?;
        let current_raw = match self.source(parent)? {
            SourceRead::Present(source) => source,
            SourceRead::Unavailable(reason) => return Ok(Unavailable(reason)),
        };
        let delayed_raw = if delayed_period == parent {
            None
        } else {
            match self.source(delayed_period)? {
                SourceRead::Present(source) => Some(source),
                SourceRead::Unavailable(reason) => return Ok(Unavailable(reason)),
            }
        };
        let current = Arc::new(current_raw.decode()?);
        let delayed = match delayed_raw {
            Some(source) => Arc::new(source.decode()?),
            None => Arc::clone(&current),
        };
        if self
            .owner
            .pending_native_session_requires_complete_layout(pending_period)
        {
            for source in [&current, &delayed] {
                if matches!(
                    &source.native.validator_row_authority,
                    ValidatorRowAuthority::CompatibilityOnly
                ) {
                    return Ok(Unavailable(Missing::UnsupportedNativeLayout(source.period)));
                }
            }
        }
        Ok(Ready(PreparedNativePredecessor {
            owner: self.owner,
            pending_period,
            correction_stage: self.owner.correction_stage_at(pending_period),
            head_raw,
            pairing_raw,
            pairing,
            current,
            delayed,
            retained_source_bytes: self.budget.used,
        }))
    }
}

pub(super) fn capture(
    owner: &FinalChain,
    pending_period: FinalChainBlockNumber,
    limits: NativePredecessorLimits,
) -> Result<NativePredecessorCapture<'_>> {
    if pending_period.is_genesis() {
        return Ok(NativePredecessorCapture::Unavailable(
            NativePredecessorUnavailable::PendingGenesis,
        ));
    }
    NativeSourceReader::new(owner, limits).capture(pending_period)
}

fn exact_list(raw: &[u8], expected: usize) -> Result<()> {
    let list = Rlp::new(raw);
    let outer = list.payload_info()?;
    ensure!(
        list.is_list() && outer.total() == raw.len(),
        "native source list framing"
    );
    let mut consumed = 0_usize;
    let mut count = 0_usize;
    for child in list.iter() {
        let bytes = child.as_raw();
        ensure!(
            !bytes.is_empty() && child.payload_info()?.total() == bytes.len(),
            "native source child framing"
        );
        consumed = consumed
            .checked_add(bytes.len())
            .ok_or_else(|| anyhow::anyhow!("native source child length overflow"))?;
        count = count
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("native source item count overflow"))?;
    }
    ensure!(
        consumed == outer.value_len && count == expected,
        "native source list shape"
    );
    Ok(())
}

fn recorded_pairing(raw: &[u8]) -> Result<RecordedPairing> {
    exact_list(raw, 4).context("native predecessor pairing framing")?;
    let list = Rlp::new(raw);
    let policy_version: u32 = list.val_at(0)?;
    ensure!(policy_version == 1, "native predecessor pairing policy");
    let field = |index| -> Result<[u8; 32]> {
        list.at(index)?
            .data()?
            .try_into()
            .map_err(|_| anyhow::anyhow!("native predecessor pairing field width"))
    };
    let storage_genesis = field(1)?;
    let database_id = field(2)?;
    let chain_id = field(3)?;
    ensure!(
        database_id != [0; 32],
        "native predecessor pairing database identity"
    );
    let mut encoded = RlpStream::new_list(4);
    encoded.append(&policy_version);
    encoded.append(&storage_genesis.as_slice());
    encoded.append(&database_id.as_slice());
    encoded.append(&chain_id.as_slice());
    ensure!(
        encoded.out().as_ref() == raw,
        "native predecessor pairing canonical bytes"
    );
    Ok(RecordedPairing {
        policy_version,
        storage_genesis,
        database_id,
        chain_id,
    })
}

#[cfg(test)]
mod tests;
