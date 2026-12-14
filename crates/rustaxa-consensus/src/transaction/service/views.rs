//! Resolves pending and finalized transaction views from the native service.

use super::*;

mod finalized;

/// Request for a single transaction view lookup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionServiceTransactionViewRequest {
    /// Caller-owned input position.
    pub input_index: u64,
    /// Canonical transaction hash for the requested view.
    pub hash: [u8; 32],
}

/// Verified transaction view output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionServiceTransactionView {
    /// Caller-owned input position from the request.
    pub input_index: u64,
    /// Canonical transaction hash from the request.
    pub hash: [u8; 32],
    /// Whether a payload was found in queue, sidecar, or storage.
    pub found: bool,
    /// Source tag matching one of `TM_TRANSACTION_VIEW_SOURCE_*`.
    pub source: u8,
    /// Whether a finalized storage payload is older than a supplied sender nonce.
    pub old_finalized: bool,
    /// Canonical transaction payload. Empty when not found.
    pub tx_rlp: Vec<u8>,
}

impl TransactionServiceTransactionView {
    pub(crate) fn finalized_storage_sender(&self) -> Result<Option<[u8; 20]>> {
        let stored_source = match self.source {
            TM_TRANSACTION_VIEW_SOURCE_STORAGE_FINALIZED_REGULAR => {
                STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR
            }
            TM_TRANSACTION_VIEW_SOURCE_STORAGE_FINALIZED_SYSTEM => {
                STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM
            }
            _ => return Ok(None),
        };
        ensure!(
            self.found && keccak256(&self.tx_rlp).0 == self.hash,
            "TM_PROPOSAL_TRANSACTION_HASH_MISMATCH"
        );
        Ok(Some(
            inspect_stored_transaction_identity(&self.tx_rlp, stored_source)?.sender,
        ))
    }
}

/// Bounded transaction view lookup output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionServiceTransactionViewPlan {
    /// Number of requested items considered from the front of input.
    pub requested_count: u64,
    /// Whether lookup completed all requested views.
    pub complete: bool,
    /// Result views in input order.
    pub views: Vec<TransactionServiceTransactionView>,
}

/// Account nonce fact for finalized storage filtering.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionServiceAccountNonceFact {
    /// Sender account used by the proposal transaction.
    pub sender: [u8; 20],
    /// True when the sender account exists in FinalChain state.
    pub account_found: bool,
    /// Sender finalized nonce at proposal period.
    pub account_nonce: [u8; 32],
}

/// Request for finalized transaction filtering.
///
/// Requests preserve caller order and identity through the returned actions.
/// A zero hash is rejected before its storage lookup.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionServiceFinalizedFilterRequest {
    /// Caller-owned input position.
    pub input_index: u64,
    /// Canonical transaction identity.
    pub hash: H256,
}

/// Fact for verifying one transaction against finalized state.
///
/// Recently-finalized sidecar membership short-circuits immediately. Durable
/// storage is queried only when `sender_account_nonce >= transaction_nonce`;
/// zero hashes and storage errors fail the complete operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionServiceVerifyNotFinalizedFact {
    /// Caller-owned input position.
    pub input_index: u64,
    /// Canonical transaction identity.
    pub hash: H256,
    /// Nonce declared by the transaction.
    pub transaction_nonce: U256,
    /// Sender nonce supplied by the retained FinalChain boundary.
    pub sender_account_nonce: U256,
}

/// First finalized transaction found by native verification.
///
/// The output identifies the first finalized input in request order and its
/// native source. When every input passes, `is_finalized` is false and the
/// remaining fields use their zero/none sentinels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionServiceVerifyNotFinalizedOutcome {
    /// True when verification stopped on a finalized transaction.
    pub is_finalized: bool,
    /// Caller-owned input position, or zero when all inputs pass.
    pub input_index: u64,
    /// Finalized transaction identity, or zero when all inputs pass.
    pub hash: H256,
    /// One of the `TM_VERIFY_NOT_FINALIZED_SOURCE_*` tags.
    pub source: u8,
}

impl TransactionServiceState {
    /// Returns bounded, source-ordered transaction views from queue, sidecars, and storage.
    pub(crate) fn lookup_transaction_views(
        &self,
        requests: Vec<TransactionServiceTransactionViewRequest>,
        max_count: u64,
    ) -> Result<TransactionServiceTransactionViewPlan> {
        transaction_service_runtime_lookup_transaction_views_inner(
            self,
            requests,
            max_count,
            |stored_requests| {
                transaction_service_load_stored_transactions_from_storage(
                    self.storage.as_ref(),
                    stored_requests,
                )
            },
        )
    }

    /// Returns bounded, source-ordered finalized-period proposal views with optional nonce filtering.
    pub(crate) fn lookup_proposal_transaction_views_with_account_nonce_facts(
        &self,
        proposal_period: u64,
        requests: Vec<TransactionServiceTransactionViewRequest>,
        account_nonce_facts: Vec<TransactionServiceAccountNonceFact>,
        max_count: u64,
    ) -> Result<TransactionServiceTransactionViewPlan> {
        transaction_service_runtime_lookup_transaction_views_inner(
            self,
            requests,
            max_count,
            |stored_requests| {
                transaction_service_load_proposal_transactions_with_account_nonce_facts_from_storage(
                    self.storage.as_ref(),
                    proposal_period,
                    account_nonce_facts,
                    stored_requests,
                    false,
                )
            },
        )
    }

    /// Returns queue-only payload views.
    pub(crate) fn queue_transaction_views(
        &self,
        requests: Vec<TransactionServiceTransactionViewRequest>,
    ) -> Vec<TransactionServiceTransactionView> {
        requests
            .into_iter()
            .map(
                |request| match self.queue.transaction(H256::from(request.hash)) {
                    Some(entry) => TransactionServiceTransactionView {
                        input_index: request.input_index,
                        hash: request.hash,
                        found: true,
                        source: TM_TRANSACTION_VIEW_SOURCE_QUEUE,
                        old_finalized: false,
                        tx_rlp: entry.rlp,
                    },
                    None => TransactionServiceTransactionView {
                        input_index: request.input_index,
                        hash: request.hash,
                        found: false,
                        source: TM_TRANSACTION_VIEW_SOURCE_MISSING,
                        old_finalized: false,
                        tx_rlp: Vec::new(),
                    },
                },
            )
            .collect()
    }

    /// Returns proposal views that require an explicit account fact for each finalized sender.
    pub(crate) fn lookup_proposal_transaction_views_requiring_account_nonce_facts(
        &self,
        proposal_period: u64,
        requests: Vec<TransactionServiceTransactionViewRequest>,
        account_nonce_facts: Vec<TransactionServiceAccountNonceFact>,
        max_count: u64,
    ) -> Result<TransactionServiceTransactionViewPlan> {
        transaction_service_runtime_lookup_transaction_views_inner(
            self,
            requests,
            max_count,
            |stored_requests| {
                transaction_service_load_proposal_transactions_with_account_nonce_facts_from_storage(
                    self.storage.as_ref(),
                    proposal_period,
                    account_nonce_facts,
                    stored_requests,
                    true,
                )
            },
        )
    }

    /// Returns non-finalized/recently-finalized sidecar payload views.
    pub(crate) fn non_finalized_transaction_views(
        &self,
        requests: Vec<TransactionServiceTransactionViewRequest>,
    ) -> Result<Vec<TransactionServiceTransactionView>> {
        self.sidecar
            .lookup_payloads_ordered(
                requests
                    .into_iter()
                    .map(|request| (request.input_index, H256::from(request.hash)))
                    .collect(),
            )
            .context("TM_RUNTIME_TRANSACTION_VIEW_NON_FINALIZED_LOOKUP")?
            .into_iter()
            .map(|lookup| {
                let found = lookup.found
                    && lookup.source
                        == crate::transaction::manager::TransactionManagerSidecarLookup::SOURCE_NON_FINALIZED;
                Ok(TransactionServiceTransactionView {
                    input_index: lookup.input_index,
                    hash: lookup.hash.0,
                    found,
                    source: if found {
                        TM_TRANSACTION_VIEW_SOURCE_NON_FINALIZED_SIDECAR
                    } else {
                        TM_TRANSACTION_VIEW_SOURCE_MISSING
                    },
                    old_finalized: false,
                    tx_rlp: if found { lookup.trx_rlp } else { Vec::new() },
                })
            })
            .collect()
    }

    /// Candidate capture reads durable exclusion evidence before the sidecar.
    /// The supplied snapshot must come from this sibling's storage owner.
    pub(crate) fn pbft_execution_input_lookups(
        &self,
        snapshot: &rustaxa_storage::StorageReadSnapshot<'_>,
        hashes: &[H256],
        prior_period: u64,
        supplied: Option<&std::collections::HashMap<H256, &[u8]>>,
        budget: &mut crate::pbft_execution_inputs::PbftInputBudget<'_>,
    ) -> Result<
        crate::pbft_execution_inputs::PbftInputCapture<
            crate::pbft_execution_inputs::PbftInputLookups,
        >,
    > {
        use crate::pbft_execution_inputs::{
            PbftInputCapture, PbftInputUnavailable, exact_input_rlp,
        };
        use crate::pbft_execution_validation::PbftExecutionTransactionLookup;
        use rustaxa_storage::Column;
        let mut lookups = Vec::with_capacity(hashes.len());
        let mut payloads = Vec::new();
        let mut period_row = Vec::new();
        let mut cached = None;
        for (index, hash) in hashes.iter().copied().enumerate() {
            if let Some(location) = snapshot.get(Column::TrxPeriod, hash.as_bytes())? {
                if !budget.charge("transaction_location", location.len()) {
                    return Ok(PbftInputCapture::Unavailable(
                        PbftInputUnavailable::LocalLimit,
                    ));
                }
                let view = exact_input_rlp(&location)?;
                let count = view.item_count()?;
                ensure!(
                    matches!(count, 2 | 3),
                    "PBFT_INPUT_TRANSACTION_LOCATION_SHAPE"
                );
                let period: u64 = view.val_at(0)?;
                let position: u32 = view.val_at(1)?;
                let system = count == 3;
                if system {
                    ensure!(
                        view.val_at::<bool>(2)?,
                        "PBFT_INPUT_TRANSACTION_LOCATION_SYSTEM_FLAG"
                    );
                }
                let mut canonical = rlp::RlpStream::new_list(count);
                canonical.append(&period).append(&position);
                if system {
                    canonical.append(&true);
                }
                ensure!(
                    canonical.out().as_ref() == location.as_slice(),
                    "PBFT_INPUT_TRANSACTION_LOCATION_CANONICAL"
                );
                if period > prior_period {
                    return Ok(PbftInputCapture::Unavailable(
                        PbftInputUnavailable::FutureLocation(hash),
                    ));
                }
                if !matches!(cached, Some((number, _)) if number == period) {
                    drop(period_row);
                    let Some(data) = snapshot.get(Column::PeriodData, &period.to_le_bytes())?
                    else {
                        return Ok(PbftInputCapture::Unavailable(
                            PbftInputUnavailable::FinalizedPayloadUnavailable(hash),
                        ));
                    };
                    period_row = data;
                    cached = Some((period, finalized::FinalizedTransactions::new(&period_row)?));
                }
                let (_, transactions) = cached.as_mut().expect("loaded finalized period");
                let payload = if system {
                    let ordinary_count = transactions.count()?;
                    let system_position =
                        position.checked_sub(ordinary_count).ok_or_else(|| {
                            anyhow::anyhow!("PBFT_INPUT_SYSTEM_POSITION_BEFORE_REGULAR")
                        })?;
                    let Some(hashes) =
                        snapshot.get(Column::PeriodSystemTransactions, &period.to_le_bytes())?
                    else {
                        return Ok(PbftInputCapture::Unavailable(
                            PbftInputUnavailable::FinalizedPayloadUnavailable(hash),
                        ));
                    };
                    ensure!(
                        exact_input_rlp(&hashes)?.val_at::<H256>(system_position as usize)? == hash,
                        "PBFT_INPUT_SYSTEM_POSITION_HASH_MISMATCH"
                    );
                    let Some(payload) = snapshot.get(Column::SystemTransaction, hash.as_bytes())?
                    else {
                        return Ok(PbftInputCapture::Unavailable(
                            PbftInputUnavailable::FinalizedPayloadUnavailable(hash),
                        ));
                    };
                    payload
                } else {
                    transactions.regular(position)?
                };
                ensure!(
                    keccak256(&payload) == hash,
                    "PBFT_INPUT_DURABLE_TRANSACTION_HASH_MISMATCH"
                );
                if !budget.charge("finalized_payload", payload.len()) {
                    return Ok(PbftInputCapture::Unavailable(
                        PbftInputUnavailable::LocalLimit,
                    ));
                }
                lookups.push(PbftExecutionTransactionLookup::Finalized {
                    hash,
                    period: period.into(),
                    location_rlp: location,
                });
                payloads.push((hash, payload));
            } else if let Some(supplied) = supplied {
                let Some(&rlp) = supplied.get(&hash) else {
                    return Ok(PbftInputCapture::Unavailable(
                        PbftInputUnavailable::MissingTransaction(hash),
                    ));
                };
                if !budget.charge("supplied_transaction", rlp.len()) {
                    return Ok(PbftInputCapture::Unavailable(
                        PbftInputUnavailable::LocalLimit,
                    ));
                }
                lookups.push(PbftExecutionTransactionLookup::Included {
                    hash,
                    rlp: rlp.to_vec(),
                });
            } else {
                let mut views = self.non_finalized_transaction_views(vec![
                    TransactionServiceTransactionViewRequest {
                        input_index: index as u64,
                        hash: hash.0,
                    },
                ])?;
                ensure!(views.len() == 1, "PBFT_INPUT_SIDECAR_VIEW_COUNT");
                let view = views.pop().expect("checked one view");
                ensure!(
                    view.hash == hash.0 && view.input_index == index as u64,
                    "PBFT_INPUT_SIDECAR_VIEW_IDENTITY"
                );
                if !view.found {
                    return Ok(PbftInputCapture::Unavailable(
                        PbftInputUnavailable::MissingTransaction(hash),
                    ));
                }
                ensure!(
                    keccak256(&view.tx_rlp) == hash,
                    "PBFT_INPUT_SIDECAR_TRANSACTION_HASH_MISMATCH"
                );
                if !budget.charge("sidecar_transaction", view.tx_rlp.len()) {
                    return Ok(PbftInputCapture::Unavailable(
                        PbftInputUnavailable::LocalLimit,
                    ));
                }
                lookups.push(PbftExecutionTransactionLookup::Included {
                    hash,
                    rlp: view.tx_rlp,
                });
            }
        }
        Ok(PbftInputCapture::Ready((lookups, payloads)))
    }
}
