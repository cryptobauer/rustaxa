//! Constructs the ordered DAG and transaction inputs for a PBFT proposal.

use super::*;

/// Canonical candidate DAG payload plus its exact PBFT gas-domain weight.
///
/// The payload contains blocks in deterministic DAG order. Transactions stay
/// empty until finalization so the retained execution boundary observes the
/// same live non-finalized sidecar epoch as legacy `getNonfinalizedTrx`.
/// `total_gas` is accumulated as `U256`, so a maliciously large order cannot
/// wrap before PBFT-limit comparison.
pub(crate) struct DagPbftCandidatePayloadPreparation {
    pub payload: DagRuntimeNonFinalizedSyncPayload,
    pub total_gas: U256,
}

/// One canonical DAG block fact prepared for native PBFT proposal planning.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DagPbftCandidateBlockFact {
    /// Canonical DAG block hash in deterministic order.
    pub hash: H256,
    /// Canonical block gas estimate used by PBFT proposal clipping.
    pub gas_estimation: u64,
}

impl DagTransactionService {
    fn pbft_candidate_order_and_storage(
        &self,
        period: u64,
        anchor: H256,
    ) -> Result<Option<(Vec<H256>, Arc<Storage>)>> {
        let dag = self.lock_dag()?;
        let Some(next_period) = dag.state.period().checked_add(1) else {
            return Ok(None);
        };
        if period != next_period || anchor == dag.state.anchor() {
            return Ok(None);
        }
        let Some(order) = dag.state.compute_order(anchor) else {
            return Ok(None);
        };
        if order.is_empty() {
            return Ok(None);
        }
        Ok(Some((order, Arc::clone(&dag.storage))))
    }

    /// Prepares canonical hash/gas facts for one PBFT proposal order.
    ///
    /// Period, anchor availability, and order selection are captured under the
    /// DAG lock. Durable block loads and RLP decoding occur after releasing it,
    /// so proposal planning does not block DAG ingress on storage latency.
    pub(crate) fn prepare_pbft_proposal_blocks(
        &self,
        period: u64,
        anchor: H256,
    ) -> Result<Option<Vec<DagPbftCandidateBlockFact>>> {
        let Some((order, storage)) = self.pbft_candidate_order_and_storage(period, anchor)? else {
            return Ok(None);
        };
        let mut blocks = Vec::with_capacity(order.len());
        for hash in order {
            let Some(block_rlp) = storage
                .dag()
                .by_hash_rlp_optional(hash)
                .context("PBFT_PROPOSAL_DAG_BLOCK_LOAD")?
            else {
                return Ok(None);
            };
            let block = DagBlock::try_from(DagBlockRlp::new(&block_rlp))
                .context("PBFT_PROPOSAL_DAG_BLOCK_DECODE")?;
            blocks.push(DagPbftCandidateBlockFact {
                hash,
                gas_estimation: block.gas_estimation,
            });
        }
        Ok(Some(blocks))
    }

    /// Prepares one PBFT candidate's canonical DAG payload.
    ///
    /// The candidate period must be exactly the live DAG period plus one and
    /// the requested anchor must differ from the current finalized anchor,
    /// matching legacy `getDagBlockOrder` availability. Ordered blocks are
    /// loaded from canonical DAG storage. Transaction RLPs are intentionally
    /// deferred until finalization to preserve the legacy live-sidecar lookup
    /// epoch. Order selection is captured under the DAG lock; durable reads,
    /// decoding, and exact `U256` gas accumulation occur after releasing it.
    pub(crate) fn prepare_pbft_candidate_payload(
        &self,
        period: u64,
        anchor: H256,
    ) -> Result<Option<DagPbftCandidatePayloadPreparation>> {
        let Some((order, storage)) = self.pbft_candidate_order_and_storage(period, anchor)? else {
            return Ok(None);
        };

        let mut blocks = Vec::with_capacity(order.len());
        let mut total_gas = U256::zero();
        for hash in order {
            let Some(block_rlp) = storage
                .dag()
                .by_hash_rlp_optional(hash)
                .context("PBFT_CANDIDATE_DAG_BLOCK_LOAD")?
            else {
                return Ok(None);
            };
            let block = DagBlock::try_from(DagBlockRlp::new(&block_rlp))
                .context("PBFT_CANDIDATE_DAG_BLOCK_DECODE")?;
            total_gas = total_gas.saturating_add(U256::from(block.gas_estimation));
            blocks.push(DagSyncBlockRlp { hash, block_rlp });
        }

        Ok(Some(DagPbftCandidatePayloadPreparation {
            payload: DagRuntimeNonFinalizedSyncPayload {
                period,
                storage: DagNonFinalizedSyncStoragePayload {
                    blocks,
                    transactions: Vec::new(),
                },
            },
            total_gas,
        }))
    }

    /// Resolves one cached PBFT candidate's transactions at finalization time.
    ///
    /// Block order is preserved and transaction hashes are de-duplicated by
    /// first occurrence. Only the live non-finalized sidecar is consulted;
    /// queue-only, durable-pending, finalized, and missing entries are omitted,
    /// matching the retained C++ `getNonfinalizedTrx` execution boundary.
    pub(crate) fn hydrate_pbft_candidate_transactions(
        &self,
        mut payload: DagRuntimeNonFinalizedSyncPayload,
    ) -> Result<DagRuntimeNonFinalizedSyncPayload> {
        let transaction_hashes_by_block = payload
            .storage
            .blocks
            .iter()
            .map(|block| dag_block_transaction_hashes(&block.block_rlp))
            .collect::<Result<Vec<_>>>()?;
        let query = plan_non_finalized_transaction_query(&transaction_hashes_by_block);
        let requests = query
            .query_hashes
            .iter()
            .enumerate()
            .map(
                |(input_index, hash)| TransactionServiceTransactionViewRequest {
                    input_index: input_index as u64,
                    hash: hash.to_fixed_bytes(),
                },
            )
            .collect();
        let views = self.transaction.non_finalized_transaction_views(requests)?;
        payload.storage.transactions = query
            .query_hashes
            .into_iter()
            .zip(views)
            .filter_map(|(hash, view)| {
                view.found.then_some(DagTransactionStorageLookup {
                    hash,
                    found: true,
                    finalized: false,
                    tx_rlp: view.tx_rlp,
                })
            })
            .collect();
        Ok(payload)
    }
}
