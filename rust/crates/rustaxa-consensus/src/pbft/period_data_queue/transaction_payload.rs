//! Resolves canonical transaction bytes and DAG transaction identities.

use super::*;

pub(super) fn decode_dag_transaction_hashes(bundle_rlp: &Rlp<'_>) -> Result<Vec<H256>> {
    if bundle_rlp.is_empty() {
        return Ok(Vec::new());
    }
    ensure!(
        bundle_rlp.item_count()? == 3,
        "PBFT_PERIOD_DATA_QUEUE_DAG_BUNDLE_SHAPE"
    );
    ensure_exact_list_items(bundle_rlp, 3, "PBFT_PERIOD_DATA_QUEUE_DAG_BUNDLE")?;
    validate_finalized_dag_bundle_shape(bundle_rlp)?;
    let block_count = bundle_rlp
        .at(2)
        .context("PBFT_PERIOD_DATA_QUEUE_DAG_BLOCKS")?
        .item_count()?;
    let bundle = FinalizedDagBlockBundleRlp::new(bundle_rlp.as_raw());
    let mut hashes = Vec::new();
    for position in 0..block_count {
        let block = DagBlock::try_from(DagBlockRlp::new(
            &bundle
                .canonical_block_rlp(position)
                .context("PBFT_PERIOD_DATA_QUEUE_DAG_BLOCK")?,
        ))
        .context("PBFT_PERIOD_DATA_QUEUE_DAG_BLOCK")?;
        hashes.extend(block.transactions);
    }
    Ok(hashes)
}

pub(super) struct DecodedPeriodTransactions {
    pub(super) rlps: Vec<Vec<u8>>,
    pub(super) hashes: Vec<H256>,
    pub(super) identities: Vec<PeriodDataQueueTransactionIdentity>,
}

pub(super) fn decode_period_transactions(
    transactions: &Rlp<'_>,
) -> Result<DecodedPeriodTransactions> {
    ensure!(
        transactions.is_list(),
        "PBFT_PERIOD_DATA_QUEUE_TRANSACTIONS_SHAPE"
    );
    let transaction_count = transactions
        .item_count()
        .context("PBFT_PERIOD_DATA_QUEUE_TRANSACTIONS_SHAPE")?;
    ensure_exact_list_items(
        transactions,
        transaction_count,
        "PBFT_PERIOD_DATA_QUEUE_TRANSACTIONS",
    )?;
    let mut rlps = Vec::new();
    let mut hashes = Vec::new();
    let mut identities = Vec::new();
    for (index, transaction) in transactions.iter().enumerate() {
        let bytes = transaction.as_raw().to_vec();
        ensure_single_rlp_value(
            &transaction,
            &bytes,
            &format!("PBFT_PERIOD_DATA_QUEUE_TRANSACTION_{index}"),
        )?;
        ensure_exact_list_items(
            &transaction,
            9,
            &format!("PBFT_PERIOD_DATA_QUEUE_TRANSACTION_{index}"),
        )?;
        let envelope = LegacyTransactionEnvelope::decode(&bytes)
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_TRANSACTION_{index}"))?;
        let sender = envelope
            .sender
            .ok_or_else(|| anyhow!("PBFT_PERIOD_DATA_QUEUE_TRANSACTION_SENDER_{index}"))?;
        let nonce = envelope.nonce.to_big_endian();
        rlps.push(bytes);
        hashes.push(envelope.hash);
        identities.push(PeriodDataQueueTransactionIdentity {
            input_index: index as u64,
            hash: envelope.hash,
            transaction_nonce: nonce,
            sender: sender.into(),
        });
    }
    Ok(DecodedPeriodTransactions {
        rlps,
        hashes,
        identities,
    })
}

fn validate_finalized_dag_bundle_shape(bundle: &Rlp<'_>) -> Result<()> {
    for (field, name) in [
        (0, "ORDERED_TRANSACTIONS"),
        (1, "TRANSACTION_INDEXES"),
        (2, "COMPACT_BLOCKS"),
    ] {
        let list = bundle
            .at(field)
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_DAG_{name}"))?;
        let count = list
            .item_count()
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_DAG_{name}"))?;
        ensure_exact_list_items(&list, count, &format!("PBFT_PERIOD_DATA_QUEUE_DAG_{name}"))?;
    }

    let ordered_transactions = bundle.at(0)?;
    for (position, transaction_hash) in ordered_transactions.iter().enumerate() {
        transaction_hash
            .as_val::<H256>()
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_DAG_TRANSACTION_{position}"))?;
    }

    let index_lists = bundle.at(1)?;
    let compact_blocks = bundle.at(2)?;
    ensure!(
        index_lists.item_count()? == compact_blocks.item_count()?,
        "PBFT_PERIOD_DATA_QUEUE_DAG_INDEX_BLOCK_COUNT"
    );
    for position in 0..compact_blocks.item_count()? {
        let indexes = index_lists.at(position)?;
        let index_count = indexes.item_count()?;
        ensure_exact_list_items(
            &indexes,
            index_count,
            &format!("PBFT_PERIOD_DATA_QUEUE_DAG_INDEXES_{position}"),
        )?;
        let block = compact_blocks.at(position)?;
        ensure_exact_list_items(
            &block,
            7,
            &format!("PBFT_PERIOD_DATA_QUEUE_DAG_BLOCK_{position}"),
        )?;
        let vdf_bytes = block
            .at(3)
            .and_then(|value| value.data())
            .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_DAG_BLOCK_VDF_{position}"))?;
        if !vdf_bytes.is_empty() {
            let vdf = Rlp::new(vdf_bytes);
            ensure_single_rlp_value(
                &vdf,
                vdf_bytes,
                &format!("PBFT_PERIOD_DATA_QUEUE_DAG_BLOCK_VDF_{position}"),
            )?;
            ensure_exact_list_items(
                &vdf,
                4,
                &format!("PBFT_PERIOD_DATA_QUEUE_DAG_BLOCK_VDF_{position}"),
            )?;
            decode_vdf_sortition_payload(vdf_bytes)
                .with_context(|| format!("PBFT_PERIOD_DATA_QUEUE_DAG_BLOCK_VDF_{position}"))?;
        }
        let tips = block.at(4)?;
        let tip_count = tips.item_count()?;
        ensure_exact_list_items(
            &tips,
            tip_count,
            &format!("PBFT_PERIOD_DATA_QUEUE_DAG_BLOCK_TIPS_{position}"),
        )?;
    }
    Ok(())
}
