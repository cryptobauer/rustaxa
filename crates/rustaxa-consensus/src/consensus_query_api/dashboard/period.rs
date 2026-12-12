//! Build period details and compare an observed PBFT hash with the stored block.

use super::*;
use rustaxa_types::pbft::PbftBlockLink;
use rustaxa_vdf::vrf::VRF_PROOF_BYTES;

impl ConsensusQueryApi {
    pub(super) fn dashboard_period(
        &self,
        period: u64,
        target: Option<H256>,
        published: u64,
    ) -> Result<DashboardDetail> {
        self.with_dashboard_period(period, published, |_, block, link| {
            if let Some(target) = target.filter(|target| *target != link.block_hash) {
                return Ok((
                    DetailStatus::Mismatch,
                    json!({
                        "period": period.to_string(),
                        "observed_hash": hex_data(target.as_bytes()),
                        "canonical_hash": hex_data(link.block_hash.as_bytes()),
                    }),
                ));
            }
            let metadata = PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(block.as_raw()))?;
            Ok((
                DetailStatus::Available,
                json!({
                    "period": period.to_string(),
                    "hash": hex_data(link.block_hash.as_bytes()),
                    "previous_hash": hex_data(link.prev_block_hash.as_bytes()),
                    "proposer": hex_data(metadata.author.as_bytes()),
                    "timestamp": metadata.timestamp.to_string(),
                    "pivot": hex_data(link.pivot_dag_block_hash.as_bytes()),
                    "order_hash": hex_data(block.val_at::<H256>(PBFT_ORDER_HASH_POS)?.as_bytes()),
                }),
            ))
        })
    }

    pub(super) fn dashboard_period_dag(
        &self,
        period: u64,
        page: Page,
        published: u64,
    ) -> Result<DashboardDetail> {
        self.with_dashboard_period(period, published, |data, _, link| {
            let bundle = data.at(DAG_BLOCKS_POS_IN_PERIOD_DATA)?;
            let (items, next_offset) = if bundle.is_empty() {
                (Vec::new(), None)
            } else {
                let Some(items) = dag_order(&bundle, page)? else {
                    return Ok(empty(DetailStatus::TooLarge));
                };
                items
            };
            Ok((
                DetailStatus::Available,
                json!({
                    "period": period.to_string(),
                    "hash": hex_data(link.block_hash.as_bytes()),
                    "items": items,
                    "next_offset": next_offset,
                }),
            ))
        })
    }

    pub(super) fn dashboard_certificate(
        &self,
        period: u64,
        page: Page,
        published: u64,
    ) -> Result<DashboardDetail> {
        self.with_dashboard_period(period, published, |_, _, link| {
            let Some(next_period) = period.checked_add(1).filter(|next| *next <= published) else {
                return Ok(empty(DetailStatus::Unavailable));
            };
            let bytes = self.finalized_period_bytes(next_period)?;
            if bytes.len() > MAX_PERIOD_BYTES {
                return Ok(empty(DetailStatus::TooLarge));
            }
            if bytes.is_empty() {
                return Ok(empty(DetailStatus::Unavailable));
            }
            let bundle = Rlp::new(&bytes).at(CERT_VOTES_POS_IN_PERIOD_DATA)?;
            project_certificate(&bundle, period, link.block_hash, page)
        })
    }

    pub(super) fn with_dashboard_period(
        &self,
        period: u64,
        published: u64,
        read: impl FnOnce(Rlp<'_>, Rlp<'_>, PbftBlockLink) -> Result<DashboardDetail>,
    ) -> Result<DashboardDetail> {
        if period > published {
            return Ok(empty(DetailStatus::Pending));
        }
        let data = self.finalized_period_bytes(period)?;
        if data.len() > MAX_PERIOD_BYTES {
            return Ok(empty(DetailStatus::TooLarge));
        }
        if data.is_empty() {
            return Ok(empty(DetailStatus::Unavailable));
        }
        let data = Rlp::new(&data);
        let block = data.at(PBFT_BLOCK_POS_IN_PERIOD_DATA)?;
        let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(block.as_raw()))?;
        ensure!(link.period == period, "DASHBOARD_PBFT_PERIOD_MISMATCH");
        read(data, block, link)
    }
}

type DagPage = (Vec<Value>, Option<usize>);

fn dag_order(bundle: &Rlp<'_>, page: Page) -> Result<Option<DagPage>> {
    let blocks =
        FinalizedDagBlockBundleRlp::new(bundle.as_raw()).canonical_blocks_from(page.offset)?;
    let requested = blocks.len().min(page.limit);
    let rows = dag_reconstruction_rows(bundle, page.offset..page.offset + requested)?;
    if requested > 0 && rows == 0 {
        return Ok(None);
    }
    let end = page.offset + rows;
    let window = page.offset..end;
    let next_offset = (rows < blocks.len()).then_some(end);
    let items = blocks
        .take(window.len())
        .zip(window)
        .map(|(block, index)| {
            Ok(json!({
                "hash": hex_data(keccak256(&block?).as_bytes()),
                "index": index.to_string(),
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Some((items, next_offset)))
}

pub(super) fn dag_reconstruction_rows(bundle: &Rlp<'_>, window: Range<usize>) -> Result<usize> {
    let indexes = bundle.at(1)?;
    let blocks = bundle.at(2)?;
    let mut remaining = MAX_DAG_PAGE_BYTES;
    let mut rows = 0;
    for index in window {
        let encoded = indexes.at(index)?;
        ensure!(encoded.is_list(), "DASHBOARD_DAG_INDEX_LIST_SHAPE");
        let size = blocks.at(index)?.as_raw().len() + 16;
        // Every transaction index occupies at least one byte and expands to a
        // 33-byte encoded hash. Count the encoded bytes as an upper bound.
        let estimate = size + encoded.data()?.len().saturating_mul(33);
        let Some(budget) = remaining.checked_sub(estimate) else {
            break;
        };
        remaining = budget;
        rows += 1;
    }
    Ok(rows)
}

fn project_certificate(
    bundle: &Rlp<'_>,
    period: u64,
    hash: H256,
    page: Page,
) -> Result<DashboardDetail> {
    if bundle.is_empty() {
        return Ok(empty(DetailStatus::Unavailable));
    }
    ensure!(
        list_item_count(bundle)? == PBFT_VOTES_BUNDLE_FIELDS,
        "DASHBOARD_CERTIFICATE_BUNDLE_SHAPE"
    );
    let target = bundle.val_at::<H256>(PBFT_VOTES_BUNDLE_BLOCK_HASH_POS)?;
    let certified = bundle.val_at::<u64>(PBFT_VOTES_BUNDLE_PERIOD_POS)?;
    let step = bundle.val_at::<u64>(PBFT_VOTES_BUNDLE_STEP_POS)?;
    if certified != period || target != hash || step != PBFT_CERT_VOTE_STEP {
        return Ok(empty(DetailStatus::Unavailable));
    }
    let round = bundle.val_at::<u64>(PBFT_VOTES_BUNDLE_ROUND_POS)?;
    let votes = bundle.at(PBFT_VOTES_BUNDLE_VOTES_POS)?;
    let vote_count = list_item_count(&votes)?;
    if vote_count == 0 {
        return Ok(empty(DetailStatus::Unavailable));
    }
    let (window, next_offset) = page_range(page, vote_count);
    let items = window
        .map(|index| {
            let voter = certificate_voter(&votes.at(index)?, hash, period, round, step);
            Ok(json!({
                "index": index.to_string(),
                "voter": voter.map(|address| hex_data(address.as_bytes())),
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((
        DetailStatus::Available,
        json!({
            "period": period.to_string(),
            "hash": hex_data(hash.as_bytes()),
            "round": round.to_string(),
            "step": step.to_string(),
            "vote_count": vote_count.to_string(),
            "items": items,
            "next_offset": next_offset,
        }),
    ))
}

fn certificate_voter(
    optimized: &Rlp<'_>,
    hash: H256,
    period: u64,
    round: u64,
    step: u64,
) -> Option<H160> {
    let proof = optimized
        .at(PBFT_OPTIMIZED_VOTE_PROOF_POS)
        .ok()?
        .data()
        .ok()?;
    let signature = optimized
        .at(PBFT_OPTIMIZED_VOTE_SIGNATURE_POS)
        .ok()?
        .data()
        .ok()?;
    if proof.len() != VRF_PROOF_BYTES || signature.len() != 65 {
        return None;
    }
    let vote =
        super::super::pbft::reconstruct_optimized_vote(hash, period, round, step, proof, signature);
    let vote = crate::slashing::decode_legacy_pbft_vote(&vote).ok()?;
    if vote.signature[64] > 3 {
        return None;
    }
    crate::slashing::recover_validator_address(&vote.metadata.vote_hash, &vote.signature)
}
