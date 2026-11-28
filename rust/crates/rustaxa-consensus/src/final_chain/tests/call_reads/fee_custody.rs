//! Checks DPoS fee custody across the Phalaenopsis and Cornus forks.

use super::*;

#[test]
fn phalaenopsis_transfer_keeps_value_and_period_fees_in_dpos_account() {
    let dir = tempfile::tempdir().unwrap();
    let open_storage = || Arc::new(Storage::new(Config::new(dir.path().into())).unwrap());
    let storage = open_storage();
    let sender = [0x11; 20];
    let key = SigningKey::from_slice(&[12; 32]).unwrap();
    let open = |storage| {
        FinalChain::new_with_rewards_config(
            storage,
            1_000_000.into(),
            0,
            vec![genesis_account(sender, 10_000_000.into())],
            vec![genesis_validator(sender, 1_000.into())],
            GenesisDposConfig::default(),
            FinalChainRewardsConfig {
                magnolia_period: 1.into(),
                phalaenopsis_period: 2.into(),
                cornus_period: 3.into(),
                ..Default::default()
            },
        )
        .unwrap()
    };
    let chain = open(storage.clone());
    let mut expected = balance_of(&chain, DPOS_CONTRACT_ADDRESS);
    let mut nonce = 0;
    for period in 1..=3 {
        let block = signed_pbft_block(&key, period, 100 + period);
        let mut transactions = Vec::new();
        let mut payloads = Vec::new();
        for trailing in if period == 1 {
            &[false, true][..]
        } else {
            &[false][..]
        } {
            let mut data = DPOS_PHALA_ESCROW_TRANSFER_SELECTOR.to_vec();
            if *trailing {
                data.push(0xaa);
            }
            let rlp = vec![0xc1, 1 + nonce as u8];
            payloads.push(rlp.clone());
            transactions.push(test_transaction(TestTransactionInput {
                hash_byte: 1 + nonce as u8,
                sender,
                receiver: Some(DPOS_CONTRACT_ADDRESS),
                nonce,
                value: if *trailing {
                    U256::zero()
                } else {
                    2_000.into()
                },
                gas_price: U256::one(),
                gas_limit: 200_000,
                data,
                rlp,
            }));
            nonce += 1;
        }
        write_period_data(&storage, period, &block, &payloads);
        let dag = FinalizationDagBlock {
            author: sender,
            difficulty: 0,
            transaction_hashes: transactions.iter().map(|tx| tx.hash).collect(),
        };
        let (_, receipts) = chain
            .finalize_block(block, transactions, vec![dag])
            .unwrap();
        for receipt in receipts {
            let (status, gas, _) = receipt_fields(&receipt);
            assert_eq!(status, u8::from(period >= 2));
            expected += U256::from(gas);
            if status == 1 {
                expected += U256::from(2_000);
            }
        }
        assert_eq!(balance_of(&chain, DPOS_CONTRACT_ADDRESS), expected);
    }
    drop(chain);
    drop(storage);
    assert_eq!(
        balance_of(&open(open_storage()), DPOS_CONTRACT_ADDRESS),
        expected
    );
}
