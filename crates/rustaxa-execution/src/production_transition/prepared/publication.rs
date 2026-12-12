//! Publish a verified transition through the application owner.

use super::*;

impl PreparedVerifiedProductionTransition {
    #[cfg(all(test, feature = "production_integration_test"))]
    pub(crate) fn assert_projection_matches(&self, scalar: &Self, count: usize) {
        let actual = &self.transition;
        let expected = &scalar.transition;
        let receipts = |prepared: &Self| {
            let mut cumulative = 0;
            prepared
                .results()
                .map(|(tx, result)| {
                    cumulative += gas_used(result);
                    let output = publication_result(tx, result, cumulative);
                    assert_eq!(output.status, 1);
                    output.receipt_rlp
                })
                .collect::<Vec<_>>()
        };

        assert_eq!(actual.projection.transaction_effects.len(), count);
        assert!(
            actual
                .projection
                .transaction_effects
                .windows(2)
                .all(|pair| { pair[0].intermediate_state != pair[1].intermediate_state })
        );
        assert!(
            actual
                .projection
                .transaction_effects
                .iter()
                .all(|effect| !effect.accounts.is_empty())
        );
        assert_eq!(
            actual.projection.post_rewards_state.root,
            self.next_identity().state_root
        );
        assert_eq!(actual.native_replay.rewards, expected.native_replay.rewards);
        assert!(!actual.native_replay.rewards.boundaries.is_empty());
        assert_eq!(
            encode_concrete_state_projection(&actual.projection),
            encode_concrete_state_projection(&expected.projection)
        );
        assert_eq!(receipts(self), receipts(scalar));
        assert_eq!(actual.marker, expected.marker);
    }

    pub(crate) fn publish(
        self,
        application: &rustaxa_consensus::BoundConsensusApplication,
        authority: &rustaxa_consensus::ProductionOwnerPublicationAuthority,
        stop: u8,
    ) -> Result<ConcreteStateIdentity> {
        let Self {
            transition,
            evidence,
        } = self;
        let period = transition.next_identity().period.as_u64();
        let mut outcomes = FinalizedOutcomes::start();
        let mut cumulative = 0_u64;
        let mut results = Vec::with_capacity(transition.transactions.len());
        for (transaction, result) in transition.transactions {
            if let Some(outcomes) = &mut outcomes {
                outcomes.observe(&transaction, &result);
            }
            cumulative = cumulative
                .checked_add(gas_used(&result))
                .ok_or_else(|| anyhow::anyhow!("PRODUCTION_GAS_SUM_OVERFLOW"))?;
            results.push(publication_result(&transaction, &result, cumulative));
        }
        let pillar = application
            .scheduled_pillar_checkpoint(&evidence)?
            .map(|period| {
                application.with_finalized_execution_state(period.into(), |state| {
                    ensure!(
                        state.period().as_u64() == period,
                        "PRODUCTION_PILLAR_ANCHOR_ABOVE_HEAD"
                    );
                    let identity = state.with_evm_checkpoint(|_, identity| Ok(identity))?;
                    let (bridge_root, bridge_epoch) =
                        crate::production_dag_gas::pillar_bridge_values(state)?;
                    Ok((identity, bridge_root, bridge_epoch))
                })
            })
            .transpose()?;
        let workload = (metrics_enabled() || capture_enabled())
            .then(|| (evidence.request().clone(), evidence.pbft_gas_limit()));
        let mut signals = PublicationSignals::new();
        let publication = application.publish_verified_transition(
            authority,
            evidence,
            transition.concrete,
            transition.native,
            transition.projection,
            &transition.system_transactions,
            pillar,
            (&transition.native_replay, &transition.lifecycle),
            transition.marker,
            results,
            stop,
            &mut signals,
        );
        let durable = signals.is_durable();
        drop(signals);
        if let Some(outcomes) = outcomes {
            outcomes.publish(period, durable);
        }
        if publication.is_ok()
            && let Some((request, gas_limit)) = workload
        {
            let snapshot = request.snapshot();
            let link = snapshot.link();
            PBFT_ORDERED_WORK.set(0, snapshot.dag_blocks().len() as u64);
            PBFT_ORDERED_WORK.set(1, snapshot.transactions().len() as u64);
            PBFT_ORDERED_WORK.set(2, cumulative);
            PBFT_ORDERED_WORK.set(3, gas_limit);
            if capture_enabled() {
                for transaction in snapshot.transactions() {
                    if transaction.hash.0[0] < 16 {
                        record(|| {
                            Event::new("dag", "transaction_ordered")
                                .number("period", link.period)
                                .digest("candidate", link.block_hash.0)
                                .digest("transaction", transaction.hash.0)
                        });
                    }
                }
            }
        }
        publication
    }
    /// Proposed state identity. Publication can still fail.
    pub fn next_identity(&self) -> ConcreteStateIdentity {
        self.transition.next_identity()
    }
    pub fn changed_accounts(&self) -> &[ConcreteObserverAccountChange] {
        self.transition.changed_accounts()
    }
    pub fn results(
        &self,
    ) -> impl Iterator<Item = (&ExecutionTransaction, &TransactionExecutionResult)> {
        self.transition.results()
    }
    pub fn request_digest(&self) -> [u8; 32] {
        self.transition.request_digest()
    }
    pub fn certificate_digest(&self) -> [u8; 32] {
        self.evidence.certificate_digest()
    }
    pub fn total_reward(&self) -> &rustaxa_types::DposTokenAmount {
        self.transition.total_reward()
    }
}
