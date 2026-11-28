//! Resolves slashing submitters and reports submission through the native service.

use super::*;
use crate::pbft::vote_progress::PbftVoteProgressIntent;

pub(super) fn legacy_slashing_signature_v(chain_id: u64, recovery_id: u8) -> Result<u64> {
    ensure!(
        recovery_id <= 3,
        "PBFT_PROCESS_SYNCED_SLASHING_SIGNATURE_INVALID"
    );
    if chain_id == 0 {
        return Ok(27 + u64::from(recovery_id));
    }
    chain_id
        .checked_mul(2)
        .and_then(|value| value.checked_add(35 + u64::from(recovery_id)))
        .context("PBFT_PROCESS_SYNCED_SLASHING_CHAIN_ID_OVERFLOW")
}

pub(super) fn final_chain_nonce_as_u256(nonce: &rustaxa_types::FinalChainNonce) -> Result<U256> {
    let bytes = nonce.to_bytes();
    anyhow::ensure!(
        bytes.len() <= 32,
        "PBFT_SERVICE_SLASHING_ACCOUNT_NONCE_EXCEEDS_U256"
    );
    Ok(U256::from_big_endian(&bytes))
}

pub(super) fn resolve_slashing_submitter_facts(
    final_chain: &FinalChain,
    identities: &[SlashingSubmitterIdentity],
) -> Result<Vec<SlashingSubmitterFact>> {
    resolve_slashing_submitter_facts_with(identities, |identity| {
        let account = final_chain.account(identity.address)?;
        Ok(match account {
            Some(account) => (
                final_chain_nonce_as_u256(&account.nonce)?,
                *account.balance.as_u256(),
            ),
            None => (U256::zero(), U256::zero()),
        })
    })
}

pub(super) fn resolve_slashing_submitter_facts_with(
    identities: &[SlashingSubmitterIdentity],
    mut resolve_account: impl FnMut(&SlashingSubmitterIdentity) -> Result<(U256, U256)>,
) -> Result<Vec<SlashingSubmitterFact>> {
    let mut submitters = Vec::new();
    for identity in identities {
        let (nonce, balance) = resolve_account(identity)?;
        submitters.push(SlashingSubmitterFact {
            wallet_index: identity.wallet_index,
            nonce,
            balance,
        });
        if !balance.is_zero() {
            break;
        }
    }
    Ok(submitters)
}

/// Complete native result of validation-backed PBFT vote admission.
///
/// Purpose:
/// - Publish the transactional vote-admission result together with the optional
///   Rust-owned slashing transaction effect for one composed operation.
///
/// Invariants and edge behavior:
/// - `slashing_transaction_effect` is present only for a published
///   duplicate-voter conflict with retained canonical payloads.
/// - The effect contains no signing key and no raw vote evidence; signing and
///   transaction insertion remain external leaf operations.
/// - Persistence rejection or an unpublished transition never exposes an
///   effect. FinalChain account lookup errors propagate after admission has
///   already committed, matching the external-effect ordering.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVoteAdmissionWithSlashingResult {
    /// Terminal canonical vote validation.
    pub validation: PbftCanonicalVoteValidation,
    /// Transactional runtime/persistence publication result.
    pub transaction: PbftVoteAdmissionTransactionResult,
    /// Typed slashing transaction effect for a published conflict, when any.
    pub slashing_transaction_effect: Option<SlashingTransactionEffect>,
}

/// Transport facts for one PBFT vote admission.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PbftVoteAdmissionFacts {
    /// Validation accepted the vote and publication completed its insertion.
    pub accepted: bool,
    /// Publication confirmed that the vote hash was already present.
    pub already_present: bool,
    /// The published plan marked the vote as known to the source peer.
    pub mark_vote_known: bool,
    /// The published plan selected the vote for gossip.
    pub gossip_vote: bool,
    /// Admission returned a slashing transaction effect.
    pub report_slashing: bool,
}

impl PbftVoteAdmissionWithSlashingResult {
    /// Reads the transport facts from the completed admission.
    ///
    /// An unpublished transition supplies no acceptance, duplicate or
    /// progress facts. Slashing reflects the presence of the separate effect.
    #[must_use]
    pub fn transport_facts(&self) -> PbftVoteAdmissionFacts {
        let mut facts = PbftVoteAdmissionFacts {
            report_slashing: self.slashing_transaction_effect.is_some(),
            ..Default::default()
        };
        if !self.transaction.transition_published {
            return facts;
        }

        let outcome = &self.transaction.outcome;
        if let Some(add) = &outcome.add_outcome {
            facts.accepted = self.validation.accepted && add.inserted;
            facts.already_present = add.duplicate_vote_hash;
        }
        if let Some(execution) = &outcome.execution {
            for intent in &execution.pipeline_step.progress_plan.intents {
                match intent {
                    PbftVoteProgressIntent::MarkKnown { .. } => facts.mark_vote_known = true,
                    PbftVoteProgressIntent::GossipVote { .. } => facts.gossip_vote = true,
                    _ => {}
                }
            }
        }
        facts
    }
}

impl PbftService {
    /// Applies one verified-vote slashing transaction insertion report.
    ///
    /// Accepted insertions update the bounded native duplicate cache; rejected
    /// insertions leave the proof retryable. Repeated accepted reports classify
    /// as duplicates and never count as a second submission. Signing and
    /// transaction insertion remain explicit external leaf effects.
    pub fn report_verified_vote_slashing_transaction_submission(
        &self,
        proof_hash: ethereum_types::H256,
        transaction_inserted: bool,
    ) -> Result<DoubleVotingProofSubmissionPlan> {
        self.slashing
            .report_double_voting_proof_submission(proof_hash, transaction_inserted)
    }
}
