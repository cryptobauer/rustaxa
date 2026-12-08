//! Records native DAG admission stages for a sampled packet.

use super::*;

use ethereum_types::H256;
use rustaxa_consensus::{DagIngressCryptoStage, DagIngressDecision, DagIngressStage};
use rustaxa_network::telemetry::{PacketCapture, PacketObjectReference};

pub(super) struct DagAdmissionTrace<'a> {
    capture: &'a mut PacketCapture,
    admission: Option<usize>,
}

impl DagIngressTrace for DagAdmissionTrace<'_> {
    fn start(&mut self, stage: DagIngressStage) -> Option<usize> {
        let label = match stage {
            DagIngressStage::PacketDecode => "dag_packet_decode",
            DagIngressStage::SyncTransactionValidation => "dag_sync_transaction_validation",
            DagIngressStage::SyncTransactionSelection => "dag_sync_transaction_selection",
            DagIngressStage::BlockDecode => "dag_block_decode",
            DagIngressStage::Precheck => "dag_precheck",
            DagIngressStage::TransactionResolution => "dag_transaction_resolution",
            DagIngressStage::ProposerAuthorization => "dag_proposer_authorization",
            DagIngressStage::VdfVerification => "dag_vdf_verification",
            DagIngressStage::GasChecks => "dag_gas_checks",
            DagIngressStage::DurablePublication => "dag_durable_publication",
            DagIngressStage::PublicationPrepare => "dag_publication_prepare",
            DagIngressStage::PublicationAccountNonces => "dag_publication_account_nonces",
            DagIngressStage::PublicationCommit => "dag_publication_commit",
        };
        self.capture.stage(
            "dag_admission",
            label,
            "started",
            Instant::now(),
            Some(self.admission?),
        )
    }

    fn finish(&mut self, stage: usize, decision: DagIngressDecision) {
        let label = match decision {
            DagIngressDecision::Decoded => "decoded",
            DagIngressDecision::Passed => "passed",
            DagIngressDecision::Committed => "committed",
            DagIngressDecision::Duplicate => PacketOutcome::DomainDuplicate.label(),
            DagIngressDecision::Rejected => PacketOutcome::DomainRejected.label(),
            DagIngressDecision::Malformed => PacketOutcome::DomainMalformed.label(),
            DagIngressDecision::HandlerError => PacketOutcome::HandlerError.label(),
        };
        self.capture.end_stage(stage, label);
    }

    fn observe_block(&mut self, hash: H256, transactions: &[H256]) {
        self.capture
            .record_reference(PacketObjectReference::Dag(hash.0));
        for hash in transactions {
            self.observe_transaction(*hash);
        }
    }

    fn observe_crypto(
        &mut self,
        stage: DagIngressCryptoStage,
        started: Instant,
        elapsed: Duration,
        passed: bool,
    ) {
        let label = match stage {
            DagIngressCryptoStage::SignatureRecovery => "dag_signature_recovery",
            DagIngressCryptoStage::VrfVerification => "dag_vrf_proof_verification",
            DagIngressCryptoStage::VdfVerification => "dag_vdf_proof_verification",
        };
        self.capture.timed_stage(
            "dag_admission",
            label,
            if passed { "passed" } else { "rejected" },
            started..started + elapsed,
            self.admission,
        );
    }

    fn observe_proof_cache(&mut self, cache_hit: bool) {
        self.capture.stage(
            "dag_admission",
            "dag_sortition_proof_cache",
            if cache_hit { "hit" } else { "miss" },
            Instant::now(),
            self.admission,
        );
    }

    fn observe_transaction(&mut self, hash: H256) {
        self.capture
            .record_reference(PacketObjectReference::Transaction(hash.0));
    }
}

pub(super) fn dag_admission_trace<'a>(
    capture: &'a mut Option<Box<PacketCapture>>,
    admission: Option<usize>,
    source: &PacketSource,
) -> Option<DagAdmissionTrace<'a>> {
    let capture = capture.as_deref_mut()?;
    capture
        .matches_source(source)
        .then_some(DagAdmissionTrace { capture, admission })
}
