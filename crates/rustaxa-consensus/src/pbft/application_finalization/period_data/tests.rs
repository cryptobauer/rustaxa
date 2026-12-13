//! Checks when publication can reuse signed transactions at the same position.

use super::*;
use crate::pbft_execution_validation::fixtures::{context, limits, signed_block, signed_dag};
use crate::pbft_execution_validation::{PbftExecutionSnapshot, PbftExecutionTransactionLookup};
use rustaxa_types::codec::rlp::period::encode_period_data;
use rustaxa_types::transaction::{
    LegacyTransactionInput, LegacyTransactionSigner, SYSTEM_ACCOUNT,
    encode_legacy_system_transaction,
};
use std::sync::Arc;

const BLOCKS_PER_YEAR: u32 = 1_000;

fn transaction_input(nonce: u64) -> LegacyTransactionInput {
    LegacyTransactionInput {
        nonce: nonce.into(),
        value: 2.into(),
        gas_price: 1.into(),
        gas: 100_000,
        data: vec![3, 4],
        receiver: Some([5; 20].into()),
        chain_id: 841,
    }
}

fn signed_transaction(nonce: u64) -> Result<Vec<u8>> {
    LegacyTransactionSigner::new(&[1; 32])?.sign(&transaction_input(nonce))
}

fn request(transactions: &[&[u8]]) -> Result<PbftExecutionRequest> {
    let hashes = transactions
        .iter()
        .map(|rlp| keccak(rlp))
        .collect::<Vec<_>>();
    let dag = vec![signed_dag(&hashes, 1)];
    let block = signed_block(&dag);
    let lookups = hashes
        .into_iter()
        .zip(transactions)
        .map(|(hash, rlp)| PbftExecutionTransactionLookup::Included {
            hash,
            rlp: rlp.to_vec(),
        })
        .collect();
    let context = context();
    let snapshot = PbftExecutionSnapshot::new(block, dag, lookups, vec![], &context, limits())?;
    PbftExecutionRequest::new(Arc::new(snapshot), context)
}

fn decode_both(
    period_data: &[u8],
    request: &PbftExecutionRequest,
    vote_weights: &[u64],
) -> [Result<crate::FinalChainExecutionRequest>; 2] {
    [
        final_chain_execution_request_from_period_data(
            period_data,
            request.snapshot().reward_votes(),
            vote_weights,
            BLOCKS_PER_YEAR,
            request.context().facts().gas_limit.into(),
        ),
        final_chain_execution_request_for_publication(
            period_data,
            request,
            vote_weights,
            BLOCKS_PER_YEAR,
        ),
    ]
}

#[test]
fn period_data_publication_reuses_only_exact_signed_bytes_at_the_same_position() -> Result<()> {
    let first = signed_transaction(1)?;
    let second = signed_transaction(2)?;
    let changed = signed_transaction(3)?;
    let request = request(&[&first, &second])?;

    for (position, bytes) in [first.as_slice(), second.as_slice()]
        .into_iter()
        .enumerate()
    {
        let Cow::Borrowed(envelope) = decode_period_transaction(bytes, position, Some(&request))?
        else {
            panic!("signed transaction at the same position must reuse the checked envelope");
        };
        assert!(std::ptr::eq(
            envelope,
            &request.snapshot().transactions()[position]
        ));
    }
    for (position, bytes) in [
        (0, changed.as_slice()),
        (0, second.as_slice()),
        (1, first.as_slice()),
        (2, second.as_slice()),
    ] {
        let Cow::Owned(envelope) = decode_period_transaction(bytes, position, Some(&request))?
        else {
            panic!("different signed bytes or an absent position must use the scalar decoder");
        };
        assert_eq!(envelope, LegacyTransactionEnvelope::decode(bytes)?);
    }
    assert!(matches!(
        decode_period_transaction(&first, 0, None)?,
        Cow::Owned(_)
    ));

    for transactions in [
        vec![first.as_slice(), second.as_slice()],
        vec![changed.as_slice(), second.as_slice()],
        vec![second.as_slice(), first.as_slice()],
        vec![first.as_slice(), second.as_slice(), changed.as_slice()],
        vec![first.as_slice()],
    ] {
        let period_data = encode_period_data(
            request.snapshot().block_rlp(),
            &[],
            &[],
            transactions.iter().copied(),
        );
        use crate::transaction::service::{
            finalized_status_facts_for_publication, finalized_status_facts_from_period_data,
        };
        assert_eq!(
            finalized_status_facts_for_publication(&period_data, Some(request.snapshot()))?,
            finalized_status_facts_from_period_data(&period_data)?
        );
        let [scalar, publication] = decode_both(&period_data, &request, &[]);
        let publication = publication?;
        assert_eq!(publication, scalar?);
        assert_eq!(
            publication
                .transactions
                .iter()
                .map(|tx| tx.rlp.as_slice())
                .collect::<Vec<_>>(),
            transactions
        );
    }
    Ok(())
}

#[test]
fn period_data_publication_keeps_first_error_and_system_transaction_decoding() -> Result<()> {
    let signed = signed_transaction(1)?;
    let request = request(&[&signed])?;
    let system = encode_legacy_system_transaction(&transaction_input(2));
    let system_bytes = system.as_slice();
    let malformed: &[u8] = &[0xc0];
    let malformed_dag = [0xc1, 0x80];
    let broken_transaction = "legacy transaction RLP must contain 9 fields";
    let missing_sender = "FINAL_CHAIN_TRANSACTION_SENDER_MISSING";
    for (transactions, expected) in [
        (vec![malformed, system_bytes], broken_transaction),
        (vec![system_bytes, malformed], missing_sender),
        (
            vec![signed.as_slice(), malformed, system_bytes],
            broken_transaction,
        ),
        (
            vec![signed.as_slice(), system_bytes, malformed],
            missing_sender,
        ),
    ] {
        let period_data = encode_period_data(
            request.snapshot().block_rlp(),
            &[],
            &malformed_dag,
            transactions.into_iter(),
        );
        for result in decode_both(&period_data, &request, &[1]) {
            assert_eq!(format!("{:#}", result.unwrap_err()), expected);
        }
    }

    for (dag, expected) in [
        (
            malformed_dag.as_slice(),
            "invalid finalized DAG block bundle field count",
        ),
        (
            &[][..],
            "FINAL_CHAIN_REWARD_CERT_VOTE_WEIGHT_COUNT_MISMATCH",
        ),
    ] {
        let period_data = encode_period_data(
            request.snapshot().block_rlp(),
            &[],
            dag,
            [signed.as_slice()].into_iter(),
        );
        for result in decode_both(&period_data, &request, &[1]) {
            assert_eq!(format!("{:#}", result.unwrap_err()), expected);
        }
    }

    let system_inputs = crate::final_chain_execution::decode_system_transaction_inputs(
        request.snapshot().transactions().len(),
        std::slice::from_ref(&system),
    )?;
    assert_eq!(system_inputs[0].position.as_u32(), 1);
    assert_eq!(system_inputs[0].sender, SYSTEM_ACCOUNT);
    assert!(system_inputs[0].is_system);
    assert_eq!(system_inputs[0].rlp, system);
    Ok(())
}

#[test]
fn publication_keeps_finalized_status_decode_error_after_a_match() -> Result<()> {
    use crate::transaction::service::{
        finalized_status_facts_for_publication, finalized_status_facts_from_period_data,
    };
    let first = signed_transaction(1)?;
    let second = signed_transaction(2)?;
    let request = request(&[&first, &second])?;
    let data = encode_period_data(
        request.snapshot().block_rlp(),
        &[],
        &[],
        [first.as_slice(), &[0xc0]].into_iter(),
    );
    let scalar = finalized_status_facts_from_period_data(&data).unwrap_err();
    let checked =
        finalized_status_facts_for_publication(&data, Some(request.snapshot())).unwrap_err();
    assert_eq!(
        checked.to_string(),
        "TM_FINALIZED_STATUS_TRANSACTION_DECODE_1"
    );
    assert_eq!(format!("{checked:#}"), format!("{scalar:#}"));
    Ok(())
}
