//! One checked owner barrier for paired publication and compatible startup recovery.
use super::transition_preparation::{
    CertificateInput, capture, qualify_certificate_from_chain, retained_certificate_context,
    reward_votes,
};
use super::*;
use crate::concrete_state_projection::FinalChainConcreteStateProjection;
use crate::final_chain_execution::FinalChainEvmTransactionResult;
use crate::native_session::FinalChainFinishedNativeTransition;
use crate::transaction_service::TransactionServiceAccountNonceFact;
use rustaxa_storage::{ConcreteStateLifecycle, PreparedConcreteTransition};
use rustaxa_types::codec::rlp::concrete_lifecycle::encode_concrete_storage_catalog;
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::concrete_lifecycle::ConcreteStorageSlot;

mod publish;
mod recovery;

struct LogicalProjectionBinding {
    projection: [u8; 32],
    prior_provenance: [u8; 32],
    next_provenance: [u8; 32],
}

impl LogicalProjectionBinding {
    fn append(&self, binding: &mut RlpStream) {
        binding
            .begin_list(3)
            .append(&self.projection.as_slice())
            .append(&self.prior_provenance.as_slice())
            .append(&self.next_provenance.as_slice());
    }
}

pub(super) const RULE_KEY: &[u8] = b"rustaxa/production-owner-historical-schedule/v1";

/// One construction role retained privately by the actual execution assembly.
/// This is not a vote admission or a serialized publication permit.
pub struct ProductionOwnerPublicationAuthority {
    issuer: Arc<()>,
    epoch: u64,
}

struct PublicationPermit {
    concrete_generation: u64,
}

pub(super) struct PublicationPredecessor {
    observation: ConcreteLifecycleObservation,
    permit: Option<PublicationPermit>,
}

impl PublicationPredecessor {
    pub(super) fn new(observation: ConcreteLifecycleObservation) -> Self {
        Self {
            observation,
            permit: None,
        }
    }

    fn attach_permit(&mut self) {
        self.permit = Some(PublicationPermit {
            concrete_generation: self.observation.generation,
        });
    }
}

impl ProductionOwnerPublicationAuthority {
    pub(super) fn validate(&self, application: &BoundConsensusApplication) -> Result<()> {
        let predecessor = application.publication_predecessor()?;
        ensure!(
            Arc::ptr_eq(&self.issuer, &application.source.identity)
                && self.epoch == application.transition_policy.epoch
                && predecessor.permit.as_ref().is_some_and(
                    |permit| permit.concrete_generation == predecessor.observation.generation
                ),
            "PRODUCTION_PUBLICATION_AUTHORITY_MISMATCH"
        );
        Ok(())
    }
}

fn rule_bytes(schedule: &PbftExecutionSchedule) -> Vec<u8> {
    let mut out = RlpStream::new_list(2);
    out.append(&1_u8).append(&schedule.digest().as_slice());
    out.out().to_vec()
}

pub(super) fn check_rule_binding(
    storage: &Storage,
    schedule: &PbftExecutionSchedule,
) -> Result<()> {
    if let Some(raw) = storage.get_raw(Column::Status, RULE_KEY)? {
        ensure!(
            raw == rule_bytes(schedule),
            "PRODUCTION_DURABLE_HISTORICAL_SCHEDULE_MISMATCH"
        );
    }
    Ok(())
}

impl BoundConsensusApplication {
    fn publication_predecessor(&self) -> Result<std::sync::MutexGuard<'_, PublicationPredecessor>> {
        self.predecessor
            .lock()
            .map_err(|_| anyhow::anyhow!("PRODUCTION_PREDECESSOR_LOCK_POISONED"))
    }

    pub(super) fn is_current_concrete_observation(
        &self,
        observation: &ConcreteLifecycleObservation,
    ) -> Result<bool> {
        Ok(&self.publication_predecessor()?.observation == observation)
    }

    /// Construction-only entry for the sole closed execution owner. The old
    /// read-only restore path cannot retrieve or upgrade to this capability.
    #[doc(hidden)]
    pub fn restore_existing_for_execution_owner(
        selected: &rustaxa_config::SelectedProductionConfig,
        storage: Arc<Storage>,
        owner: Arc<ApplicationOwner>,
        schedule: PbftExecutionSchedule,
        concrete: Arc<ApplicationConcreteState>,
    ) -> Result<(Self, ProductionOwnerPublicationAuthority)> {
        ensure!(
            owner.is_for(&storage) && concrete.is_for(&owner),
            "PRODUCTION_PUBLICATION_FACTORY_OWNER"
        );
        owner.claim_execution_publisher()?;
        let application = Self::restore_existing(selected, storage, owner, schedule, concrete)?;
        let authority = ProductionOwnerPublicationAuthority {
            issuer: Arc::clone(&application.source.identity),
            epoch: application.transition_policy.epoch,
        };
        application.publication_predecessor()?.attach_permit();
        Ok((application, authority))
    }

    #[doc(hidden)]
    pub fn scheduled_pillar_checkpoint(
        &self,
        certificate: &VerifiedCertificateEvidence,
    ) -> Result<Option<u64>> {
        ensure!(
            Arc::ptr_eq(&certificate.issuer, &self.source.identity),
            "PRODUCTION_PILLAR_FOREIGN_CERTIFICATE"
        );
        let period = certificate.request.context().facts().period.as_u64();
        let (ficus, interval) = self.core.pbft.pillar_schedule();
        if !crate::pbft_application_finalization::process_pillar_after_finalization(
            ficus, interval, period,
        ) {
            return Ok(None);
        }
        let prior = crate::pbft_application_finalization::pillar_anchor_state_period(
            period,
            self.core.final_chain.dpos_delegation_delay(),
        )?;
        ensure!(
            prior < period,
            "PRODUCTION_PILLAR_REQUIRES_PREPARED_CHECKPOINT"
        );
        Ok(Some(prior))
    }
}
