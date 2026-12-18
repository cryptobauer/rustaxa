//! Plans DAG and transaction publication, verifies durable facts, and commits or cancels it.

use std::borrow::Cow;

use super::*;

/// Canonical transaction payload supplied while preparing a DAG block.
#[derive(Clone, Debug)]
pub struct DagAddBlockTransactionPayload {
    /// Expected signed transaction hash.
    pub hash: H256,
    /// Canonical signed transaction RLP.
    pub transaction_rlp: Vec<u8>,
}

/// Immutable facts bound to the exact bytes from one full signed-envelope decode.
#[derive(Clone)]
pub(crate) struct DecodedDagTransaction {
    transaction_rlp: Vec<u8>,
    hash: H256,
    nonce: U256,
    sender: Option<H160>,
    gas: u64,
}

impl DecodedDagTransaction {
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        LegacyTransactionEnvelope::decode(bytes).map(Self::from_envelope)
    }

    pub(crate) fn from_envelope(envelope: LegacyTransactionEnvelope) -> Self {
        Self {
            transaction_rlp: envelope.rlp,
            hash: envelope.hash,
            nonce: envelope.nonce,
            sender: envelope.sender,
            gas: envelope.gas,
        }
    }

    pub(crate) fn transaction_rlp(&self) -> &[u8] {
        &self.transaction_rlp
    }

    pub(crate) fn hash(&self) -> H256 {
        self.hash
    }

    pub(crate) fn gas(&self) -> u64 {
        self.gas
    }
}

/// Native request for one DAG add-block preparation.
#[derive(Debug)]
pub struct DagAddBlockPrepareRequest {
    /// Expected DAG block identity.
    pub expected_hash: H256,
    /// Canonical signed DAG block RLP.
    pub block_rlp: Vec<u8>,
    /// Whether the canonical RLP hash must equal `expected_hash`.
    pub validate_hash: bool,
    /// Whether the accepted block and transactions should be persisted.
    pub save: bool,
    /// Whether the local node proposed the block.
    pub proposed: bool,
    /// Transaction payloads in block order.
    pub transactions: Vec<DagAddBlockTransactionPayload>,
}

/// Latest-account query requested for one inspected block transaction.
#[derive(Clone, Copy, Debug)]
pub struct DagAddBlockAccountRequest {
    /// Stable index into the request transaction list.
    pub input_index: u64,
    /// Recovered transaction sender.
    pub sender: H160,
}

/// Native non-mutating or cursor-opening add-block preparation.
#[derive(Debug)]
pub struct DagAddBlockPreparation {
    /// Nonzero cursor for an accepted nonterminal transition.
    pub cursor_id: u64,
    /// Candidate block level.
    pub block_level: u64,
    /// Whether the block is accepted.
    pub accepted: bool,
    /// Whether this is an idempotent persisted duplicate.
    pub duplicate: bool,
    /// Whether the block is below the live expiry level.
    pub expired: bool,
    /// Missing pivot/tip identities in deterministic order.
    pub missing_references: Vec<H256>,
    /// External latest-account queries required before completion.
    pub account_requests: Vec<DagAddBlockAccountRequest>,
}

/// Latest sender nonce for one prepared transaction.
#[derive(Clone, Copy, Debug)]
pub struct DagAddBlockAccountNonceFact {
    /// Stable transaction input index.
    pub input_index: u64,
    /// Latest FinalChain account nonce.
    pub account_nonce: U256,
}

/// Cursor-bound completion facts for one prepared add-block transition.
#[derive(Debug)]
pub struct DagAddBlockCompletion {
    /// Prepared cursor identity.
    pub cursor_id: u64,
    /// Latest account nonces for all retained transactions.
    pub account_nonce_facts: Vec<DagAddBlockAccountNonceFact>,
}

/// Durable add-block result and leaf-adapter effects.
#[derive(Debug)]
pub struct DagAddBlockCommitReport {
    /// Always true for a completed accepted cursor.
    pub accepted: bool,
    /// Whether to emit the verification event.
    pub emit_verified: bool,
    /// Whether the transport adapter should gossip the block.
    pub gossip: bool,
    /// Whether the local node proposed the block.
    pub proposed: bool,
    /// Transaction hashes erased from the native pending queue.
    pub queue_erased: Vec<H256>,
    /// Persisted DAG block and edge counters after the transition.
    pub counters: DagPersistenceCounters,
}

fn stored_add_block_plan(plan: &crate::dag::DagAddBlockEffectPlan) -> DagAddBlockStoredPlan {
    DagAddBlockStoredPlan {
        accepted: plan.accepted,
        persist_transactions: plan.persist_transactions,
        persist_block: plan.persist_block,
        add_to_graph: plan.add_to_graph,
        emit_verified: plan.emit_verified,
        gossip: plan.gossip,
        proposed: plan.proposed,
    }
}

pub(super) fn keccak256_bytes(bytes: &[u8]) -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};
    let mut hash = [0u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(bytes);
    hasher.finalize(&mut hash);
    hash
}

#[cfg(test)]
thread_local! {
    pub(super) static FALLBACK_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl DagTransactionService {
    /// Prepares one add-block transition without mutating live or durable state.
    ///
    /// The method acquires DAG then transaction, decodes and validates canonical
    /// payloads, and publishes at most one pending native cursor. Terminal
    /// duplicate, expired, or missing-reference outcomes return cursor zero.
    /// No external account lookup is performed while locks are held.
    pub fn prepare_add_block(
        &self,
        request: DagAddBlockPrepareRequest,
    ) -> Result<DagAddBlockPreparation> {
        self.prepare_add_block_with_decoded_transactions(request, &[])
    }

    pub(crate) fn prepare_add_block_with_decoded_transactions(
        &self,
        request: DagAddBlockPrepareRequest,
        decoded: &[Cow<'_, DecodedDagTransaction>],
    ) -> Result<DagAddBlockPreparation> {
        let (mut dag, transaction) = self.lock_dag_and_transaction()?;
        ensure!(
            dag.pending_add_block.is_none(),
            "DAG_ADD_BLOCK_SESSION_ALREADY_ACTIVE"
        );
        let mut block = dag_manager_block_from_rlp(&request.block_rlp)
            .context("DAG_ADD_BLOCK_PREPARE_DECODE")?;
        if request.validate_hash {
            ensure!(
                block.hash == request.expected_hash,
                "DAG_ADD_BLOCK_PREPARE_HASH_MISMATCH"
            );
        } else {
            block.hash = request.expected_hash;
        }
        let plan = dag.plan_add_block(&block, request.save, request.proposed)?;
        if !plan.accepted || plan.duplicate || plan.expired {
            return Ok(DagAddBlockPreparation {
                cursor_id: 0,
                block_level: block.level,
                accepted: plan.accepted,
                duplicate: plan.duplicate,
                expired: plan.expired,
                missing_references: plan.missing_references,
                account_requests: Vec::new(),
            });
        }

        let mut transactions = Vec::new();
        let mut account_requests = Vec::new();
        if plan.persist_transactions {
            let expected_hashes = if request.validate_hash {
                let block_hashes = dag_block_transaction_hashes(&request.block_rlp)
                    .context("DAG_ADD_BLOCK_PREPARE_TRANSACTION_HASHES")?;
                ensure!(
                    block_hashes.len() == request.transactions.len(),
                    "DAG_ADD_BLOCK_PREPARE_TRANSACTION_COUNT_MISMATCH"
                );
                block_hashes
            } else {
                request
                    .transactions
                    .iter()
                    .map(|payload| payload.hash)
                    .collect()
            };
            for (input_index, (expected_hash, payload)) in expected_hashes
                .into_iter()
                .zip(request.transactions)
                .enumerate()
            {
                ensure!(
                    expected_hash == payload.hash,
                    "DAG_ADD_BLOCK_PREPARE_TRANSACTION_ORDER_MISMATCH"
                );
                let known = decoded
                    .get(input_index)
                    .filter(|tx| tx.transaction_rlp() == payload.transaction_rlp.as_slice())
                    .map(|tx| (tx.hash, tx.nonce, tx.sender))
                    .or_else(|| {
                        if !request.proposed {
                            return None;
                        }
                        transaction
                            .queue
                            .signed_proposal_facts(expected_hash, &payload.transaction_rlp)
                            .map(|(nonce, sender)| (expected_hash, nonce, Some(sender)))
                    });
                let (hash, nonce, sender) = match known {
                    Some(facts) => facts,
                    None => {
                        #[cfg(test)]
                        FALLBACK_DECODES.set(FALLBACK_DECODES.get() + 1);
                        let envelope = LegacyTransactionEnvelope::decode(&payload.transaction_rlp)
                            .context("DAG_ADD_BLOCK_PREPARE_TRANSACTION_DECODE")?;
                        (envelope.hash, envelope.nonce, envelope.sender)
                    }
                };
                ensure!(
                    hash == payload.hash,
                    "DAG_ADD_BLOCK_PREPARE_TRANSACTION_HASH_MISMATCH"
                );
                let sender = sender.context("DAG_ADD_BLOCK_PREPARE_TRANSACTION_SENDER_MISSING")?;
                transactions.push(DagAddBlockPreparedTransaction {
                    input_index: input_index as u64,
                    hash: expected_hash,
                    trx_rlp: payload.transaction_rlp,
                    transaction_nonce: nonce.to_big_endian(),
                });
                account_requests.push(DagAddBlockAccountRequest {
                    input_index: input_index as u64,
                    sender,
                });
            }
        }

        let cursor_id = dag.next_add_block_session_id;
        dag.next_add_block_session_id = cursor_id.wrapping_add(1).max(1);
        let block_level = block.level;
        dag.pending_add_block = Some(DagAddBlockSession {
            cursor_id,
            block,
            block_rlp: request.block_rlp,
            save: request.save,
            proposed: request.proposed,
            transactions,
            plan: stored_add_block_plan(&plan),
        });
        Ok(DagAddBlockPreparation {
            cursor_id,
            block_level,
            accepted: true,
            duplicate: false,
            expired: false,
            missing_references: Vec::new(),
            account_requests,
        })
    }

    /// Completes one prepared add-block through a single shared durable batch.
    ///
    /// DAG and transaction next states are fully prevalidated before persistence.
    /// The pending cursor is retained when the batch commit fails. Neither live
    /// state is published before commit; after success both are published
    /// infallibly while DAG and transaction locks remain held.
    pub fn complete_add_block(
        &self,
        completion: DagAddBlockCompletion,
    ) -> Result<DagAddBlockCommitReport> {
        self.complete_add_block_with_commit(completion, |storage, batch| {
            storage.commit_write_batch_with_sync(batch, false)
        })
    }

    pub(super) fn complete_add_block_with_commit(
        &self,
        completion: DagAddBlockCompletion,
        commit: impl FnOnce(&Storage, StorageWriteBatch) -> Result<()>,
    ) -> Result<DagAddBlockCommitReport> {
        let (mut dag, mut transaction) = self.lock_dag_and_transaction()?;
        let session = dag
            .pending_add_block
            .as_ref()
            .context("DAG_ADD_BLOCK_SESSION_NOT_STARTED")?
            .clone();
        ensure!(
            session.cursor_id == completion.cursor_id,
            "DAG_ADD_BLOCK_SESSION_CURSOR_MISMATCH"
        );
        let current_plan = dag.plan_add_block(&session.block, session.save, session.proposed)?;
        ensure!(
            stored_add_block_plan(&current_plan) == session.plan
                && current_plan.accepted
                && !current_plan.duplicate
                && !current_plan.expired,
            "DAG_ADD_BLOCK_SESSION_STALE_PLAN"
        );

        let mut nonce_facts = BTreeMap::new();
        for fact in completion.account_nonce_facts {
            ensure!(
                nonce_facts
                    .insert(fact.input_index, fact.account_nonce)
                    .is_none(),
                "DAG_ADD_BLOCK_ACCOUNT_NONCE_FACT_DUPLICATE"
            );
        }
        ensure!(
            nonce_facts.len() == session.transactions.len(),
            "DAG_ADD_BLOCK_ACCOUNT_NONCE_FACT_COUNT_MISMATCH"
        );
        let transaction_facts = session
            .transactions
            .iter()
            .map(|input| {
                Ok(DagTransactionSaveInput {
                    input_index: input.input_index,
                    hash: input.hash,
                    transaction_rlp: input.trx_rlp.clone(),
                    transaction_nonce: U256::from_big_endian(&input.transaction_nonce),
                    sender_account_nonce: *nonce_facts
                        .get(&input.input_index)
                        .context("DAG_ADD_BLOCK_ACCOUNT_NONCE_FACT_MISSING")?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let prepared_transactions = session
            .plan
            .persist_transactions
            .then(|| prepare_dag_transactions(&transaction, transaction_facts))
            .transpose()?;
        let transaction_publication = prepared_transactions
            .as_ref()
            .map(|prepared| prepare_dag_transaction_publication(&transaction, prepared))
            .transpose()?;
        let mut next_dag_state = dag.state.clone();
        if session.plan.add_to_graph {
            next_dag_state
                .add_block(session.block.clone())
                .context("DAG_ADD_BLOCK_GRAPH_PREVALIDATE")?;
        }

        ensure!(
            Arc::ptr_eq(&dag.storage, &transaction.storage),
            "DAG_ADD_BLOCK_STORAGE_OWNER_MISMATCH"
        );
        let counters;
        let mut pending_batch = None;
        if session.plan.persist_block {
            let mut batch = dag.storage.create_write_batch();
            if let Some(prepared) = prepared_transactions.as_ref() {
                append_prepared_dag_transactions(dag.storage.as_ref(), &mut batch, prepared)?;
            }
            let (dag_blocks, dag_edges) = dag.storage.dag().append_write_to_batch(
                &mut batch,
                session.block.hash,
                session.block.level,
                session.block.tips.len() as u64,
                &session.block_rlp,
            )?;
            counters = DagPersistenceCounters {
                dag_blocks,
                dag_edges,
            };
            pending_batch = Some(batch);
        } else {
            counters = dag.persistence_counters()?;
        }

        let removed_session = dag
            .pending_add_block
            .take()
            .context("DAG_ADD_BLOCK_SESSION_DISAPPEARED_BEFORE_COMMIT")?;
        let commit_result = pending_batch
            .map(|batch| commit(dag.storage.as_ref(), batch))
            .transpose();
        if let Err(error) = commit_result {
            dag.pending_add_block = Some(removed_session);
            return Err(error).context("DAG_ADD_BLOCK_BATCH_COMMIT");
        }
        dag.state = next_dag_state;
        let queue_erased = transaction_publication
            .map(|publication| publish_dag_transactions(&mut transaction, publication))
            .into_iter()
            .flat_map(|outcome| outcome.accepted)
            .filter(|accepted| accepted.erased_from_queue)
            .map(|accepted| accepted.hash)
            .collect();
        Ok(DagAddBlockCommitReport {
            accepted: true,
            emit_verified: session.plan.emit_verified,
            gossip: session.plan.gossip,
            proposed: session.plan.proposed,
            queue_erased,
            counters,
        })
    }

    /// Idempotently aborts only the matching pending add-block cursor.
    pub fn abort_add_block(&self, cursor_id: u64) -> Result<bool> {
        let mut dag = self.lock_dag()?;
        if dag
            .pending_add_block
            .as_ref()
            .is_some_and(|session| session.cursor_id == cursor_id)
        {
            dag.pending_add_block = None;
            return Ok(true);
        }
        Ok(false)
    }
}
