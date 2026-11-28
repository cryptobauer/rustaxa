//! Builds disposable native storage and signs transactions for integration tests.

use super::*;

/// Builds only a disposable historical fixture from an actual native selection.
/// The production loader must close and reopen these stores after this call.
pub fn prepare_disposable_native_fixture(
    selected: &rustaxa_native_config::SelectedProductionConfig,
) -> Result<String> {
    let mut preparation =
        crate::production_bootstrap::application_bootstrap_from_selected(selected)?;
    let path = preparation.storage_path.clone();
    ensure!(
        !path.join("db").exists() && !path.join("state_db").exists(),
        "PRODUCTION_FIXTURE_PATH_ALREADY_USED"
    );
    preparation.storage_path = path.join("native-inputs");
    ensure!(
        !preparation.storage_path.exists(),
        "PRODUCTION_FIXTURE_INPUT_PATH_ALREADY_USED"
    );
    // This temporary descriptor is never supplied to the production factory.
    preparation.final_chain.state_api_committed_root = H256::zero();
    let native = preparation.bootstrap()?;
    let (batch, catalog) = native.final_chain.concrete_genesis_inputs_for_test()?;
    drop(native);
    let mut bootstrap = crate::production_bootstrap::application_bootstrap_from_selected(selected)?;
    let chain: [u8; 32] = concrete_chain_config_identity(bootstrap.storage_genesis_hash)
        .try_into()
        .map_err(|_| anyhow::anyhow!("PRODUCTION_FIXTURE_CHAIN_WIDTH"))?;
    let concrete = ConcreteStateLifecycle::create_fresh_exclusive(
        path.join("state_db"),
        chain,
        batch,
        catalog,
    )?;
    let observation = concrete.observation()?;
    bootstrap.final_chain.state_api_committed_root = H256(observation.committed.state_root);
    bootstrap.final_chain.state_api_committed_period = 0;
    let genesis = bootstrap.storage_genesis_hash;
    let application = bootstrap.bootstrap()?;
    let header = application
        .consensus_query_api_for_bridge()
        .final_chain_block_by_number(0)?;
    ensure!(header.found, "PRODUCTION_FIXTURE_GENESIS_HEADER_MISSING");
    let (native, accounts) = application
        .final_chain
        .genesis_snapshots_for_integration_test()?;
    let empty = RlpStream::new_list(0).out();
    application
        .storage
        .final_chain()
        .write_block_header_with_snapshots(
            0,
            H256(header.hash),
            &header.stored_header_rlp,
            &empty,
            Some(&native),
            Some(&accounts),
        )?;
    let mut pairing = RlpStream::new_list(4);
    pairing
        .append(&1_u64)
        .append(&genesis.as_bytes())
        .append(&observation.identity.database_id.as_slice())
        .append(&observation.identity.chain_id.as_slice());
    application
        .storage
        .final_chain()
        .write_concrete_state_pairing(&pairing.out())?;
    let evidence = format!(
        "path={} genesis={genesis:?} period=0 concrete_root={:?}",
        path.display(),
        observation.committed.state_root
    );
    drop(application);
    drop(concrete);
    Ok(evidence)
}

pub fn signed_fixture_transaction(
    selected: &rustaxa_native_config::SelectedProductionConfig,
    secret: [u8; 32],
    nonce: u64,
) -> Result<PublicTransactionSubmissionRequest> {
    sign_fixture_transaction(
        selected,
        secret,
        nonce,
        21_000,
        Some(ethereum_types::H160::repeat_byte(0x79)),
        1,
        &[],
    )
}

pub fn signed_fixture_bridge_creation(
    selected: &rustaxa_native_config::SelectedProductionConfig,
    secret: [u8; 32],
) -> Result<PublicTransactionSubmissionRequest> {
    // The getter returns the block timestamp. The system sender writes slot zero.
    let init = [
        0x60, 0x15, 0x60, 0x0c, 0x60, 0x00, 0x39, 0x60, 0x15, 0x60, 0x00, 0xf3, 0x33, 0x15, 0x60,
        0x0b, 0x57, 0x60, 0x01, 0x60, 0x00, 0x55, 0x00, 0x5b, 0x42, 0x60, 0x00, 0x52, 0x60, 0x20,
        0x60, 0x00, 0xf3,
    ];
    sign_fixture_transaction(selected, secret, 0, 200_000, None, 0, &init)
}

fn sign_fixture_transaction(
    selected: &rustaxa_native_config::SelectedProductionConfig,
    secret: [u8; 32],
    nonce: u64,
    gas: u64,
    receiver: Option<ethereum_types::H160>,
    value: u64,
    input: &[u8],
) -> Result<PublicTransactionSubmissionRequest> {
    let bootstrap = crate::production_bootstrap::application_bootstrap_from_selected(selected)?;
    let chain_id = bootstrap.consensus.pbft.network_identity.chain_id;
    let key = SigningKey::from_slice(&secret)?;
    let price = selected.transaction_min_gas_price().max(1);
    let to = receiver
        .as_ref()
        .map_or(&[][..], |address| address.as_bytes());
    let mut unsigned = RlpStream::new_list(9);
    unsigned
        .append(&nonce)
        .append(&price)
        .append(&gas)
        .append(&to)
        .append(&value)
        .append(&input)
        .append(&chain_id)
        .append(&0_u8)
        .append(&0_u8);
    let mut digest = [0; 32];
    let mut hash = Keccak::v256();
    hash.update(&unsigned.out());
    hash.finalize(&mut digest);
    let (signature, recovery) = key.sign_prehash_recoverable(&digest)?;
    let signature = signature.to_bytes();
    let mut signed = RlpStream::new_list(9);
    signed
        .append(&nonce)
        .append(&price)
        .append(&gas)
        .append(&to)
        .append(&value)
        .append(&input)
        .append(
            &(chain_id
                .checked_mul(2)
                .and_then(|v| v.checked_add(35 + u64::from(recovery.to_byte())))
                .context("PRODUCTION_FIXTURE_CHAIN_ID_OVERFLOW")?),
        )
        .append(&U256::from_big_endian(&signature[..32]))
        .append(&U256::from_big_endian(&signature[32..]));
    Ok(PublicTransactionSubmissionRequest {
        transaction_rlp: signed.out().to_vec(),
        expected_chain_id: chain_id,
        maximum_gas_limit: selected.transaction_max_gas(),
        minimum_gas_price: selected.transaction_min_gas_price().into(),
        last_block_number: 0,
        cornus_active: bootstrap.consensus.pbft.cornus_activation_period == 0,
    })
}
