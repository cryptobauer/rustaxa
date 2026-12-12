//! Reads finalized identities and transaction admission accounts.

use super::*;
use rustaxa_types::concrete_state::ConcreteAccountRecord;
use rustaxa_types::validator_signals::network::transaction_batch;

impl ApplicationScopeSource {
    pub(crate) fn with_finalized_state_in_mutation<R>(
        &self,
        scope: &ApplicationMutationScope<'_>,
        period: Option<u64>,
        read: impl FnOnce(
            &rustaxa_storage::ConcreteCheckpointReaders,
            ConcreteStateIdentity,
        ) -> Result<R>,
    ) -> Result<Option<R>> {
        let Some((committed, requested)) = self.finalized_state_identities(period)? else {
            return Ok(None);
        };
        self.concrete_state
            .with_mutation_checkpoint(scope, committed, requested, |checkpoint| {
                read(checkpoint, requested)
            })
            .map(Some)
    }

    pub(super) fn finalized_state_identities(
        &self,
        period: Option<u64>,
    ) -> Result<Option<(ConcreteStateIdentity, ConcreteStateIdentity)>> {
        let committed = read_committed_identity(&self.storage)?;
        let committed_period = committed.period.as_u64();
        let requested = match period {
            Some(period) if period > committed_period => return Ok(None),
            Some(period) if period < committed_period => {
                let bytes = self
                    .storage
                    .final_chain()
                    .block_header_raw(period)?
                    .context("PRODUCTION_QUERY_FINAL_CHAIN_HEADER_MISSING")?;
                let header =
                    StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&bytes))?;
                ConcreteStateIdentity {
                    period: FinalChainBlockNumber::new(period),
                    state_root: header.state_root.0,
                }
            }
            _ => committed,
        };
        Ok(Some((committed, requested)))
    }

    pub(crate) fn account_records(
        &self,
        expected_period: FinalChainBlockNumber,
        addresses: &[[u8; 20]],
    ) -> Result<Vec<Option<ConcreteAccountRecord>>> {
        let operation = self.mutation()?;
        let expected = self.account_identity(expected_period)?;
        #[cfg(feature = "packet_pipeline_bench")]
        let start = start_stage();
        let records = self
            .concrete_state
            .accounts(&operation, expected, addresses);
        #[cfg(feature = "packet_pipeline_bench")]
        finish_stage(TxStage::AccountConcrete, start);
        let records = records?;
        ensure!(
            records.len() == addresses.len(),
            "PRODUCTION_ACCOUNT_READ_COUNT_MISMATCH"
        );
        Ok(records)
    }

    fn account_identity(
        &self,
        expected_period: FinalChainBlockNumber,
    ) -> Result<ConcreteStateIdentity> {
        #[cfg(feature = "packet_pipeline_bench")]
        let start = start_stage();
        let expected = read_committed_identity(&self.storage);
        #[cfg(feature = "packet_pipeline_bench")]
        finish_stage(TxStage::AccountPrimary, start);
        let expected = expected?;
        ensure!(
            expected.period == expected_period,
            "PRODUCTION_ACCOUNT_HEAD_MISMATCH"
        );
        Ok(expected)
    }
}

pub(crate) fn bounded_account_integer(bytes: &[u8]) -> Result<U256> {
    ensure!(
        bytes.len() <= 32,
        "PRODUCTION_ACCOUNT_ADMISSION_WIDTH_UNAVAILABLE"
    );
    Ok(U256::from_big_endian(bytes))
}

pub(crate) struct TransactionPacketAccounts<'a> {
    source: &'a ApplicationScopeSource,
    operation: ApplicationMutationScope<'a>,
    last: Option<PacketAccount>,
    proofs: ApplicationAccountProofs,
}

struct PacketAccount {
    identity: ConcreteStateIdentity,
    sender: [u8; 20],
    record: Option<ConcreteAccountRecord>,
}

impl<'a> TransactionPacketAccounts<'a> {
    pub(in crate::consensus_application) fn new(
        source: &'a ApplicationScopeSource,
    ) -> Result<Self> {
        Ok(Self {
            source,
            operation: source.mutation()?,
            last: None,
            proofs: ApplicationAccountProofs::default(),
        })
    }

    pub(in crate::consensus_application) fn belongs_to(
        &self,
        source: &ApplicationScopeSource,
    ) -> bool {
        std::ptr::eq(self.source, source)
    }

    pub(in crate::consensus_application) fn account(
        &mut self,
        block: FinalChainBlockNumber,
        sender: [u8; 20],
    ) -> Result<Option<&ConcreteAccountRecord>> {
        // The packet holds the mutation scope through effect queuing. Publication
        // cannot change the committed root between senders in this scope.
        if !self
            .last
            .as_ref()
            .is_some_and(|account| account.identity.period == block && account.sender == sender)
        {
            transaction_batch::state_lookup();
            let identity = match &self.last {
                Some(last) if last.identity.period == block => last.identity,
                _ => self.source.account_identity(block)?,
            };
            #[cfg(feature = "packet_pipeline_bench")]
            let start = start_stage();
            let record = self.source.concrete_state.account_with_proofs(
                &self.operation,
                identity,
                sender,
                &mut self.proofs,
            );
            #[cfg(feature = "packet_pipeline_bench")]
            finish_stage(TxStage::AccountConcrete, start);
            let record = record?;
            self.last = Some(PacketAccount {
                identity,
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
