//! Validates and retains candidate DAG order and payload facts.

use super::*;

pub(super) fn pbft_candidate_dag_order_hash(
    payload: &crate::dag_service::DagRuntimeNonFinalizedSyncPayload,
) -> H256 {
    let mut stream = RlpStream::new_list(1);
    stream.begin_list(payload.storage.blocks.len());
    for block in &payload.storage.blocks {
        let bytes: &[u8] = block.hash.as_bytes();
        stream.append(&bytes);
    }
    let mut out = [0; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&stream.out());
    hasher.finalize(&mut out);
    H256(out)
}

impl PbftService {
    /// Prepares, validates, and caches the canonical DAG payload for a PBFT candidate.
    ///
    /// Cache identity is the anchor alone: a previously accepted anchor
    /// short-circuits without revalidating period, hash, or gas limit. Fresh
    /// preparation enforces live DAG period/current-anchor availability,
    /// canonical order hash, and the legacy previous-PBFT-pivot GHOST `[1]`
    /// divergence weight rule. Failed candidates publish no partial payload.
    pub fn prepare_candidate_dag(
        &self,
        dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
        period: u64,
        anchor: H256,
        expected_order_hash: H256,
        pbft_gas_limit: u64,
    ) -> Result<PbftCandidateDagPreparationStatus> {
        self.check_candidate_dag(
            dag_transaction_service,
            period,
            anchor,
            expected_order_hash,
            pbft_gas_limit,
            true,
        )
    }

    pub(super) fn check_candidate_dag(
        &self,
        dag_transaction_service: &DagTransactionService,
        period: u64,
        anchor: H256,
        expected_order_hash: H256,
        pbft_gas_limit: u64,
        cache: bool,
    ) -> Result<PbftCandidateDagPreparationStatus> {
        if cache
            && self
                .manager_state()
                .state
                .has_cached_anchor_dag_order(anchor)
        {
            return Ok(PbftCandidateDagPreparationStatus::Valid);
        }

        let Some(prepared) =
            dag_transaction_service.prepare_pbft_candidate_payload(period, anchor)?
        else {
            return Ok(PbftCandidateDagPreparationStatus::Missing);
        };
        if pbft_candidate_dag_order_hash(&prepared.payload) != expected_order_hash {
            return Ok(PbftCandidateDagPreparationStatus::OrderHashInvalid);
        }

        let chain_head = self.chain.head();
        if chain_head.last_pbft_block_hash != H256::zero() {
            let previous = self.chain.block_rlp(chain_head.last_pbft_block_hash)?;
            anyhow::ensure!(
                previous.found,
                "PBFT_CANDIDATE_DAG_PREVIOUS_PBFT_BLOCK_MISSING"
            );
            let previous = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&previous.block_rlp))
                .context("PBFT_CANDIDATE_DAG_PREVIOUS_PBFT_BLOCK_DECODE")?;
            let ghost = dag_transaction_service.dag_ghost_path(
                crate::dag_transaction_service::DagGhostPathRoot::Block(
                    previous.pivot_dag_block_hash,
                ),
            )?;
            if ghost.len() > 1
                && anchor != ghost[1]
                && prepared.total_gas > U256::from(pbft_gas_limit)
            {
                return Ok(PbftCandidateDagPreparationStatus::WeightInvalid);
            }
        }

        if cache {
            self.manager_state()
                .state
                .cache_candidate_dag_payload(anchor, prepared.payload);
        }
        Ok(PbftCandidateDagPreparationStatus::Valid)
    }

    /// Returns one previously validated candidate payload by anchor.
    ///
    /// The returned payload is owned by the caller. Unknown anchors are an
    /// explicit error because external finalization must never materialize an
    /// empty DAG bundle after candidate validation succeeded.
    pub fn cached_candidate_dag_payload(
        &self,
        dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
        anchor: H256,
    ) -> Result<crate::dag_service::DagRuntimeNonFinalizedSyncPayload> {
        let payload = self
            .manager_state()
            .state
            .cached_candidate_dag_payload(anchor)
            .ok_or_else(|| anyhow::anyhow!("PBFT_CANDIDATE_DAG_CACHE_MISSING"))?;
        dag_transaction_service.hydrate_pbft_candidate_transactions(payload)
    }

    /// Starts or replaces the native PBFT proposal cursor after bootstrap.
    ///
    /// Calls made before bootstrap completion are ignored. Proposal facts and
    /// cursor publication remain inside the native manager serialization
    /// domain; FinalChain, DAG-order, signing, and transport stay leaf effects.
    pub fn begin_proposal_session(&self, fact: PbftManagerProposalInitialFact) {
        if !self.readiness.is_ready() {
            return;
        }
        let mut manager = self.manager_state();
        manager.proposal_session_generation = manager
            .proposal_session_generation
            .checked_add(1)
            .expect("PBFT proposal cursor generation exhausted");
        manager.proposal_session = Some(create_pbft_manager_proposal_session(fact));
    }

    /// Returns and advances the current PBFT proposal cursor after bootstrap.
    ///
    /// `None` is returned before readiness or when no proposal cursor exists.
    /// The owned step remains valid after releasing the manager lock.
    pub fn proposal_session_next(&self) -> Option<PbftManagerProposalSessionStep> {
        if !self.readiness.is_ready() {
            return None;
        }
        let mut manager = self.manager_state();
        manager
            .proposal_session
            .as_mut()
            .map(next_pbft_manager_proposal_session)
    }

    /// Applies one DAG-order leaf report to the native proposal cursor.
    ///
    /// Report validation and cursor advancement occur under one manager lock.
    /// `None` means no cursor is active; all protocol rejection details remain
    /// encoded in the returned native step.
    pub fn report_proposal_dag_order(
        &self,
        report: PbftManagerProposalDagOrderReport,
    ) -> Option<PbftManagerProposalSessionStep> {
        let mut manager = self.manager_state();
        manager
            .proposal_session
            .as_mut()
            .map(|session| report_pbft_manager_proposal_dag_order(session, report))
    }

    /// Advances the active proposal cursor through every native DAG-order request.
    ///
    /// The manager lock is held only while reading or reporting one cursor
    /// step. Canonical DAG block RLP decoding, order selection, and gas-fact
    /// preparation run after releasing it under the DAG/transaction service's
    /// own lock order. Missing order is reported into the cursor as the
    /// existing terminal `MissingDagOrder` status. Storage or decode errors are
    /// returned without reporting, leaving the exact pending anchor retryable.
    /// A concurrently replaced cursor is detected by its generation and returns
    /// a stale-cursor contract step without mutating the replacement.
    pub fn proposal_session_next_with_dag(
        &self,
        dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
    ) -> Result<Option<PbftManagerProposalSessionStep>> {
        self.proposal_session_with_slack(dag_transaction_service, || false)
    }

    pub(crate) fn proposal_session_with_slack(
        &self,
        dag_transaction_service: &DagTransactionService,
        has_slack: impl Fn() -> bool,
    ) -> Result<Option<PbftManagerProposalSessionStep>> {
        if !self.readiness.is_ready() {
            return Ok(None);
        }
        // Large fresh orders can consume the voting window before gossip.
        // Prefer an earlier complete order. The first child can exceed this
        // target, and peer blocks still use the full execution input budget.
        self.proposal_with_hash_limit(dag_transaction_service, 8_192, has_slack)
    }

    pub(super) fn proposal_with_hash_limit(
        &self,
        dag_transaction_service: &DagTransactionService,
        target: u64,
        has_slack: impl Fn() -> bool,
    ) -> Result<Option<PbftManagerProposalSessionStep>> {
        let Some((mut step, expected_period, expected_generation)) = ({
            let mut manager = self.manager_state();
            let generation = manager.proposal_session_generation;
            manager.proposal_session.as_mut().map(|session| {
                (
                    next_pbft_manager_proposal_session(session),
                    session.fact.period,
                    generation,
                )
            })
        }) else {
            return Ok(None);
        };

        loop {
            if step.action != PbftManagerProposalAction::RequestDagOrder {
                return Ok(Some(step));
            }
            let requested_anchor = step.requested_anchor_hash;
            let extended = has_slack();
            let maximum = if extended { 12_288 } else { target };
            let prepared = dag_transaction_service.prepare_pbft_proposal_blocks(
                expected_period,
                requested_anchor,
                target,
                maximum,
            )?;
            // Order capture can consume the available slack. Use the shorter
            // prefix of the same order if the worker needs to return to voting.
            let (hash_prefix, extended_prefix) = prepared.as_ref().map_or((0, 0), |order| {
                if extended && has_slack() {
                    (order.hash_prefix, order.extended_prefix)
                } else {
                    (order.hash_prefix, order.hash_prefix)
                }
            });
            let report = match prepared {
                Some(prepared) => PbftManagerProposalDagOrderReport {
                    anchor_hash: requested_anchor,
                    dag_blocks: prepared
                        .blocks
                        .into_iter()
                        .map(|block| PbftManagerProposalDagBlockFact {
                            hash: block.hash,
                            gas_estimation: block.gas_estimation,
                        })
                        .collect(),
                    order_available: true,
                },
                None => PbftManagerProposalDagOrderReport {
                    anchor_hash: requested_anchor,
                    dag_blocks: Vec::new(),
                    order_available: false,
                },
            };
            let reported = self.report_proposal_dag_order_for_generation(
                expected_generation,
                report,
                hash_prefix,
                extended_prefix,
            );
            let Some(reported) = reported else {
                return Ok(None);
            };
            step = reported;
        }
    }

    pub(super) fn report_proposal_dag_order_for_generation(
        &self,
        expected_generation: u64,
        report: PbftManagerProposalDagOrderReport,
        hash_prefix: usize,
        extended_prefix: usize,
    ) -> Option<PbftManagerProposalSessionStep> {
        let mut manager = self.manager_state();
        if manager.proposal_session_generation != expected_generation {
            return Some(stale_pbft_manager_proposal_session_step());
        }
        manager.proposal_session.as_mut().map(|session| {
            crate::pbft::manager::report_local_proposal_order(
                session,
                report,
                hash_prefix,
                extended_prefix,
            )
        })
    }
}
