//! Admits canonical network and public transactions through the native owner.

use std::borrow::Cow;

#[cfg(feature = "packet_pipeline_bench")]
use super::benchmark_tx::{TxStage, finish_stage, start_stage};
use super::*;
use crate::dag_transaction_service::PublicTransactionRules;
use production_application::ApplicationScopeSource;
use rustaxa_storage::application_control::{ApplicationAccountProofs, ApplicationMutationScope};
use rustaxa_types::FinalChainBlockNumber;
use rustaxa_types::concrete_state::ConcreteAccountRecord;
use rustaxa_types::validator_signals::{
    Event,
    network::{PeerTransactionOutcome as MemberOutcome, transaction_batch},
    record,
};

mod verification_cache;
pub(super) use verification_cache::TransactionVerificationCache;
#[cfg(feature = "packet_pipeline_bench")]
pub use verification_cache::TransactionVerificationCacheStats;

/// Immutable limits for signed transactions. Cornus activates at its configured period.
pub(super) struct TransactionAdmissionPolicy {
    pub(super) chain_id: u64,
    pub(super) maximum_gas: u64,
    pub(super) minimum_price: U256,
    pub(super) cornus_period: u64,
}

impl TransactionAdmissionPolicy {
    fn rules_at_head(&self, head: u64) -> PublicTransactionRules {
        PublicTransactionRules {
            expected_chain_id: self.chain_id,
            maximum_gas_limit: self.maximum_gas,
            minimum_gas_price: self.minimum_price,
            last_block_number: head,
            cornus_active: head >= self.cornus_period,
        }
    }

    pub(super) fn at_head(
        &self,
        transaction_rlp: Vec<u8>,
        head: u64,
    ) -> PublicTransactionSubmissionRequest {
        let rules = self.rules_at_head(head);
        PublicTransactionSubmissionRequest {
            transaction_rlp,
            expected_chain_id: rules.expected_chain_id,
            maximum_gas_limit: rules.maximum_gas_limit,
            minimum_gas_price: rules.minimum_gas_price,
            last_block_number: rules.last_block_number,
            cornus_active: rules.cornus_active,
        }
    }
}

pub(crate) struct TransactionPacketAccounts<'a> {
    source: &'a ApplicationScopeSource,
    _operation: ApplicationMutationScope<'a>,
    last: Option<PacketAccount>,
    proofs: ApplicationAccountProofs,
}

struct PacketAccount {
    block: FinalChainBlockNumber,
    sender: [u8; 20],
    record: Option<ConcreteAccountRecord>,
}

impl<'a> TransactionPacketAccounts<'a> {
    pub(in crate::consensus_application) fn new(
        source: &'a ApplicationScopeSource,
    ) -> Result<Self> {
        Ok(Self {
            source,
            _operation: source.mutation()?,
            last: None,
            proofs: ApplicationAccountProofs::default(),
        })
    }

    fn account(
        &mut self,
        block: FinalChainBlockNumber,
        sender: [u8; 20],
    ) -> Result<Option<&ConcreteAccountRecord>> {
        // The packet owns the mutation scope until its effects are queued.
        // Paired publication cannot replace this account's proof during that scope.
        if !self
            .last
            .as_ref()
            .is_some_and(|account| account.block == block && account.sender == sender)
        {
            transaction_batch::state_lookup();
            let record = self
                .source
                .packet_account_record(block, sender, &mut self.proofs)?;
            self.last = Some(PacketAccount {
                block,
                sender,
                record,
            });
        }
        Ok(self
            .last
            .as_ref()
            .and_then(|account| account.record.as_ref()))
    }
}

impl ConsensusIngressService {
    /// Takes the current FinalChain head for signed bytes or one packet's admission policy.
    pub(crate) fn transaction_request(
        &self,
        transaction_rlp: Vec<u8>,
    ) -> Result<PublicTransactionSubmissionRequest> {
        let head = self.final_chain.last_block_number_typed()?;
        Ok(self
            .transaction_policy
            .at_head(transaction_rlp, head.as_u64()))
    }

    /// Admits signed bytes using the configured policy and accounts at the observed head.
    pub fn submit_public_transaction_from_native_state(
        &self,
        transaction_rlp: Vec<u8>,
    ) -> Result<PublicTransactionSubmissionReport> {
        let _operation = self.composition.mutation()?;
        let envelope = LegacyTransactionEnvelope::decode_owned(transaction_rlp)
            .context("PUBLIC_TRANSACTION_DECODE_FAILED")?;
        let (report, _) = self.admit_packet_member_at_head(envelope, &mut None, None)?;
        if report.transaction_observed && report.transaction_hash.0[0] < 16 {
            record(|| {
                Event::new("dag", "transaction_admitted")
                    .sampled()
                    .digest("transaction", report.transaction_hash.0)
            });
        }
        Ok(report)
    }

    #[cfg(test)]
    pub(crate) fn submit_packet_member_at_head(
        &self,
        transaction_rlp: impl AsRef<[u8]>,
        packet_head: &mut Option<u64>,
    ) -> Result<PublicTransactionSubmissionReport> {
        self.submit_packet_member(transaction_rlp, packet_head, None)
            .map(|(report, _)| report)
    }

    /// Captures the first valid member's head and rejects later members if finalization advances.
    pub(crate) fn submit_packet_member(
        &self,
        transaction_rlp: impl AsRef<[u8]>,
        packet_head: &mut Option<u64>,
        accounts: Option<&mut TransactionPacketAccounts<'_>>,
    ) -> Result<(PublicTransactionSubmissionReport, MemberOutcome)> {
        let _operation = self.composition.mutation()?;
        #[cfg(feature = "packet_pipeline_bench")]
        let start = start_stage();
        let envelope = self
            .transaction_verification_cache
            .decode(transaction_rlp.as_ref())
            .context("PUBLIC_TRANSACTION_DECODE_FAILED");
        #[cfg(feature = "packet_pipeline_bench")]
        finish_stage(TxStage::Decode, start);
        let envelope = envelope?;
        if let Some(sender) = envelope.sender {
            transaction_batch::sender(sender.0);
        }
        let (report, outcome) =
            self.admit_packet_member_at_head(envelope, packet_head, accounts)?;
        if report.transaction_observed && report.transaction_hash.0[0] < 16 {
            record(|| {
                Event::new("dag", "transaction_peer_observed")
                    .sampled()
                    .digest("transaction", report.transaction_hash.0)
            });
        }
        Ok((report, outcome))
    }

    fn admit_packet_member_at_head(
        &self,
        envelope: LegacyTransactionEnvelope,
        packet_head: &mut Option<u64>,
        accounts: Option<&mut TransactionPacketAccounts<'_>>,
    ) -> Result<(PublicTransactionSubmissionReport, MemberOutcome)> {
        let (sender, observed) = self.transaction_context(&envelope)?;
        let head = *packet_head.get_or_insert(observed.as_u64());
        let rules = self.transaction_policy.rules_at_head(head);
        self.admit_at_observed_head(envelope, rules, sender, observed, accounts)
    }

    /// Admits one canonical transaction packet and selects exact transport and
    /// public-observer leaves without exposing transaction-manager state.
    pub fn ingest_transaction_packet(
        &self,
        request: TransactionPacketIngressRequest,
    ) -> Result<TransactionPacketIngressReport> {
        let _operation = self.composition.mutation()?;
        let transaction_rlp = request.submission.transaction_rlp.clone();
        let peer_id = request.peer_id;
        let submission = self.submit_transaction_at_head(request.submission)?;
        let newly_inserted = submission.transaction_observed;
        Ok(TransactionPacketIngressReport {
            submission,
            peer_id,
            observe_transaction: newly_inserted,
            transaction_rlp,
        })
    }

    /// Submits signed bytes with explicit account facts to exercise admission and sender validation.
    #[cfg(test)]
    pub(crate) fn submit_public_transaction(
        &self,
        request: PublicTransactionSubmissionRequest,
        final_chain_facts: PublicTransactionFinalChainFacts,
    ) -> Result<PublicTransactionSubmissionReport> {
        let _operation = self.composition.mutation()?;
        let (bytes, rules) = request.into_parts();
        let envelope = LegacyTransactionEnvelope::decode_owned(bytes)
            .context("PUBLIC_TRANSACTION_DECODE_FAILED")?;
        self.dag_transaction
            .submit_decoded_public_transaction(envelope, rules, final_chain_facts)
            .map(|(report, _)| report)
    }

    /// Rejects a changed head before account lookup or queue mutation.
    pub(super) fn submit_transaction_at_head(
        &self,
        request: PublicTransactionSubmissionRequest,
    ) -> Result<PublicTransactionSubmissionReport> {
        let _operation = self.composition.mutation()?;
        let (bytes, rules) = request.into_parts();
        let envelope = LegacyTransactionEnvelope::decode_owned(bytes)
            .context("PUBLIC_TRANSACTION_DECODE_FAILED")?;
        let (sender, observed) = self.transaction_context(&envelope)?;
        self.admit_at_observed_head(envelope, rules, sender, observed, None)
            .map(|(report, _)| report)
    }

    /// Rejects an envelope without a recovered sender before reading the finalized head.
    fn transaction_context(
        &self,
        envelope: &LegacyTransactionEnvelope,
    ) -> Result<([u8; 20], FinalChainBlockNumber)> {
        let sender = envelope
            .sender
            .context("PUBLIC_TRANSACTION_SENDER_MISSING")?;
        #[cfg(feature = "packet_pipeline_bench")]
        let start = start_stage();
        let head = self.final_chain.last_block_number_typed();
        #[cfg(feature = "packet_pipeline_bench")]
        finish_stage(TxStage::CurrentHead, start);
        Ok((sender.0, head?))
    }

    fn admit_at_observed_head(
        &self,
        envelope: LegacyTransactionEnvelope,
        rules: PublicTransactionRules,
        sender: [u8; 20],
        observed_block: FinalChainBlockNumber,
        accounts: Option<&mut TransactionPacketAccounts<'_>>,
    ) -> Result<(PublicTransactionSubmissionReport, MemberOutcome)> {
        ensure!(
            observed_block.as_u64() == rules.last_block_number,
            "PUBLIC_TRANSACTION_ACCOUNT_FACTS_HEAD_MISMATCH"
        );
        let facts = if let production_application::ApplicationComposition::Production(source) =
            &self.composition
        {
            #[cfg(feature = "packet_pipeline_bench")]
            let start = start_stage();
            let account = match accounts {
                Some(accounts) if std::ptr::eq(accounts.source, source.as_ref()) => accounts
                    .account(observed_block, sender)
                    .map(|record| record.map(Cow::Borrowed)),
                _ => source
                    .account_records(observed_block, &[sender])
                    .map(|mut records| records.pop().flatten().map(Cow::Owned)),
            };
            #[cfg(feature = "packet_pipeline_bench")]
            finish_stage(TxStage::AccountFacts, start);
            let account = account?;
            #[cfg(feature = "packet_pipeline_bench")]
            let start = start_stage();
            let finalized_period = self
                .final_chain
                .transaction_location(envelope.hash.0)
                .and_then(|location| {
                    location
                        .map(|raw| Rlp::new(&raw).val_at::<u64>(0))
                        .transpose()
                        .map_err(Into::into)
                });
            #[cfg(feature = "packet_pipeline_bench")]
            finish_stage(TxStage::DurableLocation, start);
            let finalized_period = finalized_period?;
            let nonce = account
                .as_ref()
                .map(|row| row.account.nonce.to_bytes())
                .unwrap_or_default();
            let balance = account
                .as_ref()
                .map(|row| row.account.balance.value().to_bytes_be())
                .unwrap_or_default();
            PublicTransactionFinalChainFacts {
                sender,
                account_found: account.is_some(),
                account_nonce: production_application::bounded_account_integer(&nonce)?,
                account_balance: production_application::bounded_account_integer(&balance)?,
                finalized_period,
            }
        } else {
            #[cfg(feature = "packet_pipeline_bench")]
            let start = start_stage();
            let account = self.final_chain.account_at_block(observed_block, sender);
            #[cfg(feature = "packet_pipeline_bench")]
            finish_stage(TxStage::AccountFacts, start);
            let account = account?;
            #[cfg(feature = "packet_pipeline_bench")]
            let start = start_stage();
            let finalized_period = self
                .final_chain
                .transaction_location(envelope.hash.0)
                .and_then(|location| {
                    location
                        .map(|bytes| {
                            Rlp::new(&bytes)
                                .val_at::<u64>(0)
                                .context("PUBLIC_TRANSACTION_FINALIZED_LOCATION_DECODE")
                        })
                        .transpose()
                });
            #[cfg(feature = "packet_pipeline_bench")]
            finish_stage(TxStage::DurableLocation, start);
            let finalized_period = finalized_period?;
            PublicTransactionFinalChainFacts {
                sender,
                account_found: account.is_some(),
                account_nonce: account
                    .as_ref()
                    .map(|account| {
                        production_application::bounded_account_integer(&account.nonce.to_bytes())
                    })
                    .transpose()?
                    .unwrap_or_default(),
                account_balance: account
                    .as_ref()
                    .map(|account| *account.balance.as_u256())
                    .unwrap_or_default(),
                finalized_period,
            }
        };
        let _operation = self.composition.mutation()?;
        #[cfg(feature = "packet_pipeline_bench")]
        let start = start_stage();
        let report = self
            .dag_transaction
            .submit_decoded_public_transaction(envelope, rules, facts);
        #[cfg(feature = "packet_pipeline_bench")]
        finish_stage(TxStage::Admission, start);
        report
    }
}
