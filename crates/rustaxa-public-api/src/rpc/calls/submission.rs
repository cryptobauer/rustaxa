//! Signed transaction admission and Ethereum JSON-RPC error conversion.

use rlp::{PayloadInfo, Rlp};
use rustaxa_consensus::PublicTransactionSubmissionReport;
use rustaxa_execution::ProductionApplication;
use rustaxa_types::validator_signals::rpc::SubmitOutcome;

use crate::rpc::Error;

use super::hex_data;
use super::parameters::bytes;

const LEGACY_RLP_ERROR: &str = "Can't parse transaction from RLP. Use legacy transactions because typed transactions aren't supported yet.";
const INVALID_ENCODING_SIZE: &str = "Throw location unknown (consider using BOOST_THROW_EXCEPTION)\nDynamic exception type: taraxa::util::InvalidEncodingSize\n";

pub(super) fn submit_raw_transaction(
    application: &ProductionApplication,
    raw: &str,
    observe: &dyn Fn([u8; 32]),
    decision: &mut dyn FnMut(SubmitOutcome),
) -> Result<String, Error> {
    submit_with_outcome(
        raw,
        |rlp| application.submit_public_transaction_from_native_state(rlp),
        observe,
        decision,
    )
}

#[cfg(test)]
pub(super) fn submit(
    raw: &str,
    admit: impl FnOnce(Vec<u8>) -> anyhow::Result<PublicTransactionSubmissionReport>,
    observe: &dyn Fn([u8; 32]),
) -> Result<String, Error> {
    submit_with_outcome(raw, admit, observe, &mut |_| {})
}

fn submit_with_outcome(
    raw: &str,
    admit: impl FnOnce(Vec<u8>) -> anyhow::Result<PublicTransactionSubmissionReport>,
    observe: &dyn Fn([u8; 32]),
    decision: &mut dyn FnMut(SubmitOutcome),
) -> Result<String, Error> {
    let encoded = bytes(raw)?;
    check_rlp_envelope(&encoded)?;
    let report = admit(encoded).map_err(submission_error)?;
    decision(if report.accepted {
        SubmitOutcome::Accepted
    } else {
        SubmitOutcome::Rejected
    });
    if report.transaction_observed {
        observe(report.transaction_hash.0);
    }
    if report.accepted {
        return Ok(hex_data(&report.transaction_hash.0));
    }
    // The owner consumes the RLP. Recover its diagnostic form only on rejection.
    let encoded = bytes(raw)?;
    Err(Error::Internal(format!(
        "Transaction is rejected.\nRLP: {}\nReason: {}",
        hex_data(&encoded),
        report.message
    )))
}

fn check_rlp_envelope(encoded: &[u8]) -> Result<(), Error> {
    if encoded.is_empty() {
        return Err(Error::Internal(INVALID_ENCODING_SIZE.into()));
    }
    let payload = PayloadInfo::from(encoded).map_err(|_| invalid_rlp("BadRLP", None))?;
    let actual = payload
        .header_len
        .checked_add(payload.value_len)
        .ok_or_else(|| invalid_rlp("UndersizeRLP", None))?;
    let supplied = encoded.len();
    if actual != supplied {
        let reason = if actual < supplied {
            "OversizeRLP"
        } else {
            "UndersizeRLP"
        };
        return Err(invalid_rlp(reason, Some((actual, supplied))));
    }

    // The owner decodes the field values. Check every field boundary, since an
    // RLP list iterator can stop early at malformed trailing data.
    if !Rlp::new(encoded).is_list() {
        return Err(Error::Internal(INVALID_ENCODING_SIZE.into()));
    }
    let mut remaining = &encoded[payload.header_len..];
    let mut fields = 0;
    while !remaining.is_empty() {
        let field = PayloadInfo::from(remaining).map_err(|_| Error::Internal("BadRLP".into()))?;
        remaining = field
            .header_len
            .checked_add(field.value_len)
            .and_then(|size| remaining.get(size..))
            .ok_or_else(|| Error::Internal("BadRLP".into()))?;
        fields += 1;
    }
    if fields != 9 {
        return Err(Error::Internal(INVALID_ENCODING_SIZE.into()));
    }
    Ok(())
}

fn invalid_rlp(kind: &str, sizes: Option<(usize, usize)>) -> Error {
    let mut message = format!("{LEGACY_RLP_ERROR}\nException details:\n{kind}");
    if let Some((actual, supplied)) = sizes {
        message.push_str(&format!("\nActual size: {actual}, data size: {supplied}"));
    }
    Error::Internal(message)
}

fn submission_error(error: anyhow::Error) -> Error {
    let message = error.to_string();
    if message == "PUBLIC_TRANSACTION_DECODE_FAILED" {
        return Error::Internal(error.root_cause().to_string());
    }
    Error::Internal(message)
}
