//! Decodes the wire packet and reconstructs optimized certificate and DAG order facts.

use super::*;

/// Side-effect-free native view of one raw PBFT-sync packet.
///
/// The packet decoder retains the exact encoded `PeriodData` child, expands
/// optimized certificate bundles into canonical unweighted vote payloads, and
/// invokes the same strict decoder used immediately before queue mutation.
/// The calculated DAG order hash is derived from canonical reconstructed DAG
/// block bytes. No queue or verified-vote state is changed.
#[derive(Clone)]
pub(crate) struct DecodedPbftSyncPacketPrecheck {
    pub(crate) period_data: DecodedPeriodDataQueuePush,
    pub(crate) last_block: bool,
    pub(crate) max_dag_level: u64,
    pub(crate) current_cert_votes_present: bool,
    pub(crate) declared_order_hash: H256,
    pub(crate) calculated_order_hash: H256,
}

/// Decodes and validates the canonical outer PBFT-sync packet without mutation.
///
/// The wire shape must be exactly `[last_block, period_data,
/// current_cert_votes_or_empty]`. Both optimized certificate locations are
/// normalized to canonical three-field signed votes before the existing strict
/// period-data decoder is called. Malformed shape, signatures, or nested
/// payloads return a stable precheck/queue-prefixed error.
pub(crate) fn decode_pbft_sync_packet_precheck(
    packet_rlp: &[u8],
) -> Result<DecodedPbftSyncPacketPrecheck> {
    let packet = Rlp::new(packet_rlp);
    ensure_single_rlp_value(&packet, packet_rlp, "PBFT_SYNC_PACKET_OUTER")?;
    ensure_exact_list_items(&packet, 3, "PBFT_SYNC_PACKET_OUTER")?;
    let last_block: bool = packet.val_at(0).context("PBFT_SYNC_PACKET_LAST_BLOCK")?;
    let period_data = packet.at(1).context("PBFT_SYNC_PACKET_PERIOD_DATA")?;
    let period_data_rlp = period_data.as_raw().to_vec();

    let period = period_data
        .at(0)
        .context("PBFT_SYNC_PACKET_PERIOD_DATA_BLOCK")?
        .val_at::<u64>(4)
        .context("PBFT_SYNC_PACKET_PERIOD_DATA_PERIOD")?;
    let previous_cert_vote_rlps = if period > 1 {
        decode_optimized_cert_vote_bundle(
            &period_data
                .at(1)
                .context("PBFT_SYNC_PACKET_PREVIOUS_CERT_BUNDLE")?,
            "PBFT_SYNC_PACKET_PREVIOUS_CERT_BUNDLE",
        )?
    } else {
        let placeholder = period_data
            .at(1)
            .context("PBFT_SYNC_PACKET_PREVIOUS_CERT_PLACEHOLDER")?;
        ensure!(
            placeholder.as_raw() == [0x80],
            "PBFT_SYNC_PACKET_PREVIOUS_CERT_PLACEHOLDER"
        );
        Vec::new()
    };

    let current_bundle = packet
        .at(2)
        .context("PBFT_SYNC_PACKET_CURRENT_CERT_BUNDLE")?;
    let current_cert_votes_present = !current_bundle.is_empty();
    let current_block_cert_vote_rlps = if current_cert_votes_present {
        decode_optimized_cert_vote_bundle(&current_bundle, "PBFT_SYNC_PACKET_CURRENT_CERT_BUNDLE")?
    } else {
        ensure!(
            current_bundle
                .data()
                .map(|bytes| bytes.is_empty())
                .unwrap_or(false),
            "PBFT_SYNC_PACKET_CURRENT_CERT_BUNDLE"
        );
        Vec::new()
    };

    let decoded = decode_encoded_period_data_queue_push_with_vote_validation(
        EncodedPeriodDataQueuePushRequest {
            period_data_rlp,
            source_peer_id: [0; 64],
            previous_cert_vote_rlps,
            current_block_cert_vote_rlps,
        },
        false,
    )?;
    let block = period_data.at(0)?;
    let declared_order_hash = block.val_at(2).context("PBFT_SYNC_PACKET_ORDER_HASH")?;
    let calculated_order_hash = calculate_period_data_order_hash(&period_data)?;
    let max_dag_level = max_period_data_dag_level(&period_data)?;

    Ok(DecodedPbftSyncPacketPrecheck {
        period_data: decoded,
        last_block,
        max_dag_level,
        current_cert_votes_present,
        declared_order_hash,
        calculated_order_hash,
    })
}

fn max_period_data_dag_level(period_data: &Rlp<'_>) -> Result<u64> {
    let dag_bundle = period_data.at(2).context("PBFT_SYNC_PACKET_DAG_BUNDLE")?;
    if dag_bundle.is_empty() {
        return Ok(0);
    }
    let blocks = dag_bundle.at(2).context("PBFT_SYNC_PACKET_DAG_BLOCKS")?;
    let block_count = blocks.item_count().context("PBFT_SYNC_PACKET_DAG_BLOCKS")?;
    let bundle = FinalizedDagBlockBundleRlp::new(dag_bundle.as_raw());
    let mut max_level = 0;
    for position in 0..block_count {
        let canonical = bundle
            .canonical_block_rlp(position)
            .context("PBFT_SYNC_PACKET_DAG_BLOCK")?;
        let block = DagBlock::try_from(DagBlockRlp::new(&canonical))
            .context("PBFT_SYNC_PACKET_DAG_BLOCK")?;
        max_level = max_level.max(block.level);
    }
    Ok(max_level)
}

fn decode_optimized_cert_vote_bundle(bundle: &Rlp<'_>, field: &str) -> Result<Vec<Vec<u8>>> {
    ensure_exact_list_items(bundle, 5, field)?;
    let block_hash: H256 = bundle
        .val_at(0)
        .with_context(|| format!("{field}_BLOCK_HASH"))?;
    let period: u64 = bundle
        .val_at(1)
        .with_context(|| format!("{field}_PERIOD"))?;
    let round: u64 = bundle.val_at(2).with_context(|| format!("{field}_ROUND"))?;
    let step: u64 = bundle.val_at(3).with_context(|| format!("{field}_STEP"))?;
    let votes = bundle.at(4).with_context(|| format!("{field}_VOTES"))?;
    let vote_count = votes
        .item_count()
        .with_context(|| format!("{field}_VOTES"))?;
    ensure!(vote_count > 0, "{field}_VOTES_EMPTY");
    ensure_exact_list_items(&votes, vote_count, &format!("{field}_VOTES"))?;

    votes
        .iter()
        .enumerate()
        .map(|(index, optimized)| {
            ensure_exact_list_items(&optimized, 2, &format!("{field}_VOTE_{index}"))?;
            let proof = optimized
                .at(0)
                .and_then(|value| value.data())
                .with_context(|| format!("{field}_PROOF_{index}"))?;
            let signature = optimized
                .at(1)
                .and_then(|value| value.data())
                .with_context(|| format!("{field}_SIGNATURE_{index}"))?;
            ensure!(signature.len() == 65, "{field}_SIGNATURE_{index}");

            let mut sortition = RlpStream::new_list(4);
            sortition.append(&period);
            sortition.append(&round);
            sortition.append(&step);
            sortition.append(&proof);
            let mut vote = RlpStream::new_list(3);
            vote.append(&block_hash);
            vote.append(&sortition.out().as_ref());
            vote.append(&signature);
            Ok(vote.out().to_vec())
        })
        .collect()
}

fn calculate_period_data_order_hash(period_data: &Rlp<'_>) -> Result<H256> {
    let dag_bundle = period_data.at(2).context("PBFT_SYNC_PACKET_DAG_BUNDLE")?;
    if dag_bundle.is_empty() {
        return Ok(H256::zero());
    }
    let block_count = dag_bundle
        .at(2)
        .context("PBFT_SYNC_PACKET_DAG_BLOCKS")?
        .item_count()
        .context("PBFT_SYNC_PACKET_DAG_BLOCKS")?;
    let bundle = FinalizedDagBlockBundleRlp::new(dag_bundle.as_raw());
    let mut hashes = Vec::with_capacity(block_count);
    for position in 0..block_count {
        let canonical = bundle
            .canonical_block_rlp(position)
            .context("PBFT_SYNC_PACKET_DAG_BLOCK")?;
        hashes.push(keccak256(&canonical));
    }
    if hashes.is_empty() {
        return Ok(H256::zero());
    }
    let mut order = RlpStream::new_list(1);
    order.begin_list(hashes.len());
    for hash in hashes {
        order.append(&hash);
    }
    Ok(keccak256(&order.out()))
}

fn keccak256(bytes: &[u8]) -> H256 {
    let mut hasher = Keccak::v256();
    let mut output = [0_u8; 32];
    hasher.update(bytes);
    hasher.finalize(&mut output);
    output.into()
}
