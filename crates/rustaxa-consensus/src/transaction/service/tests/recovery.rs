use super::*;

#[test]
fn recovery_validation_failure_does_not_publish_partial_sidecar_state() -> Result<()> {
    let (service, temp_dir) = build_service_with_defaults(
        None,
        16,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let existing_hash = H256::from_low_u64_be(1);
    service
        .lock()?
        .sidecar
        .insert_non_finalized(existing_hash, vec![0x11])?;

    let valid_rlp = signed_legacy_transaction_rlp(&SigningKey::from_slice(&[0x74u8; 32])?);
    let valid = LegacyTransactionEnvelope::decode(&valid_rlp)?;
    let (overflow_rlp, overflow) = (0x75u8..=0xFE)
        .find_map(|key_byte| {
            let signing_key = SigningKey::from_slice(&[key_byte; 32]).ok()?;
            let rlp = signed_legacy_transaction_rlp_with_fields(
                &signing_key,
                U256::one(),
                U256::MAX,
                21_000,
                U256::from(3),
            );
            let envelope = LegacyTransactionEnvelope::decode(&rlp).ok()?;
            (envelope.hash > valid.hash).then_some((rlp, envelope))
        })
        .context("test must find an overflowing transaction ordered after survivor")?;
    {
        let state = service.lock()?;
        state.storage.transaction().write(valid.hash, &valid_rlp)?;
        state
            .storage
            .transaction()
            .write(overflow.hash, &overflow_rlp)?;
    }

    let error = service
        .recover_non_finalized()
        .expect_err("overflowing recovery envelope must fail");
    assert!(
        error
            .to_string()
            .contains("TM_NONFINALIZED_RECOVERY_ENVELOPE_INSPECT")
    );
    let state = service.lock()?;
    assert!(state.sidecar.contains_non_finalized(existing_hash));
    assert!(!state.sidecar.contains_non_finalized(valid.hash));
    drop(state);

    std::fs::remove_dir_all(temp_dir)?;
    Ok(())
}
