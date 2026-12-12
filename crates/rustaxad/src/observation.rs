//! Validate committed observations before queuing them for public delivery.

use anyhow::Result;
use rustaxa_consensus::{
    ConsensusObservationReport, ConsensusObservationRequest, ConsensusObserverPort, DagBlockView,
};
use rustaxa_types::{PillarBlockData, transaction::LegacyTransactionEnvelope};

/// Call the host only after the event payload passes the checks for its kind.
pub struct Observer<F>(pub F);

impl<F: Fn(&ConsensusObservationRequest, Option<&DagBlockView>)> ConsensusObserverPort
    for Observer<F>
{
    fn observe(&self, request: &ConsensusObservationRequest) -> Result<ConsensusObservationReport> {
        let mut dag = None;
        let error_code = match request.kind {
            1 => match LegacyTransactionEnvelope::decode(&request.canonical_rlp) {
                Ok(transaction) if transaction.hash.0 == request.hash => "",
                _ => "OBSERVED_TRANSACTION_HASH_MISMATCH",
            },
            2 => match DagBlockView::from_observed_rlp(&request.canonical_rlp) {
                Ok(block) if block.hash == request.hash => {
                    dag = Some(block);
                    ""
                }
                _ => "OBSERVED_DAG_BLOCK_HASH_MISMATCH",
            },
            3 => match PillarBlockData::decode_rlp(&request.canonical_rlp) {
                Ok(data) if data.pillar_block.hash().0 == request.hash => "",
                _ => "OBSERVED_PILLAR_BLOCK_HASH_MISMATCH",
            },
            // The runner obtains the hash from the durable FinalChain block before delivery.
            _ if request.is_finalized_block() => {
                if request.period != 0 && request.canonical_rlp.is_empty() {
                    ""
                } else {
                    "OBSERVED_FINALIZED_BLOCK_INVALID"
                }
            }
            _ => "OBSERVATION_KIND_UNSUPPORTED",
        };
        let succeeded = error_code.is_empty();
        if succeeded {
            (self.0)(request, dag.as_ref());
        }
        Ok(ConsensusObservationReport {
            effect_id: request.effect_id,
            succeeded,
            error_code: error_code.into(),
        })
    }
}
