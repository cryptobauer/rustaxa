use super::*;

#[test]
fn block_state_does_not_create_intermediate_concrete_versions() -> Result<()> {
    use crate::production_transition::projection_test::with_intermediate_fault;

    for mode in ["v1", "overlay"] {
        for overwrite in [false, true] {
            for substitute in [false, true] {
                with_test_execution(mode, || {
                    let root = tempfile::tempdir()?;
                    let (selected, vrf) = fixture(root.path(), true)?;
                    let selected = Arc::new(selected);
                    let application = open(&selected, &vrf)?;
                    let signer = LegacyTransactionSigner::new(&[0x55; 32])?;
                    let author = LegacyTransactionSigner::new(&[0x66; 32])?.address();
                    let nibble = |addr: H160| rustaxa_types::keccak256(addr.as_bytes()).0[0] >> 4;
                    let recipients: Vec<_> = (0x40..0x60).map(|byte| H160([byte; 20])).collect();
                    let x = *recipients
                        .iter()
                        .find(|value| {
                            ![nibble(signer.address()), nibble(author)].contains(&nibble(**value))
                        })
                        .unwrap();
                    let y = *recipients
                        .iter()
                        .find(|value| nibble(**value) != nibble(x))
                        .unwrap();
                    let sign = |nonce: u64, receiver| {
                        signer.sign(&LegacyTransactionInput {
                            nonce: nonce.into(),
                            receiver: Some(receiver),
                            value: 1u64.into(),
                            data: Vec::new(),
                            gas: 21000,
                            gas_price: selected.transaction_min_gas_price().max(1).into(),
                            chain_id: selected.bootstrap().pbft_config.chain_id,
                        })
                    };
                    let funding = recipients
                        .into_iter()
                        .enumerate()
                        .map(|(index, addr)| sign(index as u64, addr))
                        .collect::<Result<Vec<_>, _>>()?;
                    publish_contract_period(&application, &selected, vrf, funding, 1, &[1; 32])?;
                    let b = sign(33, y)?;
                    let hash = rustaxa_types::keccak256(&b).0;
                    let mut input = vec![sign(32, x)?, b];
                    if overwrite {
                        input.push(sign(34, x)?);
                    }
                    let candidate = candidate::candidate_with_transactions(
                        &application,
                        &selected,
                        vrf,
                        input,
                    )?;
                    application
                        .inner
                        .application
                        .integration_retain_finalization_candidate(&candidate.block)?;
                    let healthy = prepare_scheduled(&application, &candidate.block)?;
                    let (faulted, trace) = with_intermediate_fault(hash, x.0, substitute, || {
                        prepare_scheduled(&application, &candidate.block)
                    });
                    assert!(trace.reached, "fault hook did not execute");
                    eprintln!(
                        "fault mode={mode} overwrite={overwrite} substitute={substitute} stage_absent={} completed={} result={}",
                        trace.stage_absent,
                        trace.rows.len(),
                        faulted
                            .as_ref()
                            .err()
                            .map_or_else(|| "prepared".into(), |e| format!("{e:#}"))
                    );
                    if mode == "overlay" {
                        assert!(trace.stage_absent);
                        assert_eq!(faulted?.next_identity(), healthy.next_identity());
                        assert!(trace.rows[1].iter().all(|row| row.address != x.0));
                    } else if substitute {
                        assert_eq!(faulted?.next_identity(), healthy.next_identity());
                        let row = trace.rows[1].iter().find(|row| row.address == x.0);
                        assert_eq!(
                            rlp::Rlp::new(&row.unwrap().raw_account_rlp).at(3)?.data()?,
                            rustaxa_types::keccak256(&[]).as_bytes()
                        );
                    } else {
                        assert!(
                            faulted.is_err(),
                            "lost staged account must fail before intent"
                        );
                        assert_eq!(trace.rows.len(), 1);
                    }
                    assert_eq!(
                        application.query_client().final_chain_last_block_number()?,
                        1
                    );
                    Ok(())
                })?;
            }
        }
    }
    Ok(())
}
