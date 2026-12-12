//! Prefer the standalone DAG block. Reconstruct it from period data only
//! when the location falls at or below the captured published head.

use super::*;
use rustaxa_types::recover_address;

const MAX_DAG_TIPS: usize = 32;

impl ConsensusQueryApi {
    pub(super) fn dashboard_dag(
        &self,
        hash: H256,
        page: Page,
        published: u64,
    ) -> Result<DashboardDetail> {
        let repository = self.storage.dag();
        let standalone = repository.non_finalized_rlp(hash)?;
        let location = repository.period_optional(hash)?;
        let confirmed = location.filter(|(period, _)| *period <= published);
        let bytes = match (standalone, confirmed) {
            (Some(bytes), _) => bytes,
            (None, Some((period, position))) => {
                let record = self.finalized_period_bytes(period)?;
                if record.is_empty() {
                    return Ok(empty(DetailStatus::Unavailable));
                }
                if record.len() > MAX_PERIOD_BYTES {
                    return Ok(empty(DetailStatus::TooLarge));
                }
                let bundle = Rlp::new(&record).at(DAG_BLOCKS_POS_IN_PERIOD_DATA)?;
                let position = position as usize;
                if period::dag_reconstruction_rows(&bundle, position..position + 1)? == 0 {
                    return Ok(empty(DetailStatus::TooLarge));
                }
                FinalizedDagBlockBundleRlp::new(bundle.as_raw()).canonical_block_rlp(position)?
            }
            (None, None) if location.is_some() => return Ok(empty(DetailStatus::Pending)),
            (None, None) => return Ok(empty(DetailStatus::Unknown)),
        };
        if bytes.len() > MAX_DAG_PAGE_BYTES {
            return Ok(empty(DetailStatus::TooLarge));
        }
        ensure!(keccak256(&bytes) == hash, "DASHBOARD_DAG_HASH_MISMATCH");
        Ok((
            DetailStatus::Available,
            dag_details(&bytes, hash, page, confirmed)?,
        ))
    }
}

fn dag_details(
    bytes: &[u8],
    hash: H256,
    page: Page,
    location: Option<(u64, u32)>,
) -> Result<Value> {
    let block = Rlp::new(bytes);
    ensure!(list_item_count(&block)? == 8, "DASHBOARD_DAG_BLOCK_SHAPE");
    let tips = block.at(4)?;
    let tips = dag_hashes(&tips)?;
    let transactions = block.at(5)?;
    let transactions = dag_hashes(&transactions)?;
    let signature = block.at(6)?;
    ensure!(signature.is_data(), "DASHBOARD_DAG_SIGNATURE_SHAPE");
    let signature = signature.data()?.try_into()?;

    // The signing hash covers every included transaction. Use the stored RLP fields
    // to avoid building a decoded list of hashes for this calculation.
    let mut unsigned = RlpStream::new_list(7);
    for field in [0, 1, 2, 3, 4, 5, 7] {
        unsigned.append_raw(block.at(field)?.as_raw(), 1);
    }
    let author = recover_address(signature, &keccak256(&unsigned.out()));
    let (window, next_offset) = page_range(page, transactions.len());
    let items = window
        .map(|index| {
            Ok(json!({
                "hash": dag_hash(&transactions[index])?,
                "index": index.to_string(),
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    let visible_tips = tips
        .iter()
        .take(MAX_DAG_TIPS)
        .map(dag_hash)
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({
        "hash": hex_data(hash.as_bytes()),
        "author": author.map(|address| hex_data(address.as_bytes())),
        "timestamp": block.val_at::<u64>(2)?.to_string(),
        "level": block.val_at::<u64>(1)?.to_string(),
        "pivot": hex_data(block.val_at::<H256>(0)?.as_bytes()),
        "tips": visible_tips,
        "omitted_tips": tips.len().saturating_sub(MAX_DAG_TIPS),
        "period": location.map(|(period, _)| period.to_string()),
        "position": location.map(|(_, position)| position.to_string()),
        "items": items,
        "next_offset": next_offset,
    }))
}

fn dag_hashes<'a>(list: &Rlp<'a>) -> Result<&'a [[u8; 33]]> {
    ensure!(list.is_list(), "DASHBOARD_DAG_HASH_LIST_SHAPE");
    let (hashes, tail) = list.data()?.as_chunks::<33>();
    ensure!(tail.is_empty(), "DASHBOARD_DAG_HASH_LIST_SIZE");
    Ok(hashes)
}

fn dag_hash(bytes: &[u8; 33]) -> Result<String> {
    ensure!(bytes[0] == 0xa0, "DASHBOARD_DAG_HASH_SHAPE");
    Ok(hex_data(&bytes[1..]))
}
