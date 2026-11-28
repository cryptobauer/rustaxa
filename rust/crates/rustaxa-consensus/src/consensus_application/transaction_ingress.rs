//! Admits canonical network and public transactions through the native owner.

use super::*;

impl ConsensusIngressService {
    /// Admits one canonical transaction packet and selects exact transport and
    /// public-observer leaves without exposing transaction-manager state.
    pub fn ingest_transaction_packet(
        &self,
        request: TransactionPacketIngressRequest,
    ) -> Result<TransactionPacketIngressReport> {
        let _operation = self.composition.mutation()?;
        let transaction_rlp = request.submission.transaction_rlp.clone();
        let peer_id = request.peer_id;
        let submission = self.submit_public_transaction_from_native_state(request.submission)?;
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

    /// Admits signed bytes at the head held by the application mutation guard.
    /// Production derives policy from configuration at that head. Historical
    /// fixtures supply policy and receive an error if their head has changed.
    pub fn submit_public_transaction_from_native_state(
        &self,
        request: PublicTransactionSubmissionRequest,
    ) -> Result<PublicTransactionSubmissionReport> {
        let _operation = self.composition.mutation()?;
        let envelope = LegacyTransactionEnvelope::decode(&request.transaction_rlp)
            .context("PUBLIC_TRANSACTION_DECODE_FAILED")?;
        let sender = envelope
            .sender
            .context("PUBLIC_TRANSACTION_SENDER_MISSING")?;
        let observed_block = self.final_chain.last_block_number_typed()?;
        if let production_application::ApplicationComposition::Production(source) =
            &self.composition
        {
            let request = source.admission_request(request.transaction_rlp, observed_block);
            let records = source.account_records(observed_block, &[sender.0])?;
            let account = records.into_iter().next().flatten();
            let finalized_period = self
                .final_chain
                .transaction_location(envelope.hash.0)?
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
                    sender: sender.0,
                    account_found: account.is_some(),
                    account_nonce: production_application::bounded_account_integer(&nonce)?,
                    account_balance: production_application::bounded_account_integer(&balance)?,
                    finalized_period,
                },
            );
        }
        ensure!(
            observed_block.as_u64() == request.last_block_number,
            "PUBLIC_TRANSACTION_ACCOUNT_FACTS_HEAD_MISMATCH"
        );
        let account = self
            .final_chain
            .account_at_block(observed_block, sender.0)?;
        let finalized_period = self
            .final_chain
            .transaction_location(envelope.hash.0)?
            .map(|bytes| {
                Rlp::new(&bytes)
                    .val_at::<u64>(0)
                    .context("PUBLIC_TRANSACTION_FINALIZED_LOCATION_DECODE")
            })
            .transpose()?;
        self.submit_public_transaction(
            request,
            PublicTransactionFinalChainFacts {
                sender: sender.0,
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
