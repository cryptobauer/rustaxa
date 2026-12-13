//! Capture an execution request and its predecessor for private computation.
//! Certificate evidence binds the result to its issuer. Publication repeats
//! the checks that depend on the current application state.
use super::*;
use crate::consensus_application_runtime::{ScheduledSyncedCertificate, SyncedCertificateRejected};
use crate::final_chain_execution::FinalChainPreparedExternalEvmRewardsStatsPlan;
use crate::native_session::FinalChainPreparedNativeSession;
use crate::pbft_execution_inputs::{PbftCandidateInputs, PbftInputCapture};
use crate::pbft_execution_validation::*;
use crate::rewards_stats::{
    FinalizedRewardsPeriodFact, RewardCertVoteFact, RewardDagBlockFact, RewardTransactionFact,
};
use rustaxa_storage::ConcreteTransitionBuilder;
use rustaxa_types::codec::rlp::{dag::DagBlockRlp, pbft::SignedPbftBlockRlp};
use rustaxa_types::validator_signals::consensus::{PreparationOutcome, PreparationSample};
use rustaxa_types::{DagBlock, PbftBlockMetadata};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tiny_keccak::{Hasher, Keccak};

mod certificate;
mod prepare;
mod proposal_revalidation;

pub(super) use certificate::{qualify_certificate_from_chain, retained_certificate_context};

static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
pub struct ProductionPreparationUnavailable(pub String);
impl std::fmt::Display for ProductionPreparationUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PRODUCTION_PREPARATION_UNAVAILABLE: {}", self.0)
    }
}
impl std::error::Error for ProductionPreparationUnavailable {}
fn unavailable(reason: impl Into<String>) -> anyhow::Error {
    ProductionPreparationUnavailable(reason.into()).into()
}

/// A proof qualification refusal, distinct from unavailable native state.
#[derive(Debug)]
pub struct ProductionCertificateProofError {
    vote_hash: H256,
    code: &'static str,
}
impl std::fmt::Display for ProductionCertificateProofError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "PRODUCTION_CERTIFICATE_PROOF_NOT_QUALIFIED: {}: {:#x}",
            self.code, self.vote_hash
        )
    }
}
impl std::error::Error for ProductionCertificateProofError {}

/// A scheduler selection that changed before it could publish any state.
#[derive(Debug)]
pub struct ScheduledCertificateStale;
impl std::fmt::Display for ScheduledCertificateStale {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str("PRODUCTION_SCHEDULED_CERTIFICATE_STALE")
    }
}
impl std::error::Error for ScheduledCertificateStale {}

#[derive(Debug)]
struct ProposalPreparationStale;

impl std::fmt::Display for ProposalPreparationStale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PRODUCTION_PROPOSAL_PREPARATION_STALE")
    }
}

impl std::error::Error for ProposalPreparationStale {}

/// Ordered execution evidence bound to one application owner and its input sources.
pub struct CheckedProposalExecution {
    issuer: Arc<()>,
    execution: ValidatedPbftExecution,
    sources: Box<ProposalExecutionSources>,
    sample: Option<PreparationSample>,
    sample_completed: AtomicBool,
}

impl CheckedProposalExecution {
    pub(crate) fn period(&self) -> u64 {
        self.execution.request().context().facts().period.as_u64()
    }

    pub(crate) fn matches_candidate(&self, period: u64, block_rlp: &[u8]) -> bool {
        self.period() == period && self.execution.request().snapshot().block_rlp() == block_rlp
    }

    pub(crate) fn observe_revalidation(&self, outcome: PreparationOutcome) {
        if let Some(sample) = &self.sample
            && !self.sample_completed.swap(true, Ordering::Relaxed)
        {
            sample.finish_proposal(outcome);
        }
    }
}

impl Drop for CheckedProposalExecution {
    fn drop(&mut self) {
        self.observe_revalidation(PreparationOutcome::Ready);
    }
}

struct ProposalExecutionSources {
    inputs: Arc<PbftCandidateInputs>,
    observation: ConcreteLifecycleObservation,
}

pub enum ProposalExecutionCheck {
    Checked(CheckedProposalExecution),
    Invalid,
    Unavailable(PbftExecutionUnavailable),
}

/// Checked input evidence. It grants no voting or publication authority.
pub struct VerifiedCertificateEvidence {
    inputs: Arc<PbftCandidateInputs>,
    pub(super) request: PbftExecutionRequest,
    pub(super) pbft_gas_limit: u64,
    pub(super) encoded: Vec<u8>,
    pub(super) issuer: Arc<()>,
    pub(super) scheduler_selected: bool,
    pub(super) synced: Option<ScheduledSyncedCertificate>,
}
impl VerifiedCertificateEvidence {
    pub(super) fn publication_snapshot(
        &self,
        inputs: PbftCandidateInputs,
        rewards: Vec<Vec<u8>>,
    ) -> Result<Arc<PbftExecutionSnapshot>> {
        let original = self.request.snapshot();
        // The same captured bytes and request context produced the checked snapshot.
        // Rebuild changed inputs to preserve validation errors and equivalent encodings.
        if inputs == *self.inputs && rewards == original.reward_votes() {
            return Ok(Arc::clone(original));
        }
        let snapshot = inputs.into_snapshot(self.request.context(), rewards, limits())?;
        ensure!(
            snapshot.digest() == original.digest()
                && snapshot.block_rlp() == original.block_rlp()
                && snapshot.dag_blocks() == original.dag_blocks()
                && snapshot.transactions() == original.transactions()
                && snapshot.finalized_exclusions() == original.finalized_exclusions()
                && snapshot.reward_votes() == original.reward_votes(),
            "PRODUCTION_PUBLICATION_ORDERED_INPUT_CHANGED"
        );
        Ok(Arc::new(snapshot))
    }

    #[cfg(test)]
    pub(crate) fn check_recapture_for_test(
        request: PbftExecutionRequest,
        captured: PbftCandidateInputs,
        fresh: PbftCandidateInputs,
        rewards: Vec<Vec<u8>>,
    ) -> Result<bool> {
        let evidence = Self {
            request,
            inputs: Arc::new(captured),
            pbft_gas_limit: 0,
            encoded: Vec::new(),
            issuer: Arc::new(()),
            scheduler_selected: false,
            synced: None,
        };
        let checked = evidence.publication_snapshot(fresh, rewards)?;
        Ok(Arc::ptr_eq(&checked, evidence.request.snapshot()))
    }

    pub fn request(&self) -> &PbftExecutionRequest {
        &self.request
    }

    pub fn pbft_gas_limit(&self) -> u64 {
        self.pbft_gas_limit
    }

    pub fn request_digest(&self) -> [u8; 32] {
        self.request.digest()
    }
    pub fn certificate_digest(&self) -> [u8; 32] {
        digest(&self.encoded)
    }
    pub fn owner_epoch(&self) -> u64 {
        self.request.context().facts().state_api_epoch
    }
    pub fn prior_identity(&self) -> rustaxa_types::concrete_state::ConcreteStateIdentity {
        self.request.context().facts().prior
    }
    pub fn native_source_digest(&self) -> [u8; 32] {
        self.request.context().facts().native_prior_digest
    }
}

#[derive(Clone, Copy)]
pub(super) enum CertificateInput<'a> {
    Admitted(u64),
    Verified(u64),
    Scheduled(&'a crate::consensus_application_runtime::ScheduledCertificate<'a>),
    Synced(&'a ScheduledSyncedCertificate),
}

impl CertificateInput<'_> {
    fn round(self) -> u64 {
        match self {
            Self::Admitted(round) | Self::Verified(round) => round,
            Self::Scheduled(selection) => selection.round,
            Self::Synced(selection) => selection.round,
        }
    }
}

pub(super) struct TransitionPolicy {
    pub bridge: [u8; 20],
    pub ficus: u64,
    pub interval: u64,
    pub delay: u64,
    blocks_per_year: u32,
    committee_size: u64,
    number_of_proposers: u64,
    pub(super) epoch: u64,
}
impl TransitionPolicy {
    pub(super) fn new(config: &ConsensusApplicationBootstrap) -> Result<Self> {
        Ok(Self {
            bridge: config.final_chain.bridge_contract_address,
            ficus: config.consensus.pbft.ficus_activation_period,
            interval: config.consensus.pbft.pillar_blocks_interval,
            delay: config.final_chain.genesis_dpos.delegation_delay,
            blocks_per_year: config
                .consensus
                .pbft
                .process_synced_policy
                .dpos_blocks_per_year,
            committee_size: config.consensus.pbft.committee_size,
            number_of_proposers: config.consensus.pbft.number_of_proposers,
            epoch: NEXT_EPOCH
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .map_err(|_| unavailable("epoch exhausted"))?,
        })
    }
    fn digest(&self) -> [u8; 32] {
        let mut out = RlpStream::new_list(7);
        out.append(&b"rustaxa-pbft-system-policy".as_slice())
            .append(&1_u8)
            .append(&self.bridge.as_slice())
            .append(&self.ficus)
            .append(&self.interval)
            .append(&self.delay)
            .append(&10_000_000_u64);
        digest(&out.out())
    }
}

/// One borrowed computation source. It exposes no service, lifecycle or writer.
pub struct ApplicationTransitionContext<'a> {
    application: &'a BoundConsensusApplication,
    request: PbftExecutionRequest,
    inputs: Arc<PbftCandidateInputs>,
    observation: ConcreteLifecycleObservation,
    reward_votes: Vec<RewardCertVoteFact>,
    blocks_per_year: u32,
    verified_certificate_context: Option<Vec<u8>>,
    scheduler_selected: bool,
    synced: Option<ScheduledSyncedCertificate>,
    bridge_simulation: Option<crate::native_session::FinalChainCheckpointSimulation<'a>>,
    readers: Arc<rustaxa_storage::ConcreteCheckpointReaders>,
}
impl<'a> ApplicationTransitionContext<'a> {
    /// Return evidence only if preparation checked a certificate for this request.
    pub fn into_verified_certificate(self) -> Option<VerifiedCertificateEvidence> {
        let Self {
            application,
            request,
            inputs,
            verified_certificate_context,
            scheduler_selected,
            synced,
            ..
        } = self;
        verified_certificate_context.map(|encoded| VerifiedCertificateEvidence {
            inputs,
            pbft_gas_limit: application
                .core
                .pbft
                .pbft_gas_limit_for_period(request.snapshot().link().period),
            request,
            encoded,
            issuer: Arc::clone(&application.source.identity),
            scheduler_selected,
            synced,
        })
    }

    pub fn concrete_observation(&self) -> &ConcreteLifecycleObservation {
        &self.observation
    }

    pub fn request(&self) -> &PbftExecutionRequest {
        &self.request
    }
    /// Transfer the optional checkpoint simulation once.
    pub fn take_bridge_simulation(
        &mut self,
    ) -> Option<crate::native_session::FinalChainCheckpointSimulation<'a>> {
        self.bridge_simulation.take()
    }

    pub fn bridge_simulation_inputs(
        &self,
    ) -> (
        [u8; 20],
        &rustaxa_storage::ConcreteCheckpointReaders,
        crate::pbft_execution_validation::PbftInstructionPhase,
        bool,
    ) {
        let prior = self.observation.committed.period;
        (
            self.application.transition_policy.bridge,
            &self.readers,
            self.application
                .core
                .final_chain
                .pbft_execution_instruction_phase(prior),
            self.application
                .core
                .final_chain
                .pbft_execution_cornus(prior),
        )
    }

    pub fn bridge_simulation_header(&self) -> Result<Vec<u8>> {
        self.application
            .core
            .final_chain
            .block_header(self.observation.committed.period)?
            .context("PRODUCTION_BRIDGE_CHECKPOINT_HEADER_MISSING")
    }

    pub fn block_hash(&self, number: FinalChainBlockNumber) -> Result<Option<Vec<u8>>> {
        self.application.core.final_chain.block_hash(number)
    }
    pub fn is_native(&self, period: FinalChainBlockNumber, address: [u8; 20]) -> bool {
        self.application
            .core
            .final_chain
            .native_contract_kind(period, address)
            .is_some()
    }
    pub fn code_updates(&self, empty: bool) -> Vec<rustaxa_types::native_code::NativeCodeUpdate> {
        self.application
            .core
            .final_chain
            .native_code_updates(self.request.context().facts().period, empty)
    }
    pub fn credit_fees(&self) -> bool {
        self.application
            .core
            .final_chain
            .pre_magnolia_fee_reward_period(self.request.context().facts().period)
    }
    /// Supply gas results in the original transaction order. The count, hashes
    /// and gas prices must match the request before reward planning starts.
    pub fn plan_rewards(
        &self,
        transactions: Vec<RewardTransactionFact>,
    ) -> Result<FinalChainPreparedExternalEvmRewardsStatsPlan> {
        let expected = self.request.snapshot().transactions();
        ensure!(
            transactions.len() == expected.len(),
            "PRODUCTION_REWARDS_TRANSACTION_COUNT"
        );
        for (fact, tx) in transactions.iter().zip(expected) {
            ensure!(
                fact.hash == tx.hash && fact.gas_price == Rlp::new(&tx.rlp).val_at::<U256>(1)?,
                "PRODUCTION_REWARDS_TRANSACTION_MISMATCH"
            );
        }
        let dag_blocks = self
            .request
            .snapshot()
            .dag_blocks()
            .iter()
            .map(|entry| {
                let block = DagBlock::try_from(DagBlockRlp::new(&entry.block_rlp))?;
                let author = block.recover_sender().context("PRODUCTION_DAG_SIGNATURE")?;
                let difficulty = crate::dag::dag_manager_block_from_rlp(&entry.block_rlp)?
                    .difficulty
                    .try_into()?;
                Ok(RewardDagBlockFact {
                    author,
                    difficulty,
                    transaction_hashes: block.transactions,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let chain = &self.application.core.final_chain;
        let eligible_votes = if let Some(vote) = self.reward_votes.first() {
            chain.dpos_eligible_total_vote_count(vote.period.saturating_sub(1).into())?
        } else {
            u64::from(
                chain
                    .native_execution_configuration()
                    .rewards()
                    .committee_size,
            )
        };
        self.application
            .core
            .final_chain
            .plan_external_evm_rewards_stats(
                self.request.digest(),
                FinalizedRewardsPeriodFact {
                    period: self.request.context().facts().period.as_u64(),
                    block_author: self.request.snapshot().metadata().author,
                    blocks_per_year: self.blocks_per_year,
                    dpos_eligible_total_vote_count: eligible_votes,
                    transactions,
                    dag_blocks,
                    cert_votes: self.reward_votes.clone(),
                },
            )
    }
    pub fn execution_marker(
        &self,
        version: crate::concrete_state_projection::FinalChainConcreteProjectionVersion,
    ) -> Result<Vec<u8>> {
        use rustaxa_types::codec::rlp::concrete_lifecycle::encode_concrete_execution_marker;
        use rustaxa_types::concrete_lifecycle::{
            FinalChainConcreteExecutionMarker, FinalChainConcreteState,
        };
        let prior = self.observation.committed;
        Ok(encode_concrete_execution_marker(
            &FinalChainConcreteExecutionMarker {
                identity: self.observation.identity,
                generation: self
                    .observation
                    .generation
                    .checked_add(1)
                    .context("PRODUCTION_GENERATION_OVERFLOW")?,
                plan_hash: version.plan_hash(self.request.digest()),
                period: self.request.context().facts().period.as_u64(),
                prior_state: FinalChainConcreteState {
                    period: prior.period.as_u64(),
                    root: prior.state_root,
                },
                transactions_hash: self.request.snapshot().digest(),
                rewards_hash: digest(&self.request.snapshot().reward_votes().concat()),
            },
        ))
    }
}

pub(super) fn digest(bytes: &[u8]) -> [u8; 32] {
    let mut h = Keccak::v256();
    let mut out = [0; 32];
    h.update(bytes);
    h.finalize(&mut out);
    out
}
pub(super) fn limits() -> PbftExecutionInputLimits {
    PbftExecutionInputLimits {
        maximum_bytes: 16 * 1024 * 1024,
        maximum_dag_blocks: 4096,
        maximum_transactions: crate::pbft_execution_inputs::MAXIMUM_TRANSACTION_HASHES,
    }
}
pub(super) fn capture(
    application: &BoundConsensusApplication,
    block: &[u8],
    synced: Option<&ScheduledSyncedCertificate>,
) -> Result<PbftCandidateInputs> {
    let dag = &application.core.dag_transaction;
    match if let Some(selection) = synced {
        dag.snapshot_synced_pbft_execution_inputs(
            block,
            &selection.queue.period_data_rlp,
            limits(),
        )?
    } else {
        dag.snapshot_pbft_execution_inputs(block, limits())?
    } {
        PbftInputCapture::Ready(inputs) => Ok(inputs),
        PbftInputCapture::Unavailable(
            reason @ crate::pbft_execution_inputs::PbftInputUnavailable::MissingTransaction(_),
        ) if synced.is_some() => Err(SyncedCertificateRejected(format!("{reason:?}")).into()),
        PbftInputCapture::Unavailable(reason) => Err(unavailable(format!("{reason:?}"))),
    }
}
pub(super) fn reward_votes(
    application: &BoundConsensusApplication,
    block: &[u8],
) -> Result<(Vec<Vec<u8>>, Vec<RewardCertVoteFact>)> {
    let rlp = Rlp::new(block);
    let metadata = PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(block))?;
    let hashes: Vec<H256> = rlp.at(6)?.as_list()?;
    let selected = application
        .core
        .pbft
        .select_reward_vote_payloads(metadata.period, hashes)?;
    if !selected.accepted {
        return Err(unavailable(format!("{:?}", selected.status)));
    }
    let mut bytes = Vec::new();
    let mut facts = Vec::new();
    for record in selected.selected_records {
        let vote = crate::pbft_vote_validation::inspect_canonical_pbft_vote(&record.vote_rlp)?;
        ensure!(
            vote.signature_valid
                && vote.has_embedded_weight
                && vote.embedded_weight > 0
                && vote.vote_hash == record.hash,
            "PRODUCTION_REWARD_VOTE_SOURCE"
        );
        facts.push(RewardCertVoteFact {
            voter: vote.recovered_voter,
            weight: vote.embedded_weight,
            period: vote.period,
        });
        bytes.push(record.vote_rlp);
    }
    Ok((bytes, facts))
}

#[derive(Eq, PartialEq)]
pub(super) struct RetainedCertificateContext {
    pub(super) encoded: Vec<u8>,
    pub(super) blocks_per_year: u32,
    qualification: Option<Vec<u8>>,
}

#[test]
fn system_policy_digest_matches_v1_vector() {
    let policy = TransitionPolicy {
        bridge: [1; 20],
        ficus: 10,
        interval: 100,
        delay: 5,
        blocks_per_year: 0,
        committee_size: 0,
        number_of_proposers: 0,
        epoch: 0,
    };
    assert_eq!(
        H256(policy.digest()),
        "3fea61108a361ababbcf9e6f9e4f4b8032a062205cea187b912ff7141517e86a"
            .parse::<H256>()
            .unwrap()
    );
}
