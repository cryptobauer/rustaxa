//! Decodes, validates, and publishes proposed blocks.

use super::*;

pub(super) fn decode_pbft_proposed_block_extra_data(
    block: &Rlp<'_>,
) -> Result<(bool, Option<H256>)> {
    if block.item_count()? != 9 {
        return Ok((false, None));
    }

    let bytes = block.at(7)?.data()?;
    ensure!(
        bytes.len() <= 1024,
        "PBFT_PROPOSED_BLOCK_EXTRA_DATA_TOO_LARGE"
    );
    let extra = Rlp::new(bytes);
    if extra.item_count().ok() != Some(6)
        || extra.val_at::<u16>(0).is_err()
        || extra.val_at::<u16>(1).is_err()
        || extra.val_at::<u16>(2).is_err()
        || extra.val_at::<u16>(3).is_err()
        || extra.val_at::<Vec<u8>>(4).is_err()
    {
        return Ok((false, None));
    }

    let pillar_hash = match extra.at(5).and_then(|value| value.data()) {
        Ok([]) => None,
        Ok(data) if data.len() == 32 => Some(H256::from_slice(data)),
        Ok(_) | Err(_) => return Ok((false, None)),
    };
    Ok((true, pillar_hash))
}

pub(crate) fn proposed_block_validation_candidate(
    entry: &ProposedBlockEntry,
    request: PbftProposedBlockAdmissionRequest,
) -> Result<PbftBlockValidationCandidate> {
    let block = Rlp::new(&entry.block_rlp);
    let item_count = block.item_count()?;
    ensure!(
        matches!(item_count, 8 | 9),
        "PBFT_PROPOSED_BLOCK_INVALID_FIELD_COUNT"
    );
    let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&entry.block_rlp))?;
    let metadata = PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(&entry.block_rlp))?;
    ensure!(
        entry.period == request.period
            && link.period == request.period
            && metadata.period == request.period,
        "PBFT_PROPOSED_BLOCK_PERIOD_MISMATCH"
    );
    ensure!(
        entry.block_hash == request.block_hash && link.block_hash == request.block_hash,
        "PBFT_PROPOSED_BLOCK_HASH_MISMATCH"
    );
    ensure!(
        entry.pivot_hash == link.pivot_dag_block_hash,
        "PBFT_PROPOSED_BLOCK_PIVOT_MISMATCH"
    );

    let reward_votes = block.at(6)?;
    ensure!(
        reward_votes.is_list(),
        "PBFT_PROPOSED_BLOCK_REWARD_VOTES_NOT_LIST"
    );
    let mut reward_vote_hashes = Vec::with_capacity(reward_votes.item_count()?);
    let mut seen = std::collections::HashSet::new();
    for vote in reward_votes.iter() {
        let hash: H256 = vote.as_val()?;
        ensure!(
            seen.insert(hash),
            "PBFT_PROPOSED_BLOCK_DUPLICATE_REWARD_VOTE"
        );
        reward_vote_hashes.push(hash);
    }
    let (extra_data_present, pillar_block_hash) = decode_pbft_proposed_block_extra_data(&block)?;

    Ok(PbftBlockValidationCandidate {
        fact: crate::pbft::manager::PbftManagerBlockValidationFact {
            block_hash: link.block_hash,
            period: link.period,
            pivot_hash: link.pivot_dag_block_hash,
            pivot_is_null: link.pivot_dag_block_hash == H256::zero(),
            dag_order_required: true,
            extra_data_required: request.extra_data_required,
            extra_data_present,
            extra_data_pillar_hash_present: pillar_block_hash.is_some(),
            pillar_block_required: request.pillar_block_required,
            pbft_chain_status:
                crate::pbft::manager::PbftManagerBlockValidationFactStatus::NotChecked,
            final_chain_hash_status:
                crate::pbft::manager::PbftManagerBlockValidationFactStatus::NotChecked,
            reward_votes_status:
                crate::pbft::manager::PbftManagerBlockValidationFactStatus::NotChecked,
            pillar_block_status:
                crate::pbft::manager::PbftManagerBlockValidationFactStatus::NotChecked,
            dag_order_status:
                crate::pbft::manager::PbftManagerBlockValidationFactStatus::NotChecked,
            dag_weight_status:
                crate::pbft::manager::PbftManagerBlockValidationFactStatus::NotChecked,
        },
        previous_pbft_block_hash: link.prev_block_hash,
        candidate_final_chain_hash: block.val_at(3)?,
        expected_order_hash: block.val_at(2)?,
        pbft_gas_limit: request.pbft_gas_limit,
        reward_vote_hashes,
        pillar_block_hash,
    })
}

/// External policy required to admit one proposed PBFT block.
///
/// The native PBFT root owns proposal lookup, canonical block decoding,
/// dependency validation, and valid-cache mutation. C++ supplies only the
/// period policy that still belongs to the genesis configuration boundary.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftProposedBlockAdmissionRequest {
    /// Proposed-block index period and expected canonical block period.
    pub period: u64,
    /// Proposed-block index hash and expected canonical signed-block hash.
    pub block_hash: H256,
    /// Gas limit used by candidate DAG divergency validation.
    pub pbft_gas_limit: u64,
    /// Whether the active hardfork requires a decodable extra-data payload.
    pub extra_data_required: bool,
    /// Whether the active schedule requires a pillar-block anchor.
    pub pillar_block_required: bool,
}

/// Terminal status for native proposed-block admission.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftProposedBlockAdmissionStatus {
    /// No proposal exists for the requested period and hash.
    Missing,
    /// The native proposal cache already records successful validation.
    AcceptedAlreadyValid,
    /// Native validation succeeded and the cache was marked valid.
    AcceptedNewlyValidated,
    /// Native validation produced a deterministic rejection or wait result.
    Rejected,
}

impl PbftProposedBlockAdmissionStatus {
    /// Returns the stable bridge representation of this terminal status.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Missing => 0,
            Self::AcceptedAlreadyValid => 1,
            Self::AcceptedNewlyValidated => 2,
            Self::Rejected => 3,
        }
    }
}

/// Terminal native proposed-block admission result.
///
/// Accepted results preserve the canonical signed block bytes for the retained
/// C++ vote/executor materialization boundary. Missing and rejected results
/// carry no payload. Decode, storage, and lock failures are returned as errors.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftProposedBlockAdmissionResult {
    /// Terminal admission classification.
    pub status: PbftProposedBlockAdmissionStatus,
    /// Canonical signed block RLP, present only for accepted results.
    pub block_rlp: Vec<u8>,
    /// Stable diagnostic code for logs and bridge consumers.
    pub error_code: &'static str,
}

impl PbftService {
    /// Admits one proposed PBFT block through the complete native service graph.
    ///
    /// The operation resolves the native proposal entry, verifies its canonical
    /// period/hash/pivot identity, decodes all immutable validation inputs,
    /// drives composed PBFT/FinalChain/reward/pillar/DAG validation, and marks
    /// the entry valid only after an accepted terminal plan. Already-valid
    /// entries bypass repeated dependency work but still undergo canonical
    /// identity decoding. Missing and deterministic validation failures are
    /// typed outcomes; malformed RLP and dependency failures are errors.
    pub fn admit_proposed_block(
        &self,
        final_chain: &FinalChain,
        dag_transaction_service: &DagTransactionService,
        request: PbftProposedBlockAdmissionRequest,
    ) -> Result<PbftProposedBlockAdmissionResult> {
        self.inspect_proposed_block(final_chain, dag_transaction_service, request, true)
    }

    pub(crate) fn inspect_proposed_block(
        &self,
        final_chain: &FinalChain,
        dag_transaction_service: &DagTransactionService,
        request: PbftProposedBlockAdmissionRequest,
        publish_validity: bool,
    ) -> Result<PbftProposedBlockAdmissionResult> {
        self.require_unguarded_historical_vote(request.period, request.block_hash)?;
        let Some(entry) = self.proposed_block(request.period, request.block_hash) else {
            return Ok(PbftProposedBlockAdmissionResult {
                status: PbftProposedBlockAdmissionStatus::Missing,
                block_rlp: Vec::new(),
                error_code: "PBFT_PROPOSED_BLOCK_ADMISSION_MISSING",
            });
        };
        let candidate = proposed_block_validation_candidate(&entry, request)?;
        if entry.is_valid {
            return Ok(PbftProposedBlockAdmissionResult {
                status: PbftProposedBlockAdmissionStatus::AcceptedAlreadyValid,
                block_rlp: entry.block_rlp,
                error_code: "PBFT_PROPOSED_BLOCK_ADMISSION_ALREADY_VALID",
            });
        }

        let plan = self.validate_pbft_block_with_dag_policy(
            final_chain,
            dag_transaction_service,
            candidate,
            publish_validity,
        )?;
        match plan.action {
            crate::pbft::manager::PbftManagerBlockValidationAction::Accept => {
                if publish_validity {
                    self.mark_proposed_block_valid(request.period, request.block_hash)?;
                }
                Ok(PbftProposedBlockAdmissionResult {
                    status: PbftProposedBlockAdmissionStatus::AcceptedNewlyValidated,
                    block_rlp: entry.block_rlp,
                    error_code: "PBFT_PROPOSED_BLOCK_ADMISSION_VALIDATED",
                })
            }
            crate::pbft::manager::PbftManagerBlockValidationAction::Reject
            | crate::pbft::manager::PbftManagerBlockValidationAction::WaitForFinalization => {
                Ok(PbftProposedBlockAdmissionResult {
                    status: PbftProposedBlockAdmissionStatus::Rejected,
                    block_rlp: Vec::new(),
                    error_code: plan.error_code,
                })
            }
            crate::pbft::manager::PbftManagerBlockValidationAction::ContractError => Err(anyhow!(
                "native proposed-block validation contract failed: {}",
                plan.error_code
            )),
            crate::pbft::manager::PbftManagerBlockValidationAction::RunCheck => Err(anyhow!(
                "native proposed-block validation returned non-terminal action: {}",
                plan.error_code
            )),
        }
    }

    /// Persists and publishes one proposed PBFT block through native service state.
    ///
    /// The supplied identity must match the canonical signed block RLP. The
    /// proposal sibling holds one write lock across validation, an unconditional
    /// durable overwrite, duplicate detection, and possible live insertion.
    /// Storage commits before memory publication. The result is `true` only for
    /// a new live entry; a duplicate returns `false` after repairing its durable
    /// row. Validation, storage, and lock failures are returned without making
    /// live state lead durable state.
    pub fn publish_proposed_block(
        &self,
        period: u64,
        block_hash: H256,
        pivot_hash: H256,
        block_rlp: Vec<u8>,
    ) -> Result<bool> {
        self.proposed_blocks()
            .push_with_storage(period, block_hash, pivot_hash, block_rlp)
    }

    /// Publishes one canonical signed proposed block from its native bytes.
    ///
    /// Rust decodes period, canonical signed-block hash, and pivot DAG hash
    /// before entering the existing durable-first proposal publication path.
    /// Malformed bytes return an error without storage or live-state mutation.
    /// `true` means a new live proposal was published; `false` means the
    /// durable row was repaired for an already-present proposal.
    pub fn publish_proposed_block_effect(
        &self,
        canonical_signed_block_rlp: Vec<u8>,
    ) -> Result<bool> {
        let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(
            canonical_signed_block_rlp.as_slice(),
        ))?;
        self.publish_proposed_block(
            link.period,
            link.block_hash,
            link.pivot_dag_block_hash,
            canonical_signed_block_rlp,
        )
    }

    pub(crate) fn publish_local_proposed_block_effect(
        &self,
        canonical_signed_block_rlp: Vec<u8>,
    ) -> Result<()> {
        if self.publish_proposed_block_effect(canonical_signed_block_rlp)? {
            self.record_local_pbft_block_proposal();
        }
        Ok(())
    }

    /// Marks one proposed PBFT block as valid in process-local state.
    ///
    /// The period and hash must identify an existing entry. Missing entries and
    /// lock failure return errors without mutation. This task performs no block
    /// validation and no storage write; callers invoke it only after the
    /// retained external validator succeeds.
    pub fn mark_proposed_block_valid(&self, period: u64, block_hash: H256) -> Result<()> {
        self.proposed_blocks().mark_valid(period, block_hash)
    }

    /// Returns an owned proposed-block entry from process-local state.
    ///
    /// The lookup is side-effect-free and returns `None` for a missing period
    /// and hash. Canonical RLP and the process-local validation bit are cloned
    /// while the sibling read lock is held; lock poison follows its fatal panic
    /// policy.
    pub fn proposed_block(&self, period: u64, block_hash: H256) -> Option<ProposedBlockEntry> {
        self.proposed_blocks().get(period, block_hash)
    }
}
