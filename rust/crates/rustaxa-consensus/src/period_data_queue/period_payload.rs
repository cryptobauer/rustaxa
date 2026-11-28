//! Decodes and validates canonical period data before queue admission.

use super::*;

/// Encoded queue-push input accepted from the temporary CXX sync executor.
///
/// Rust derives every deterministic block, DAG, transaction, pillar, and
/// presence fact from `period_data_rlp` before queue mutation. Previous and
/// current certificate votes remain explicit because the optimized legacy
/// period-data encoding does not retain vote weights and the current-block
/// certificate is not part of `PeriodData`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedPeriodDataQueuePushRequest {
    pub period_data_rlp: Vec<u8>,
    pub source_peer_id: [u8; 64],
    pub previous_cert_vote_rlps: Vec<Vec<u8>>,
    pub current_block_cert_vote_rlps: Vec<Vec<u8>>,
}

/// Fully validated encoded queue payload awaiting one native chain-head fact.
///
/// Payload decoding and signature recovery can complete outside the manager
/// lock. The manager then samples its composed PBFT-chain sibling and converts
/// this value into the mutation request under one serialization domain.
#[derive(Clone)]
pub(crate) struct DecodedPeriodDataQueuePush {
    pub(crate) entry: PeriodDataQueueEntryRef,
    pub(crate) current_block_cert_vote_rlps: Vec<Vec<u8>>,
}

impl DecodedPeriodDataQueuePush {
    pub(crate) fn with_chain_size(self, max_pbft_size: u64) -> PeriodDataQueuePushRequest {
        PeriodDataQueuePushRequest {
            entry: self.entry,
            max_pbft_size,
            current_block_cert_vote_rlps: self.current_block_cert_vote_rlps,
        }
    }
}

/// Strictly decodes one encoded queue request into native queue facts.
///
/// All decoding and signature recovery completes before the returned request
/// can be passed to [`PeriodDataQueue::push`]. Malformed outer shapes, signed
/// blocks, finalized DAG indexes, transactions, pillar bundles, or vote
/// payloads return a stable queue-prefixed error without mutating queue state.
pub(crate) fn decode_encoded_period_data_queue_push(
    request: EncodedPeriodDataQueuePushRequest,
) -> Result<DecodedPeriodDataQueuePush> {
    decode_encoded_period_data_queue_push_with_vote_validation(request, true)
}

pub(super) fn decode_encoded_period_data_queue_push_with_vote_validation(
    request: EncodedPeriodDataQueuePushRequest,
    validate_vote_signatures: bool,
) -> Result<DecodedPeriodDataQueuePush> {
    let period_data = Rlp::new(&request.period_data_rlp);
    ensure_single_rlp_value(
        &period_data,
        &request.period_data_rlp,
        "PBFT_PERIOD_DATA_QUEUE_OUTER",
    )?;
    let field_count = period_data
        .item_count()
        .context("PBFT_PERIOD_DATA_QUEUE_OUTER_SHAPE")?;
    ensure!(
        matches!(field_count, 4 | 5),
        "PBFT_PERIOD_DATA_QUEUE_OUTER_SHAPE"
    );
    ensure_exact_list_items(&period_data, field_count, "PBFT_PERIOD_DATA_QUEUE_OUTER")?;

    let block_rlp = period_data.at(0).context("PBFT_PERIOD_DATA_QUEUE_BLOCK")?;
    let block_field_count = block_rlp
        .item_count()
        .context("PBFT_PERIOD_DATA_QUEUE_BLOCK_SHAPE")?;
    ensure!(
        matches!(block_field_count, 8 | 9),
        "PBFT_PERIOD_DATA_QUEUE_BLOCK_SHAPE"
    );
    ensure_exact_list_items(
        &block_rlp,
        block_field_count,
        "PBFT_PERIOD_DATA_QUEUE_BLOCK",
    )?;
    ensure!(
        block_rlp
            .at(block_field_count - 1)
            .and_then(|signature| signature.data())
            .map(|signature| signature.len() == 65)
            .unwrap_or(false),
        "PBFT_PERIOD_DATA_QUEUE_BLOCK_SIGNATURE"
    );
    let block_bytes = block_rlp.as_raw();
    let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(block_bytes))
        .context("PBFT_PERIOD_DATA_QUEUE_BLOCK_DECODE")?;
    rustaxa_types::PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(block_bytes))
        .context("PBFT_PERIOD_DATA_QUEUE_BLOCK_SIGNATURE")?;
    let final_chain_hash: H256 = block_rlp
        .val_at(3)
        .context("PBFT_PERIOD_DATA_QUEUE_FINAL_CHAIN_HASH")?;
    let _: H256 = block_rlp
        .val_at(2)
        .context("PBFT_PERIOD_DATA_QUEUE_ORDER_HASH")?;
    let reward_votes = block_rlp
        .at(6)
        .context("PBFT_PERIOD_DATA_QUEUE_REWARD_VOTES")?;
    let reward_vote_count = reward_votes
        .item_count()
        .context("PBFT_PERIOD_DATA_QUEUE_REWARD_VOTES")?;
    ensure_exact_list_items(
        &reward_votes,
        reward_vote_count,
        "PBFT_PERIOD_DATA_QUEUE_REWARD_VOTES",
    )?;
    let reward_vote_hashes: Vec<H256> = block_rlp
        .list_at(6)
        .context("PBFT_PERIOD_DATA_QUEUE_REWARD_VOTES")?;
    ensure!(
        reward_vote_hashes
            .iter()
            .copied()
            .collect::<HashSet<_>>()
            .len()
            == reward_vote_hashes.len(),
        "PBFT_PERIOD_DATA_QUEUE_DUPLICATE_REWARD_VOTE"
    );

    let (extra_data_present, extra_data_pillar_block_hash_present) =
        decode_extra_data_presence(&block_rlp, block_field_count)?;
    let dag_transaction_hashes = decode_dag_transaction_hashes(
        &period_data
            .at(2)
            .context("PBFT_PERIOD_DATA_QUEUE_DAG_BUNDLE")?,
    )?;
    let decoded_transactions = decode_period_transactions(
        &period_data
            .at(3)
            .context("PBFT_PERIOD_DATA_QUEUE_TRANSACTIONS")?,
    )?;
    let pillar_vote_rlps = if field_count == 5 {
        let bundle = period_data
            .at(4)
            .context("PBFT_PERIOD_DATA_QUEUE_PILLAR_BUNDLE")?;
        ensure_exact_list_items(&bundle, 3, "PBFT_PERIOD_DATA_QUEUE_PILLAR_BUNDLE")?;
        let signatures = bundle
            .at(2)
            .context("PBFT_PERIOD_DATA_QUEUE_PILLAR_SIGNATURES")?;
        let signature_count = signatures
            .item_count()
            .context("PBFT_PERIOD_DATA_QUEUE_PILLAR_SIGNATURES")?;
        ensure_exact_list_items(
            &signatures,
            signature_count,
            "PBFT_PERIOD_DATA_QUEUE_PILLAR_SIGNATURES",
        )?;
        decode_optimized_pillar_votes_bundle_rlp(bundle.as_raw())
            .context("PBFT_PERIOD_DATA_QUEUE_PILLAR_BUNDLE")?
            .into_iter()
            .map(|vote| vote.encode_rlp())
            .collect()
    } else {
        Vec::new()
    };

    if link.period > 1 {
        validate_previous_cert_bundle(
            &period_data
                .at(1)
                .context("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_BUNDLE")?,
            &request.previous_cert_vote_rlps,
        )?;
    }
    if validate_vote_signatures {
        validate_cert_vote_rlps(&request.previous_cert_vote_rlps)?;
        validate_cert_vote_rlps(&request.current_block_cert_vote_rlps)?;
    }
    let previous_cert_votes_present = !request.previous_cert_vote_rlps.is_empty();
    let previous_cert_first_vote_has_weight = request
        .previous_cert_vote_rlps
        .first()
        .map(|vote| Rlp::new(vote).item_count() == Ok(4))
        .unwrap_or(false);

    Ok(DecodedPeriodDataQueuePush {
        entry: PeriodDataQueueEntryRef {
            period_data_rlp: request.period_data_rlp,
            source_peer_id: request.source_peer_id,
            period: link.period,
            block_hash: link.block_hash,
            prev_block_hash: link.prev_block_hash,
            pivot_hash: link.pivot_dag_block_hash,
            final_chain_hash,
            reward_vote_hashes,
            pillar_vote_rlps,
            transaction_rlps: decoded_transactions.rlps,
            previous_cert_vote_rlps: request.previous_cert_vote_rlps,
            dag_transaction_hashes,
            period_data_transaction_hashes: decoded_transactions.hashes,
            period_data_transaction_identities: decoded_transactions.identities,
            previous_cert_votes_present,
            previous_cert_first_vote_has_weight,
            pillar_votes_present: field_count == 5,
            extra_data_present,
            extra_data_pillar_block_hash_present,
        },
        current_block_cert_vote_rlps: request.current_block_cert_vote_rlps,
    })
}

fn decode_extra_data_presence(block: &Rlp<'_>, field_count: usize) -> Result<(bool, bool)> {
    if field_count != 9 {
        return Ok((false, false));
    }
    let bytes = block
        .at(7)
        .and_then(|value| value.data())
        .context("PBFT_PERIOD_DATA_QUEUE_EXTRA_DATA")?;
    if bytes.len() > 1024 {
        bail!("PBFT_PERIOD_DATA_QUEUE_EXTRA_DATA_TOO_LARGE");
    }
    let extra = Rlp::new(bytes);
    ensure_single_rlp_value(&extra, bytes, "PBFT_PERIOD_DATA_QUEUE_EXTRA_DATA")?;
    ensure_exact_list_items(&extra, 6, "PBFT_PERIOD_DATA_QUEUE_EXTRA_DATA")?;
    for index in 0..4 {
        extra
            .val_at::<u16>(index)
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_EXTRA_DATA_VERSION_{index}"))?;
    }
    extra
        .at(4)
        .and_then(|value| value.data())
        .context("PBFT_PERIOD_DATA_QUEUE_EXTRA_DATA_IMPLEMENTATION")?;
    let pillar_hash = extra
        .at(5)
        .and_then(|value| value.data())
        .context("PBFT_PERIOD_DATA_QUEUE_EXTRA_DATA_PILLAR_HASH")?;
    ensure!(
        pillar_hash.is_empty() || pillar_hash.len() == 32,
        "PBFT_PERIOD_DATA_QUEUE_EXTRA_DATA_PILLAR_HASH"
    );
    let pillar_present = pillar_hash.len() == 32;
    Ok((true, pillar_present))
}

pub(super) fn ensure_single_rlp_value(rlp: &Rlp<'_>, encoded: &[u8], field: &str) -> Result<()> {
    let payload = rlp.payload_info()?;
    let encoded_len = payload
        .header_len
        .checked_add(payload.value_len)
        .ok_or_else(|| anyhow!("{field} RLP length overflows"))?;
    ensure!(
        encoded_len == encoded.len(),
        "{field} RLP has trailing bytes or incomplete payload"
    );
    Ok(())
}

pub(super) fn ensure_exact_list_items(rlp: &Rlp<'_>, expected: usize, field: &str) -> Result<()> {
    ensure!(rlp.is_list(), "{field} must be an RLP list");
    let payload = rlp.payload_info()?;
    let mut decoded_len = 0usize;
    for index in 0..expected {
        let child = rlp.at(index)?;
        decoded_len = decoded_len
            .checked_add(child.as_raw().len())
            .ok_or_else(|| anyhow!("{field} child length overflows"))?;
    }
    ensure!(
        decoded_len == payload.value_len,
        "{field} must contain exactly {expected} complete items"
    );
    Ok(())
}
