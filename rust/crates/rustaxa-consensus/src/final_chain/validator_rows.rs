//! Validates and writes authenticated native validator rows and stored metadata.

use super::*;

/// None denotes the unchanged old CF1 compatibility scope, never inferred shape.
pub(super) fn owned_genesis_initialization(
    header: bool,
    head: bool,
    snapshot: bool,
) -> Result<bool> {
    anyhow::ensure!(header || !snapshot, "FINAL_CHAIN_GENESIS_SNAPSHOT_ORPHAN");
    Ok(!header && !head && !snapshot)
}

pub(super) fn checked_validator_row_shape(
    snapshot: &DposSnapshot,
    validator: [u8; 20],
) -> Result<Option<ValidatorRowShape>> {
    match &snapshot.validator_row_authority {
        ValidatorRowAuthority::CompatibilityOnly => Ok(None),
        ValidatorRowAuthority::Complete(rows) => rows
            .get(&validator)
            .copied()
            .map(Some)
            .ok_or_else(|| anyhow::anyhow!("DPoS validator row provenance missing")),
    }
}

pub(super) fn validate_validator_row_authority(snapshot: &DposSnapshot) -> Result<()> {
    if let ValidatorRowAuthority::Complete(rows) = &snapshot.validator_row_authority {
        anyhow::ensure!(
            rows.keys().eq(snapshot.total_stakes.keys()),
            "DPoS validator row provenance coverage"
        );
        for (validator, shape) in rows {
            if *shape == ValidatorRowShape::LegacyV1 {
                anyhow::ensure!(
                    !snapshot
                        .retained_undelegation_counts
                        .contains_key(validator),
                    "DPoS legacy row has counter override"
                );
            }
        }
    }
    Ok(())
}

/// Records exactly one Go Create/ModifyValidator metadata write. A successful
/// operation that writes only rewards or omits ModifyValidator must not call it.
/// The transient loaded count is passed explicitly; Legacy never publishes an
/// interim retained override, including zero.
pub(super) fn record_validator_metadata_write(
    snapshot: &mut DposSnapshot,
    validator: [u8; 20],
    extended: bool,
    transient_count: u16,
) -> Result<()> {
    anyhow::ensure!(
        snapshot.total_stakes.contains_key(&validator),
        "DPoS validator write without validator"
    );
    if let ValidatorRowAuthority::Complete(rows) = &mut snapshot.validator_row_authority {
        let shape = rows
            .get_mut(&validator)
            .ok_or_else(|| anyhow::anyhow!("DPoS modify missing validator row provenance"))?;
        *shape = if extended {
            ValidatorRowShape::Extended
        } else {
            ValidatorRowShape::LegacyV1
        };
        if extended {
            record_persisted_undelegations_count(snapshot, validator, transient_count);
        } else {
            snapshot.retained_undelegation_counts.remove(&validator);
        }
    }
    Ok(())
}

pub(super) fn record_owned_validator_creation(
    snapshot: &mut DposSnapshot,
    validator: [u8; 20],
    extended: bool,
) -> Result<()> {
    if let ValidatorRowAuthority::Complete(rows) = &mut snapshot.validator_row_authority {
        anyhow::ensure!(
            !rows.contains_key(&validator),
            "DPoS creation existing row provenance"
        );
        rows.insert(
            validator,
            if extended {
                ValidatorRowShape::Extended
            } else {
                ValidatorRowShape::LegacyV1
            },
        );
    }
    record_validator_metadata_write(snapshot, validator, extended, 0)
}

pub(super) fn encode_persisted_validator_row(
    snapshot: &DposSnapshot,
    validator: [u8; 20],
    compatibility_extended: bool,
) -> Result<Vec<u8>> {
    let metadata = snapshot
        .validator_metadata
        .get(&validator)
        .ok_or_else(|| anyhow::anyhow!("DPoS validator metadata missing"))?;
    let stake = snapshot
        .total_stakes
        .get(&validator)
        .ok_or_else(|| anyhow::anyhow!("DPoS validator stake missing"))?
        .as_u256();
    let head = snapshot
        .reward_reference_graph
        .read_validator_head(&validator)?;
    let mut legacy = rlp::RlpStream::new_list(4);
    legacy
        .append(&stake)
        .append(&metadata.commission)
        .append(&metadata.last_commission_change)
        .append(&head);
    let legacy = legacy.out();
    let extended = match checked_validator_row_shape(snapshot, validator)? {
        Some(ValidatorRowShape::LegacyV1) => false,
        Some(ValidatorRowShape::Extended) => true,
        None => compatibility_extended,
    };
    if !extended {
        return Ok(legacy.to_vec());
    }
    let mut row = rlp::RlpStream::new_list(2);
    row.append_raw(&legacy, 1)
        .append(&checked_dpos_undelegations_count_for_validator(
            snapshot, validator,
        )?);
    Ok(row.out().to_vec())
}

/// Pure staging step for the private root/catalog-authenticated ingress. This
/// function cannot publish authority; synthetic_fixture obtains all rows from
/// one verified root and checks complete catalog/metadata before storing its
/// returned snapshot. Normal execution has no external Complete-map setter.
#[cfg(any(test, feature = "synthetic-fixtures"))]
pub(super) fn stage_validator_rows_from_authenticated_catalog(
    snapshot: &DposSnapshot,
    raw: &AuthenticatedNativeRawCatalog,
    compatibility_extended: bool,
) -> Result<DposSnapshot> {
    validate_validator_row_authority(snapshot)?;
    validate_retained_undelegation_counts(snapshot)?;
    validate_dpos_principal_ledger(snapshot)?;
    let mut staged = snapshot.clone();
    let mut shapes = BTreeMap::new();
    let mut counts = BTreeMap::new();
    for validator in snapshot.total_stakes.keys() {
        let key = (
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[0, 0], validator]),
        );
        let bytes = raw
            .get(&key)
            .and_then(Option::as_deref)
            .ok_or_else(|| anyhow::anyhow!("DPoS authenticated validator row absent"))?;
        let row = Rlp::new(bytes);
        anyhow::ensure!(
            row.is_list() && row.payload_info()?.total() == bytes.len(),
            "DPoS authenticated validator row RLP"
        );
        let shape = match row.item_count()? {
            4 => ValidatorRowShape::LegacyV1,
            2 => ValidatorRowShape::Extended,
            _ => anyhow::bail!("DPoS authenticated validator shape"),
        };
        let facts = native_session::semantic_port::decode_validator_facts(bytes, true)
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        let metadata = snapshot
            .validator_metadata
            .get(validator)
            .ok_or_else(|| anyhow::anyhow!("DPoS validator metadata absent"))?;
        anyhow::ensure!(
            (facts.0, facts.1, facts.2, facts.3)
                == (
                    snapshot.total_stakes[validator].as_u256(),
                    metadata.commission,
                    metadata.last_commission_change,
                    snapshot
                        .reward_reference_graph
                        .read_validator_head(validator)?
                ),
            "DPoS authenticated validator facts mismatch"
        );
        if let Some(established) = checked_validator_row_shape(snapshot, *validator)? {
            anyhow::ensure!(
                established == shape
                    && checked_dpos_undelegations_count_for_validator(snapshot, *validator)?
                        == facts.4,
                "DPoS authenticated validator provenance conflict"
            );
        }
        if let Some(count) = snapshot.retained_undelegation_counts.get(validator) {
            anyhow::ensure!(
                shape == ValidatorRowShape::Extended && count.0 == facts.4,
                "DPoS authenticated retained counter conflict"
            );
        }
        shapes.insert(*validator, shape);
        counts.insert(*validator, facts.4);
    }
    staged.validator_row_authority = ValidatorRowAuthority::Complete(shapes);
    for (validator, count) in counts {
        if checked_validator_row_shape(&staged, validator)? == Some(ValidatorRowShape::Extended) {
            record_persisted_undelegations_count(&mut staged, validator, count);
        }
    }
    validate_retained_undelegation_counts(&staged)?;
    validate_validator_row_authority(&staged)?;
    validate_dpos_principal_ledger(&staged)?;
    let canonical = canonical_concrete_precompile_storage(&staged, compatibility_extended)?;
    for (key, values) in canonical {
        let actual = raw.get(&key).and_then(Option::as_ref);
        let absent_empty_jail = key.0 == SLASHING_CONTRACT_ADDRESS
            && key.1 == {
                let mut k = [0; 32];
                k[31] = 2;
                k
            }
            && staged.slashing_jailed_validators.is_empty()
            && values.contains(&vec![0xc0])
            && actual.is_none();
        anyhow::ensure!(
            actual.map_or_else(
                || values.iter().any(Vec::is_empty) || absent_empty_jail,
                |value| values.contains(value)
            ),
            "DPoS complete authenticated native catalog mismatch"
        );
    }
    Ok(staged)
}
