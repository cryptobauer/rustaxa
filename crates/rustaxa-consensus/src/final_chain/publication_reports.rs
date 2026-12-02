//! Builds publication reports and canonical transaction location rows.

use super::*;

pub(super) fn rejected_external_evm_publication_report(
    plan: &FinalChainExternalEvmPublicationPlan,
    error_code: impl Into<String>,
) -> FinalChainExternalEvmPublicationReport {
    FinalChainExternalEvmPublicationReport {
        request_id: plan.request_id,
        plan_id: plan.plan_id,
        period: plan.period,
        block_hash: plan.block_hash,
        dpos_snapshot_status: FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_NOT_EVALUATED,
        account_snapshot_status: FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_NOT_EVALUATED,
        status: FINAL_CHAIN_EVM_PUBLICATION_STATUS_REJECTED,
        error_code: error_code.into(),
        ..Default::default()
    }
}

pub(super) fn external_evm_publication_audit_report(
    plan: &FinalChainExternalEvmPublicationPlan,
    checked_fields: u64,
    status: u8,
    error_code: impl Into<String>,
) -> FinalChainExternalEvmPublicationAuditReport {
    FinalChainExternalEvmPublicationAuditReport {
        request_id: plan.request_id,
        plan_id: plan.plan_id,
        period: plan.period,
        block_hash: plan.block_hash,
        checked_fields,
        status,
        error_code: error_code.into(),
    }
}

pub(super) fn external_evm_transaction_location_rlp(
    period: FinalChainBlockNumber,
    position: FinalChainTransactionPosition,
    is_system: bool,
) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(2 + usize::from(is_system));
    stream.append(&period.as_u64());
    stream.append(&position.as_u32());
    if is_system {
        stream.append(&is_system);
    }
    stream.out().to_vec()
}
