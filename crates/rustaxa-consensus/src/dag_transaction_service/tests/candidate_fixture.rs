//! Builds and reads deterministic PBFT candidate fixtures.

use super::*;
use k256::ecdsa::signature::hazmat::PrehashSigner;

type ColumnRows = (String, Vec<(Vec<u8>, Vec<u8>)>);

pub(super) struct InputFixture {
    pub(super) path: PathBuf,
    pub(super) storage: Arc<Storage>,
    pub(super) root: DagTransactionService,
}

impl InputFixture {
    pub(super) fn new() -> Result<Self> {
        let path = unique_temp_dir("pbft_input_capture");
        let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
        let root = DagTransactionService::restore(storage.clone(), service_config())?;
        root.lock_dag()?.state.advance_empty_period(1)?;
        let head = serde_json::json!({"head_hash": format!("{:#x}", H256::zero()), "last_pbft_block_hash": format!("{:#x}", H256::repeat_byte(0xaa)), "size": 1, "non_empty_size": 0});
        storage
            .pbft()
            .write_head(H256::zero(), &serde_json::to_vec(&head)?)?;
        let header = rustaxa_types::StoredFinalChainBlockHeader {
            parent_hash: H256::zero(),
            state_root: H256::repeat_byte(0x31),
            transactions_root: H256::zero(),
            receipts_root: H256::zero(),
            log_bloom: Default::default(),
            gas_used: 0.into(),
            total_reward: Default::default(),
        };
        let header =
            rustaxa_types::codec::rlp::final_chain::StoredBlockHeaderRlpOwned::from(&header);
        storage.final_chain().write_block_header(
            1,
            H256::repeat_byte(0x32),
            header.as_bytes(),
            &[0xc0],
        )?;
        Ok(Self {
            path,
            storage,
            root,
        })
    }
    pub(super) fn tx(seed: u8) -> Vec<u8> {
        signed_legacy_transaction_rlp(&SigningKey::from_slice(&[seed; 32]).unwrap())
    }
    pub(super) fn tx_with_nonce(seed: u8, nonce: u64) -> Result<Vec<u8>> {
        let key = SigningKey::from_slice(&[seed; 32])?;
        let chain_id = 2999_u64;
        let mut unsigned = RlpStream::new_list(9);
        unsigned
            .append(&nonce)
            .append(&2_u64)
            .append(&21_000_u64)
            .append(&H160::repeat_byte(0x44))
            .append(&3_u64)
            .append(&Vec::<u8>::new())
            .append(&chain_id)
            .append(&0_u64)
            .append(&0_u64);
        let (signature, recovery) = key.sign_prehash(keccak256(&unsigned.out()).as_bytes())?;
        let signature = signature.to_bytes();
        let mut signed = RlpStream::new_list(9);
        signed
            .append(&nonce)
            .append(&2_u64)
            .append(&21_000_u64)
            .append(&H160::repeat_byte(0x44))
            .append(&3_u64)
            .append(&Vec::<u8>::new())
            .append(&(chain_id * 2 + 35 + u64::from(recovery.to_byte())))
            .append(&U256::from_big_endian(&signature[..32]))
            .append(&U256::from_big_endian(&signature[32..]));
        Ok(signed.out().to_vec())
    }
    pub(super) fn include(&self, raw: &[u8]) -> Result<H256> {
        let hash = keccak256(raw);
        self.root
            .lock_transaction()?
            .sidecar
            .insert_non_finalized(hash, raw.to_vec())?;
        Ok(hash)
    }
    pub(super) fn block(&self, pivot: H256, level: u64, transactions: &[H256]) -> Result<H256> {
        self.block_with_tips(pivot, &[], level, transactions)
    }
    pub(super) fn block_with_tips(
        &self,
        pivot: H256,
        tips: &[H256],
        level: u64,
        transactions: &[H256],
    ) -> Result<H256> {
        let raw = composed_add_block_rlp(pivot, level, transactions);
        let raw = if tips.is_empty() {
            raw
        } else {
            let view = rlp::Rlp::new(&raw);
            let mut with_tips = RlpStream::new_list(8);
            for index in 0..8 {
                if index == 4 {
                    with_tips.begin_list(tips.len());
                    for tip in tips {
                        with_tips.append(tip);
                    }
                } else {
                    with_tips.append_raw(view.at(index)?.as_raw(), 1);
                }
            }
            with_tips.out().to_vec()
        };
        let decoded = DagBlock::try_from(DagBlockRlp::new(&raw))?;
        let (signature, recovery) = SigningKey::from_slice(&[0x71; 32])
            .unwrap()
            .sign_prehash(decoded.signing_hash().as_bytes())?;
        let mut signature = signature.to_bytes().to_vec();
        signature.push(recovery.to_byte());
        let view = rlp::Rlp::new(&raw);
        let mut signed = RlpStream::new_list(8);
        for i in 0..8 {
            if i == 6 {
                signed.append(&signature);
            } else {
                signed.append_raw(view.at(i)?.as_raw(), 1);
            }
        }
        let raw = signed.out().to_vec();
        let block = dag_manager_block_from_rlp(&raw)?;
        self.root.lock_dag()?.state.add_block(block.clone())?;
        save_dag_block_to_storage(self.storage.as_ref(), block.hash, level, 1, &raw)?;
        Ok(block.hash)
    }
    pub(super) fn candidate(&self, pivot: H256) -> Result<Vec<u8>> {
        let order = if pivot.is_zero() {
            vec![]
        } else {
            self.root.lock_dag()?.state.compute_order(pivot).unwrap()
        };
        let order_hash = if order.is_empty() {
            H256::zero()
        } else {
            let mut raw = RlpStream::new_list(1);
            raw.begin_list(order.len());
            for hash in order {
                raw.append(&hash);
            }
            keccak256(&raw.out())
        };
        let fields = |raw: &mut RlpStream| {
            raw.append(&H256::repeat_byte(0xaa))
                .append(&pivot)
                .append(&order_hash)
                .append(&H256::zero())
                .append(&2_u64)
                .append(&10_u64)
                .begin_list(0);
        };
        let mut unsigned = RlpStream::new_list(7);
        fields(&mut unsigned);
        let (signature, recovery) = SigningKey::from_slice(&[0x72; 32])
            .unwrap()
            .sign_prehash(keccak256(&unsigned.out()).as_bytes())?;
        let mut signature = signature.to_bytes().to_vec();
        signature.push(recovery.to_byte());
        let mut signed = RlpStream::new_list(8);
        fields(&mut signed);
        signed.append(&signature);
        Ok(signed.out().to_vec())
    }
    pub(super) fn limits() -> crate::pbft_execution_validation::PbftExecutionInputLimits {
        crate::pbft_execution_validation::PbftExecutionInputLimits {
            maximum_bytes: 4 * 1024 * 1024,
            maximum_dag_blocks: 32,
            maximum_transactions: 128,
        }
    }
    fn rows(storage: &Storage) -> Result<Vec<ColumnRows>> {
        rustaxa_storage::Column::all()
            .iter()
            .copied()
            .map(|column| {
                let rows = storage
                    .iter(column)
                    .map(|row| {
                        let (k, v) = row?;
                        Ok((k.to_vec(), v.to_vec()))
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok((column.name().to_owned(), rows))
            })
            .collect()
    }
    pub(super) fn capture(
        &self,
        raw: &[u8],
        limits: crate::pbft_execution_validation::PbftExecutionInputLimits,
    ) -> Result<
        crate::pbft_execution_inputs::PbftInputCapture<
            crate::pbft_execution_inputs::PbftCandidateInputs,
        >,
    > {
        let before = Self::rows(&self.storage)?;
        let result = self.root.snapshot_pbft_execution_inputs(raw, limits);
        assert_eq!(Self::rows(&self.storage)?, before);
        result
    }
    pub(super) fn ready(
        &self,
        raw: &[u8],
    ) -> Result<crate::pbft_execution_inputs::PbftCandidateInputs> {
        match self.capture(raw, Self::limits())? {
            crate::pbft_execution_inputs::PbftInputCapture::Ready(input) => Ok(input),
            other => anyhow::bail!("expected captured inputs: {other:?}"),
        }
    }
    pub(super) fn raw_put(
        &self,
        column: rustaxa_storage::Column,
        key: &[u8],
        value: &[u8],
    ) -> Result<()> {
        let mut batch = self.storage.create_write_batch();
        self.storage.batch_put_raw(&mut batch, column, key, value)?;
        self.storage.commit_write_batch_with_sync(batch, true)
    }
    pub(super) fn period_data(transactions: &[Vec<u8>]) -> Vec<u8> {
        let mut out = RlpStream::new_list(4);
        out.begin_list(0)
            .begin_list(0)
            .begin_list(0)
            .begin_list(transactions.len());
        for tx in transactions {
            out.append_raw(tx, 1);
        }
        out.out().to_vec()
    }
    pub(super) fn finish(self) -> Result<()> {
        let before = Self::rows(&self.storage)?;
        let Self {
            path,
            root,
            storage,
        } = self;
        drop(root);
        drop(storage);
        let mut cfg = Config::new(path.clone());
        cfg.create_if_missing = false;
        cfg.create_missing_column_families = false;
        let reopened = Storage::new(cfg)?;
        assert_eq!(Self::rows(&reopened)?, before);
        drop(reopened);
        std::fs::remove_dir_all(path)?;
        Ok(())
    }
}
