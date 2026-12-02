//! Selects stored transaction payloads and validates their reported identities.

use super::*;

fn bounded_transaction_view_count(requests_len: usize, max_count: u64) -> usize {
    match max_count {
        0 => requests_len,
        _ => (max_count.min(requests_len as u64)) as usize,
    }
}

fn transaction_service_transaction_view_source_from_stored_transaction_source(
    source: u8,
) -> Result<u8> {
    match source {
        STORED_TRANSACTION_SOURCE_MISSING => Ok(TM_TRANSACTION_VIEW_SOURCE_MISSING),
        STORED_TRANSACTION_SOURCE_PENDING => Ok(TM_TRANSACTION_VIEW_SOURCE_STORAGE_PENDING),
        STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR => {
            Ok(TM_TRANSACTION_VIEW_SOURCE_STORAGE_FINALIZED_REGULAR)
        }
        STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM => {
            Ok(TM_TRANSACTION_VIEW_SOURCE_STORAGE_FINALIZED_SYSTEM)
        }
        _ => Err(anyhow!("TM_TRANSACTION_VIEW_UNKNOWN_STORED_SOURCE")),
    }
}

fn transaction_service_transaction_view_source_from_sidecar_transaction_source(
    source: u8,
) -> Result<u8> {
    match source {
        crate::transaction::manager::TransactionManagerSidecarLookup::SOURCE_NON_FINALIZED => {
            Ok(TM_TRANSACTION_VIEW_SOURCE_NON_FINALIZED_SIDECAR)
        }
        crate::transaction::manager::TransactionManagerSidecarLookup::SOURCE_RECENTLY_FINALIZED => {
            Ok(TM_TRANSACTION_VIEW_SOURCE_RECENTLY_FINALIZED_SIDECAR)
        }
        _ => Err(anyhow!("TM_TRANSACTION_VIEW_UNKNOWN_SIDECAR_SOURCE")),
    }
}

pub(super) fn transaction_service_load_stored_transactions_from_storage(
    storage: &Storage,
    requests: Vec<TransactionServiceStoredTransactionRequest>,
) -> Result<Vec<TransactionServiceStoredTransactionLookup>> {
    let requests = requests
        .into_iter()
        .map(|request| StoredTransactionLookupRequest {
            input_index: request.input_index,
            hash: H256::from(request.hash),
        })
        .collect();

    load_stored_transactions(storage, requests)
        .context("TM_TRANSACTION_RLP_STORAGE_LOOKUP")?
        .into_iter()
        .map(|lookup| {
            Ok(TransactionServiceStoredTransactionLookup {
                hash: lookup.hash.0,
                found: lookup.found,
                source: lookup.source,
                old_finalized: false,
                tx_rlp: lookup.tx_rlp,
            })
        })
        .collect()
}

pub(super) fn transaction_service_load_proposal_transactions_with_account_nonce_facts_from_storage(
    storage: &Storage,
    _proposal_period: u64,
    account_nonce_facts: Vec<TransactionServiceAccountNonceFact>,
    requests: Vec<TransactionServiceStoredTransactionRequest>,
    require_finalized_account_nonce_fact: bool,
) -> Result<Vec<TransactionServiceStoredTransactionLookup>> {
    let account_nonce_facts: HashMap<H160, (bool, U256)> = account_nonce_facts
        .into_iter()
        .map(|fact| {
            (
                H160::from(fact.sender),
                (
                    fact.account_found,
                    U256::from_big_endian(&fact.account_nonce),
                ),
            )
        })
        .collect();

    let lookups = transaction_service_load_stored_transactions_from_storage(storage, requests)?;

    lookups
        .into_iter()
        .map(|mut lookup| {
            if !lookup.found || !is_finalized_stored_transaction_source(lookup.source) {
                return Ok(lookup);
            }

            let expected_hash = H256::from(lookup.hash);
            ensure!(
                keccak256(&lookup.tx_rlp) == expected_hash,
                "TM_PROPOSAL_TRANSACTION_HASH_MISMATCH"
            );
            let identity = inspect_stored_transaction_identity(&lookup.tx_rlp, lookup.source)
                .context("TM_PROPOSAL_TRANSACTION_IDENTITY_INSPECT_FAILED")?;
            let account_nonce = account_nonce_facts
                .get(&H160::from(identity.sender))
                .copied();
            ensure!(
                account_nonce.is_some() || !require_finalized_account_nonce_fact,
                "TM_PROPOSAL_FINALIZED_ACCOUNT_NONCE_FACT_MISSING"
            );
            let account_nonce = account_nonce.unwrap_or((false, U256::zero()));

            if account_nonce.0 && account_nonce.1 > identity.nonce {
                lookup.found = false;
                lookup.old_finalized = true;
                lookup.tx_rlp.clear();
            }
            Ok(lookup)
        })
        .collect()
}

fn is_finalized_stored_transaction_source(source: u8) -> bool {
    source == STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR
        || source == STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM
}

pub(super) fn inspect_stored_transaction_identity(
    tx_rpl: &[u8],
    source: u8,
) -> Result<StoredTransactionIdentity> {
    let tx = if source == STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM {
        LegacyTransactionEnvelope::decode_system(tx_rpl)
    } else {
        LegacyTransactionEnvelope::decode(tx_rpl)
    }
    .context("TM_TRANSACTION_RLP_PARSE_FAILED")?;
    let sender = tx
        .sender
        .ok_or_else(|| anyhow!("TM_TRANSACTION_RLP_SENDER_RECOVERY_FAILED"))?;

    Ok(StoredTransactionIdentity {
        sender: sender.0,
        nonce: tx.nonce,
    })
}

pub(super) fn transaction_service_runtime_lookup_transaction_views_inner(
    runtime: &TransactionServiceState,
    requests: Vec<TransactionServiceTransactionViewRequest>,
    max_count: u64,
    transaction_lookup: impl FnOnce(
        Vec<TransactionServiceStoredTransactionRequest>,
    ) -> Result<Vec<TransactionServiceStoredTransactionLookup>>,
) -> Result<TransactionServiceTransactionViewPlan> {
    let total_requests = requests.len();
    let requested_count = bounded_transaction_view_count(total_requests, max_count) as u64;
    let mut views = Vec::with_capacity(requested_count as usize);
    let mut sidecar_requests = Vec::new();
    let mut sidecar_view_indexes = Vec::new();

    for request in requests.into_iter().take(requested_count as usize) {
        let hash = H256::from(request.hash);
        let queue_view = runtime.queue.transaction(hash);

        let mut view = TransactionServiceTransactionView {
            input_index: request.input_index,
            hash: request.hash,
            found: false,
            source: TM_TRANSACTION_VIEW_SOURCE_MISSING,
            old_finalized: false,
            tx_rlp: Vec::new(),
        };

        if let Some(entry) = queue_view {
            view.found = true;
            view.source = TM_TRANSACTION_VIEW_SOURCE_QUEUE;
            view.tx_rlp = entry.rlp;
            views.push(view);
            continue;
        }

        let view_index = views.len();
        views.push(view);
        sidecar_requests.push((request.input_index, hash));
        sidecar_view_indexes.push(view_index);
    }

    if !sidecar_requests.is_empty() {
        let sidecar_lookups = runtime
            .sidecar
            .lookup_payloads_ordered(
                sidecar_requests
                    .into_iter()
                    .map(|request| (request.0, request.1))
                    .collect(),
            )
            .context("TM_RUNTIME_TRANSACTION_VIEW_SIDECAR_LOOKUP")?;
        ensure!(
            sidecar_lookups.len() == sidecar_view_indexes.len(),
            "TM_RUNTIME_TRANSACTION_VIEW_SIDECAR_RESULT_COUNT_MISMATCH"
        );

        let mut storage_requests = Vec::new();
        let mut storage_view_indexes = Vec::new();
        for (idx, lookup) in sidecar_lookups.into_iter().enumerate() {
            let view_index = sidecar_view_indexes[idx];
            if lookup.found {
                let source =
                    transaction_service_transaction_view_source_from_sidecar_transaction_source(
                        lookup.source,
                    )
                    .context("TM_RUNTIME_TRANSACTION_VIEW_SIDECAR_SOURCE")?;
                views[view_index].found = true;
                views[view_index].source = source;
                views[view_index].tx_rlp = lookup.trx_rlp;
            } else {
                storage_requests.push(TransactionServiceStoredTransactionRequest {
                    input_index: lookup.input_index,
                    hash: lookup.hash.0,
                });
                storage_view_indexes.push(view_index);
            }
        }

        if !storage_requests.is_empty() {
            let stored_lookups = transaction_lookup(storage_requests)?;
            ensure!(
                stored_lookups.len() == storage_view_indexes.len(),
                "TM_RUNTIME_TRANSACTION_VIEW_STORED_RESULT_COUNT_MISMATCH"
            );
            for (idx, lookup) in stored_lookups.into_iter().enumerate() {
                let view_index = storage_view_indexes[idx];
                views[view_index].found = lookup.found;
                views[view_index].old_finalized = lookup.old_finalized;
                views[view_index].tx_rlp = lookup.tx_rlp;
                views[view_index].source =
                    transaction_service_transaction_view_source_from_stored_transaction_source(
                        lookup.source,
                    )
                    .context("TM_RUNTIME_TRANSACTION_VIEW_STORED_SOURCE")?;
            }
        }
    }

    Ok(TransactionServiceTransactionViewPlan {
        requested_count,
        complete: requested_count == total_requests as u64,
        views,
    })
}
