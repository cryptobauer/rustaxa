use super::*;
use crate::production_owner::fixture_tests::fixture;
use crate::production_transition::{projection_test, with_test_execution};
use rustaxa_types::transaction::{LegacyTransactionInput, LegacyTransactionSigner};

#[test]
fn certified_projection_preserves_scalar_bytes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (selected, vrf) = fixture(root.path(), true)?;
    let selected = Arc::new(selected);
    let application = open(&selected, &vrf)?;
    let recipients = paired_recipients();
    let signer = LegacyTransactionSigner::new(&[0x55; 32])?;
    let sign = |nonce: u64, recipient| {
        signer.sign(&LegacyTransactionInput {
            nonce: nonce.into(),
            value: 1u64.into(),
            gas_price: selected.transaction_min_gas_price().max(1).into(),
            gas: 21_000,
            data: Vec::new(),
            receiver: Some(recipient),
            chain_id: selected.bootstrap().pbft_config.chain_id,
        })
    };
    let retain = |application: &ProductionApplication, block: &[u8]| {
        application
            .inner
            .application
            .integration_retain_finalization_candidate(block)
    };
    let funding = recipients
        .iter()
        .copied()
        .enumerate()
        .map(|(nonce, recipient)| sign(nonce as u64, recipient))
        .collect::<Result<Vec<_>, _>>()?;
    let predecessor =
        candidate::candidate_with_transactions(&application, &selected, vrf, funding)?;
    retain(&application, &predecessor.block)?;
    application
        .publish_verified_transition(prepare_scheduled(&application, &predecessor.block)?)?;
    drop(application);

    let application = open(&selected, &vrf)?;
    let transactions = (32..38)
        .map(|nonce| sign(nonce, recipients[(nonce % 2) as usize]))
        .collect::<Result<Vec<_>, _>>()?;
    let candidate =
        candidate::candidate_with_transactions(&application, &selected, vrf, transactions)?;
    retain(&application, &candidate.block)?;
    let prepare = |scalar| {
        projection_test::prepare(scalar, || {
            with_test_execution("v1", || prepare_scheduled(&application, &candidate.block))
        })
    };
    let (scalar, scalar_reuse) = prepare(true);
    let (cached, cached_reuse) = prepare(false);
    assert_eq!(scalar_reuse, 0);
    assert!(cached_reuse > 0, "fixture must reuse a direct branch check");
    let scalar = scalar?;
    let cached = cached?;
    assert_eq!(cached.request_digest(), scalar.request_digest());
    cached.assert_projection_matches(&scalar, 6);
    assert_eq!(
        application.query_client().final_chain_last_block_number()?,
        1
    );
    Ok(())
}

fn paired_recipients() -> Vec<ethereum_types::H160> {
    // Two distinct second nibbles keep each root child large enough to hash.
    let mut pairs = [[None; 2]; 16];
    for index in 100_000.. {
        let address = ethereum_types::H160::from_low_u64_be(index);
        let key = rustaxa_types::keccak256(address.as_bytes()).0[0];
        let pair = &mut pairs[usize::from(key >> 4)];
        match pair {
            [None, _] => pair[0] = Some((key, address)),
            [Some((first, _)), None] if *first != key => pair[1] = Some((key, address)),
            _ => (),
        }
        if pairs.iter().all(|pair| pair[1].is_some()) {
            return pairs
                .into_iter()
                .flatten()
                .map(|entry| entry.unwrap().1)
                .collect();
        }
    }
    unreachable!()
}
