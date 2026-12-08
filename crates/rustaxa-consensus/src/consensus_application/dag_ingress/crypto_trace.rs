//! Records completed cryptographic checks for a sampled DAG block.

use super::*;
use std::time::Duration;

pub(super) fn observe_crypto(
    trace: &mut Option<&mut dyn DagIngressTrace>,
    sampled: bool,
    hash: H256,
    stage: DagIngressCryptoStage,
    started: Instant,
    elapsed: Duration,
    passed: bool,
) {
    if let Some(trace) = trace.as_mut() {
        trace.observe_crypto(stage, started, elapsed, passed);
    }
    if sampled {
        let name = match stage {
            DagIngressCryptoStage::SignatureRecovery => "signature_recovery",
            DagIngressCryptoStage::VrfVerification => "vrf_verification",
            DagIngressCryptoStage::VdfVerification => "vdf_verification",
        };
        record(|| {
            Event::new("dag", name)
                .sampled()
                .digest("dag_block", hash.0)
                .label("result", if passed { "passed" } else { "rejected" })
                .number("elapsed_ns", elapsed.as_nanos() as u64)
        });
    }
}
