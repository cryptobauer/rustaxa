//! Reads finalized identities and transaction admission accounts.

use super::*;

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
    ) -> Result<Vec<Option<rustaxa_types::concrete_state::ConcreteAccountRecord>>> {
        let records = self.read_account_state(expected_period, |operation, expected| {
            self.concrete_state.accounts(operation, expected, addresses)
        })?;
        ensure!(
            records.len() == addresses.len(),
            "PRODUCTION_ACCOUNT_READ_COUNT_MISMATCH"
        );
        Ok(records)
    }

    pub(crate) fn packet_account_record(
        &self,
        expected_period: FinalChainBlockNumber,
        address: [u8; 20],
        proofs: &mut ApplicationAccountProofs,
    ) -> Result<Option<rustaxa_types::concrete_state::ConcreteAccountRecord>> {
        self.read_account_state(expected_period, |operation, expected| {
            self.concrete_state
                .account_with_proofs(operation, expected, address, proofs)
        })
    }

    fn read_account_state<R>(
        &self,
        expected_period: FinalChainBlockNumber,
        read: impl FnOnce(&ApplicationMutationScope<'_>, ConcreteStateIdentity) -> Result<R>,
    ) -> Result<R> {
        let operation = self.mutation()?;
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
        #[cfg(feature = "packet_pipeline_bench")]
        let start = start_stage();
        let records = read(&operation, expected);
        #[cfg(feature = "packet_pipeline_bench")]
        finish_stage(TxStage::AccountConcrete, start);
        records
    }
}

pub(crate) fn bounded_account_integer(bytes: &[u8]) -> Result<U256> {
    ensure!(
        bytes.len() <= 32,
        "PRODUCTION_ACCOUNT_ADMISSION_WIDTH_UNAVAILABLE"
    );
    Ok(U256::from_big_endian(bytes))
}
