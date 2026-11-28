//! Admits canonical network and public transactions through the native owner.

use super::*;
use rustaxa_types::FinalChainBlockNumber;

/// Immutable limits for signed transactions. Cornus activates at its configured period.
pub(super) struct TransactionAdmissionPolicy {
    pub(super) chain_id: u64,
    pub(super) maximum_gas: u64,
    pub(super) minimum_price: U256,
    pub(super) cornus_period: u64,
}

impl TransactionAdmissionPolicy {
    pub(super) fn at_head(
        &self,
        transaction_rlp: Vec<u8>,
        head: u64,
    ) -> PublicTransactionSubmissionRequest {
        PublicTransactionSubmissionRequest {
            transaction_rlp,
            expected_chain_id: self.chain_id,
            maximum_gas_limit: self.maximum_gas,
            minimum_gas_price: self.minimum_price,
            last_block_number: head,
            cornus_active: head >= self.cornus_period,
        }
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
        self.submit_packet_member_at_head(transaction_rlp, &mut None)
    }

    /// Captures the first valid member's head and rejects later members if finalization advances.
    pub(crate) fn submit_packet_member_at_head(
        &self,
        transaction_rlp: Vec<u8>,
        packet_head: &mut Option<u64>,
    ) -> Result<PublicTransactionSubmissionReport> {
        let _operation = self.composition.mutation()?;
        let (hash, sender, observed) = self.transaction_context(&transaction_rlp)?;
        let head = *packet_head.get_or_insert(observed.as_u64());
        let request = self.transaction_policy.at_head(transaction_rlp, head);
        self.admit_at_observed_head(request, hash, sender, observed)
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

    /// Submits canonical public transaction bytes through the native owner.
    ///
    /// The native-state entry point supplies exact external-EVM account facts; Rust owns
    /// envelope decoding, verification, duplicate handling, queue mutation,
    /// and observer-effect selection.
    pub(crate) fn submit_public_transaction(
        &self,
        request: PublicTransactionSubmissionRequest,
        final_chain_facts: PublicTransactionFinalChainFacts,
    ) -> Result<PublicTransactionSubmissionReport> {
        let _operation = self.composition.mutation()?;
        self.dag_transaction
            .submit_public_transaction(request, final_chain_facts)
    }

    /// Rejects a changed head before account lookup or queue mutation.
    pub(super) fn submit_transaction_at_head(
        &self,
        request: PublicTransactionSubmissionRequest,
    ) -> Result<PublicTransactionSubmissionReport> {
        let _operation = self.composition.mutation()?;
        let (hash, sender, observed) = self.transaction_context(&request.transaction_rlp)?;
        self.admit_at_observed_head(request, hash, sender, observed)
    }

    /// Validates the envelope and recovers its sender before reading the finalized head.
    fn transaction_context(
        &self,
        transaction_rlp: &[u8],
    ) -> Result<(H256, [u8; 20], FinalChainBlockNumber)> {
        let envelope = LegacyTransactionEnvelope::decode(transaction_rlp)
            .context("PUBLIC_TRANSACTION_DECODE_FAILED")?;
        let sender = envelope
            .sender
            .context("PUBLIC_TRANSACTION_SENDER_MISSING")?;
        Ok((
            envelope.hash,
            sender.0,
            self.final_chain.last_block_number_typed()?,
        ))
    }

    fn admit_at_observed_head(
        &self,
        request: PublicTransactionSubmissionRequest,
        hash: H256,
        sender: [u8; 20],
        observed_block: FinalChainBlockNumber,
    ) -> Result<PublicTransactionSubmissionReport> {
        ensure!(
            observed_block.as_u64() == request.last_block_number,
            "PUBLIC_TRANSACTION_ACCOUNT_FACTS_HEAD_MISMATCH"
        );
        if let production_application::ApplicationComposition::Production(source) =
            &self.composition
        {
            let records = source.account_records(observed_block, &[sender])?;
            let account = records.into_iter().next().flatten();
            let finalized_period = self
                .final_chain
                .transaction_location(hash.0)?
                .map(|raw| Rlp::new(&raw).val_at::<u64>(0))
                .transpose()?;
            let nonce = account
                .as_ref()
                .map(|row| row.account.nonce.to_bytes())
                .unwrap_or_default();
            let balance = account
                .as_ref()
                .map(|row| row.account.balance.value().to_bytes_be())
                .unwrap_or_default();
            return self.submit_public_transaction(
                request,
                PublicTransactionFinalChainFacts {
                    sender,
                    account_found: account.is_some(),
                    account_nonce: production_application::bounded_account_integer(&nonce)?,
                    account_balance: production_application::bounded_account_integer(&balance)?,
                    finalized_period,
                },
            );
        }
        let account = self.final_chain.account_at_block(observed_block, sender)?;
        let finalized_period = self
            .final_chain
            .transaction_location(hash.0)?
            .map(|bytes| {
                Rlp::new(&bytes)
                    .val_at::<u64>(0)
                    .context("PUBLIC_TRANSACTION_FINALIZED_LOCATION_DECODE")
            })
            .transpose()?;
        self.submit_public_transaction(
            request,
            PublicTransactionFinalChainFacts {
                sender,
                account_found: account.is_some(),
                account_nonce: account
                    .as_ref()
                    .map(|account| U256::from_big_endian(&account.nonce.to_bytes()))
                    .unwrap_or_default(),
                account_balance: account
                    .as_ref()
                    .map(|account| U256::from_big_endian(&account.balance.to_snapshot_bytes()))
                    .unwrap_or_default(),
                finalized_period,
            },
        )
    }
}
