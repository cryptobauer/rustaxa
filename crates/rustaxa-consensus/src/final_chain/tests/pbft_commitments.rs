use super::*;

#[test]
fn pbft_final_chain_hash_recovers_legacy_rule_from_finalized_history() {
    use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
    use rustaxa_types::pbft::PbftBlockLink;

    let path = temp_db_path("pbft-legacy-final-chain-hash");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let mut chain = new_final_chain(storage.clone(), 0, 0, vec![], vec![]);
    chain.dpos_delegation_delay = 2;
    chain.dpos_cornus_period = 10.into();
    for number in 1u8..=4 {
        let header = StoredFinalChainBlockHeader {
            parent_hash: H256::zero(),
            state_root: H256([number; 32]),
            transactions_root: empty_trie_root(),
            receipts_root: empty_trie_root(),
            log_bloom: FinalChainLogBloom::ZERO,
            gas_used: 0.into(),
            total_reward: DposTokenAmount::zero(),
        };
        storage
            .final_chain()
            .write_block_header_with_snapshots(
                number.into(),
                H256([number + 0x10; 32]),
                StoredBlockHeaderRlpOwned::from(&header).as_bytes(),
                empty_receipts_rlp().as_slice(),
                None,
                None,
            )
            .unwrap();
        if number == 2 {
            assert_eq!(chain.pbft_final_chain_hash(3).unwrap(), Some([1; 32]));
            assert!(
                chain
                    .matches_first_legacy_sync_commitment(3, [0x11; 32])
                    .unwrap()
            );
            assert!(
                !chain
                    .matches_first_legacy_sync_commitment(4, [0x12; 32])
                    .unwrap()
            );
        }
    }
    assert_eq!(chain.pbft_final_chain_hash(4).unwrap(), Some([2; 32]));
    assert!(
        !chain
            .matches_first_legacy_sync_commitment(3, [0x11; 32])
            .unwrap()
    );
    for (period, recorded, expected) in [(3_u64, 0x11, 0x13), (3, 1, 3), (4, 0x12, 0x13)] {
        let mut block = rlp::RlpStream::new_list(8);
        for _ in 0..3 {
            block.append(&H256::zero());
        }
        block.append(&H256([recorded; 32]));
        block.append(&period);
        block.append(&1_u64);
        block.begin_list(0);
        block.append(&[0u8; 65].as_slice());
        let block = block.out();
        let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&block)).unwrap();
        let mut data = rlp::RlpStream::new_list(4);
        data.append_raw(&block, 1);
        for _ in 0..3 {
            data.begin_list(0);
        }
        if period == 4 {
            let mut batch = storage.create_write_batch();
            storage
                .batch_delete_raw(&mut batch, Column::PeriodData, &3_u64.to_le_bytes())
                .unwrap();
            storage.commit_write_batch_with_sync(batch, false).unwrap();
        }
        storage.period().write(period, &data.out()).unwrap();
        assert!(
            chain
                .pbft_final_chain_hash(5)
                .unwrap_err()
                .to_string()
                .contains("PBFT_DELAYED_COMMITMENT_HISTORY_MISMATCH")
        );
        storage
            .period()
            .write_pbft_period(link.block_hash, period)
            .unwrap();
        assert_eq!(
            chain.pbft_final_chain_hash(5).unwrap(),
            Some([expected; 32])
        );
    }

    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}
