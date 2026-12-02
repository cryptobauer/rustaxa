//! Validates the current and previous certificate members and bundle shape.

use super::*;

pub(super) fn validate_cert_vote_rlps(votes: &[Vec<u8>]) -> Result<()> {
    for (index, vote) in votes.iter().enumerate() {
        let vote_rlp = Rlp::new(vote);
        ensure_single_rlp_value(
            &vote_rlp,
            vote,
            &format!("PBFT_PERIOD_DATA_QUEUE_CERT_VOTE_{index}"),
        )?;
        let item_count = vote_rlp
            .item_count()
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_CERT_VOTE_{index}"))?;
        ensure!(
            matches!(item_count, 3 | 4),
            "PBFT_PERIOD_DATA_QUEUE_CERT_VOTE_SHAPE_{index}"
        );
        ensure_exact_list_items(
            &vote_rlp,
            item_count,
            &format!("PBFT_PERIOD_DATA_QUEUE_CERT_VOTE_{index}"),
        )?;
        let sortition_bytes = vote_rlp
            .at(1)
            .and_then(|value| value.data())
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_CERT_VOTE_SORTITION_{index}"))?;
        let sortition = Rlp::new(sortition_bytes);
        ensure_single_rlp_value(
            &sortition,
            sortition_bytes,
            &format!("PBFT_PERIOD_DATA_QUEUE_CERT_VOTE_SORTITION_{index}"),
        )?;
        ensure_exact_list_items(
            &sortition,
            4,
            &format!("PBFT_PERIOD_DATA_QUEUE_CERT_VOTE_SORTITION_{index}"),
        )?;
        let inspection = inspect_canonical_pbft_vote(vote)
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_CERT_VOTE_{index}"))?;
        ensure!(
            inspection.signature_valid,
            "PBFT_PERIOD_DATA_QUEUE_CERT_VOTE_SIGNATURE_{index}"
        );
    }
    Ok(())
}

pub(super) fn validate_previous_cert_bundle(bundle: &Rlp<'_>, votes: &[Vec<u8>]) -> Result<()> {
    ensure!(
        bundle.item_count()? == 5,
        "PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_BUNDLE_SHAPE"
    );
    ensure_exact_list_items(bundle, 5, "PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_BUNDLE")?;
    let block_hash: H256 = bundle
        .val_at(0)
        .context("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_BLOCK_HASH")?;
    let period: u64 = bundle
        .val_at(1)
        .context("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_PERIOD")?;
    let round: u64 = bundle
        .val_at(2)
        .context("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_ROUND")?;
    let step: u64 = bundle
        .val_at(3)
        .context("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_STEP")?;
    let optimized_votes = bundle
        .at(4)
        .context("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_VOTES")?;
    let vote_count = optimized_votes
        .item_count()
        .context("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_VOTES_SHAPE")?;
    ensure_exact_list_items(
        &optimized_votes,
        vote_count,
        "PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_VOTES",
    )?;
    ensure!(
        vote_count == votes.len(),
        "PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_VOTE_COUNT"
    );

    for (index, (optimized, canonical_bytes)) in
        optimized_votes.iter().zip(votes.iter()).enumerate()
    {
        ensure_exact_list_items(
            &optimized,
            2,
            &format!("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_OPTIMIZED_{index}"),
        )?;
        let proof = optimized
            .at(0)
            .and_then(|value| value.data())
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_PROOF_{index}"))?;
        let signature = optimized
            .at(1)
            .and_then(|value| value.data())
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_SIGNATURE_{index}"))?;

        let canonical = Rlp::new(canonical_bytes);
        let canonical_count = canonical
            .item_count()
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_VOTE_{index}"))?;
        ensure!(
            matches!(canonical_count, 3 | 4),
            "PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_VOTE_SHAPE_{index}"
        );
        let canonical_block_hash: H256 = canonical
            .val_at(0)
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_BLOCK_{index}"))?;
        let sortition_bytes = canonical
            .at(1)
            .and_then(|value| value.data())
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_SORTITION_{index}"))?;
        let sortition = Rlp::new(sortition_bytes);
        ensure_single_rlp_value(
            &sortition,
            sortition_bytes,
            &format!("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_SORTITION_{index}"),
        )?;
        ensure_exact_list_items(
            &sortition,
            4,
            &format!("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_SORTITION_{index}"),
        )?;
        let canonical_signature = canonical
            .at(2)
            .and_then(|value| value.data())
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_SIGNATURE_{index}"))?;
        ensure!(
            canonical_block_hash == block_hash
                && sortition.val_at::<u64>(0)? == period
                && sortition.val_at::<u64>(1)? == round
                && sortition.val_at::<u64>(2)? == step
                && sortition.at(3)?.data()? == proof
                && canonical_signature == signature,
            "PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_MISMATCH_{index}"
        );
    }
    Ok(())
}
