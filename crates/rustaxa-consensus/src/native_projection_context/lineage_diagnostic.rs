//! Reports the first raw lineage mismatch in synthetic replay fixtures.

use super::*;

#[cfg(feature = "synthetic-fixtures")]
#[derive(Debug)]
struct LineageOrigin {
    phase_index: usize,
    transaction: Option<u32>,
    sequence: Option<u64>,
    index: usize,
    operation: &'static str,
}

#[cfg(feature = "synthetic-fixtures")]
#[derive(Debug)]
struct LineageFailure {
    address: [u8; 20],
    key: rustaxa_types::concrete_state::ConcreteStorageKey,
    prior: rustaxa_types::concrete_state::ConcreteRead<Vec<u8>>,
    observed: rustaxa_types::concrete_state::ConcreteRead<Vec<u8>>,
    prior_origin: LineageOrigin,
    current_origin: LineageOrigin,
    same_phase: bool,
}

#[cfg(feature = "synthetic-fixtures")]
fn first_lineage_failure(
    context: &FinalChainNativeProjectionContext,
) -> Result<Option<LineageFailure>, ()> {
    use rustaxa_types::concrete_state::ConcreteRead;
    let mut known = BTreeMap::new();
    let phases = context
        .invocations
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            (
                index,
                Some(entry.request.id.transaction.as_u32()),
                Some(entry.request.id.sequence),
                entry.raw_reads.as_slice(),
                entry.raw_mutations.as_slice(),
            )
        })
        .chain(std::iter::once((
            context.invocations.len(),
            None,
            None,
            context.rewards.raw_reads.as_slice(),
            context.rewards.raw_mutations.as_slice(),
        )));
    let mut visited = 0usize;
    for (phase_index, transaction, sequence, reads, mutations) in phases {
        for (index, read) in reads.iter().enumerate() {
            visited += 1;
            if visited > 65536 {
                return Err(());
            }
            if matches!(&read.value, ConcreteRead::Present(v) if v.len() > 4096) {
                return Err(());
            }
            let key = (read.address, read.key);
            if let Some((prior, origin)) = known.get(&key) {
                let origin: &LineageOrigin = origin;
                let same_phase = origin.transaction == transaction;
                let consistent = if same_phase {
                    prior == &read.value
                } else {
                    match (prior, &read.value) {
                        (ConcreteRead::Present(left), ConcreteRead::Present(right)) => {
                            left == right
                        }
                        (
                            ConcreteRead::Present(value),
                            ConcreteRead::Absent | ConcreteRead::Tombstone,
                        )
                        | (
                            ConcreteRead::Absent | ConcreteRead::Tombstone,
                            ConcreteRead::Present(value),
                        ) => value.is_empty(),
                        _ => true,
                    }
                };
                if !consistent {
                    let (prior, prior_origin) = known.remove(&key).ok_or(())?;
                    return Ok(Some(LineageFailure {
                        address: read.address,
                        key: read.key,
                        prior,
                        observed: read.value.clone(),
                        prior_origin,
                        current_origin: LineageOrigin {
                            phase_index,
                            transaction,
                            sequence,
                            index,
                            operation: "read",
                        },
                        same_phase,
                    }));
                }
            }
            known.insert(
                key,
                (
                    read.value.clone(),
                    LineageOrigin {
                        phase_index,
                        transaction,
                        sequence,
                        index,
                        operation: "read",
                    },
                ),
            );
        }
        for (index, mutation) in mutations.iter().enumerate() {
            visited += 1;
            if visited > 65536 {
                return Err(());
            }
            let key = (mutation.address, mutation.key);
            if !known.get(&key).is_some_and(|(value, origin)| {
                let origin: &LineageOrigin = origin;
                origin.transaction == transaction && value == &mutation.expected
            }) {
                return Err(());
            }
            if matches!(&mutation.operation, FinalChainNativeRawOperation::Put(v) if v.as_bytes().len() > 4096)
            {
                return Err(());
            }
            let (value, operation) = match &mutation.operation {
                FinalChainNativeRawOperation::Put(value) => (value.as_bytes().to_vec(), "put"),
                FinalChainNativeRawOperation::Delete => (Vec::new(), "delete"),
            };
            known.insert(
                (mutation.address, mutation.key),
                (
                    ConcreteRead::Present(value),
                    LineageOrigin {
                        phase_index,
                        transaction,
                        sequence,
                        index,
                        operation,
                    },
                ),
            );
        }
    }
    Ok(None)
}

#[cfg(feature = "synthetic-fixtures")]
fn lineage_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(feature = "synthetic-fixtures")]
fn lineage_scope(
    context: &FinalChainNativeProjectionContext,
    request: [u8; 32],
    projection: &FinalChainConcreteStateProjection,
    enabled: bool,
) -> bool {
    enabled
        && context.request_id == request
        && lineage_hex(&request)
            == "2fda07600a98939e6c86070d81711d6b93c5417aface40e5e378c25a7073d388"
        && projection.generation == 5
        && projection.prior_state.period == 4
        && lineage_hex(&projection.prior_state.root)
            == "b934d70f36b020f10434857a9512ab00832370bfef875438cdb6e7ee58dd2b8e"
        && projection.post_transaction_state.period == 5
        && lineage_hex(&projection.post_transaction_state.root)
            == "5caad406f2d49cc61580c81a9cfaab801bb1147f654117af9a016b5a8e3f33bd"
}

#[cfg(feature = "synthetic-fixtures")]
pub(super) fn dispatch_lineage_diagnostic(
    result: &Result<()>,
    context: &FinalChainNativeProjectionContext,
    request: [u8; 32],
    projection: &FinalChainConcreteStateProjection,
    enabled: bool,
    sink: &mut impl std::io::Write,
) {
    if result
        .as_ref()
        .is_err_and(|e| e.to_string() == "FINAL_CHAIN_NATIVE_CONTEXT_RAW_READ_LINEAGE_MISMATCH")
        && lineage_scope(context, request, projection, enabled)
    {
        emit_lineage_diagnostic(context, projection, sink);
    }
}

#[cfg(feature = "synthetic-fixtures")]
fn emit_lineage_diagnostic(
    context: &FinalChainNativeProjectionContext,
    projection: &FinalChainConcreteStateProjection,
    sink: &mut impl std::io::Write,
) {
    let result = first_lineage_failure(context);
    let overflow = result.is_err();
    let record = match result {
        Ok(Some(failure)) => {
            let current = &failure.current_origin;
            let prior = &failure.prior_origin;
            let kind = |index: usize| {
                if index == context.invocations.len() {
                    "rewards"
                } else {
                    "invocation"
                }
            };
            format!(
                "native_raw_lineage_first_comparison case_label=invalid_signature_a fixture_body_sha256_external_pin=b4d3532791ffb4270bf253ae36c537b10b40227db2405c5f4ba854ba2409b9b9 request_id={} projection_hash={} parent_period={} parent_root={} post_transaction_period={} post_transaction_root={} generation={} current_phase={} current_phase_index={} invocation_vector_index={:?} current_transaction={:?} current_sequence={:?} read_index={} address={:?} logical_key={:?} prior_value={:?} observed_value={:?} prior_phase={} prior_phase_index={} prior_transaction={:?} prior_sequence={:?} prior_index={} context_origin={} mutation_operation={} same_phase={} comparison_rule={} consistent=false provider_origin=NOT_RETAINED journal_origin=NOT_RETAINED provider_identity=NOT_RETAINED view_identity=NOT_RETAINED proof_status=NOT_RETAINED diagnostic_complete=false\n",
                lineage_hex(&context.request_id),
                lineage_hex(&context.projection_hash),
                projection.prior_state.period,
                lineage_hex(&projection.prior_state.root),
                projection.post_transaction_state.period,
                lineage_hex(&projection.post_transaction_state.root),
                projection.generation,
                kind(current.phase_index),
                current.phase_index,
                (current.phase_index < context.invocations.len()).then_some(current.phase_index),
                current.transaction,
                current.sequence,
                current.index,
                failure.address,
                failure.key,
                failure.prior,
                failure.observed,
                kind(prior.phase_index),
                prior.phase_index,
                prior.transaction,
                prior.sequence,
                prior.index,
                if prior.operation == "read" {
                    "read"
                } else {
                    "mutation"
                },
                prior.operation,
                failure.same_phase,
                if failure.same_phase {
                    "exact"
                } else {
                    "cross_phase"
                }
            )
        }
        _ => String::new(),
    };
    let complete = !record.is_empty() && record.len() <= 65536 - 128;
    if !complete {
        let marker = if overflow || record.len() > 65536 - 128 {
            b"native_raw_lineage_completion comparison_record_complete=false diagnostic_complete=false overflow=true writes_ok=true\n".as_slice()
        } else {
            b"native_raw_lineage_completion comparison_record_complete=false diagnostic_complete=false overflow=false writes_ok=true\n".as_slice()
        };
        if sink.write_all(marker).is_err() {
            let _ = sink.write_all(b"native_raw_lineage_completion comparison_record_complete=false diagnostic_complete=false overflow=false writes_ok=false\n");
        }
        return;
    }
    if sink.write_all(record.as_bytes()).is_err() || sink.write_all(b"native_raw_lineage_completion comparison_record_complete=true diagnostic_complete=false overflow=false writes_ok=true\n").is_err() {
        let _ = sink.write_all(b"native_raw_lineage_completion comparison_record_complete=false diagnostic_complete=false overflow=false writes_ok=false\n");
    }
}

#[cfg(test)]
mod tests;
