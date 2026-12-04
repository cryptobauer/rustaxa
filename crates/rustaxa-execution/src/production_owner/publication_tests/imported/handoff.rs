//! Reproduce the private metadata left behind by an external canonical writer.
use super::*;
use rocksdb::{DB, Options};

const PRIMARY_HINTS: &[(Column, &[u8])] = &[
    (Column::FinalChainMeta, b"rustaxa:concrete_state_pairing:v1"),
    (
        Column::Status,
        b"rustaxa/production-owner-historical-schedule/v1",
    ),
    (Column::Status, &[StatusField::FinalChainRootPolicy as u8]),
    (
        Column::DefaultColumn,
        b"rustaxa.finalized_reward_vote_cursor.v1",
    ),
];

const CONCRETE_HINTS: &[&[u8]] = &[
    b"rustaxa_concrete_state_provenance_v1",
    b"rustaxa_concrete_storage_catalog_v1",
    b"rustaxa_taraxa_import_anchor_v1",
    b"rustaxa_taraxa_import_storage_catalog_v1",
];

fn state_db(root: &Path) -> Result<DB> {
    let options = Options::default();
    let path = root.join("state_db");
    let names = DB::list_cf(&options, &path)?;
    Ok(DB::open_cf(&options, path, names)?)
}

pub(super) fn verify_native_schema(root: &Path, expected_config: &[u8]) -> Result<()> {
    let names = DB::list_cf(&Options::default(), root.join("db"))?;
    assert!(
        !names
            .iter()
            .any(|name| name == Column::FinalizedRewardVoteCursor.name())
    );
    let db = state_db(root)?;
    let config = db
        .cf_handle("8")
        .context("Missing DPoS configuration family")?;
    assert_eq!(db.get_cf(&config, [])?.as_deref(), Some(expected_config));
    Ok(())
}

#[derive(Default)]
pub(super) struct Hints {
    primary: Vec<Option<Vec<u8>>>,
    concrete: Vec<Option<Vec<u8>>>,
}

impl Hints {
    pub(super) fn read(root: &Path) -> Result<Self> {
        let primary = Storage::open_read_only(Config::new(root.into()))?;
        let concrete = state_db(root)?;
        Ok(Self {
            primary: PRIMARY_HINTS
                .iter()
                .map(|(col, key)| primary.get_raw(*col, key))
                .collect::<Result<_>>()?,
            concrete: CONCRETE_HINTS
                .iter()
                .map(|key| concrete.get(key))
                .collect::<Result<_, _>>()?,
        })
    }

    pub(super) fn write(&self, root: &Path, height: u64) -> Result<()> {
        let primary = Storage::open_existing(Config::new(root.into()))?;
        let mut batch = primary.create_write_batch();
        for (idx, (col, key)) in PRIMARY_HINTS.iter().enumerate() {
            match self.primary.get(idx).and_then(Option::as_deref) {
                Some(value) => primary.batch_put_raw(&mut batch, *col, key, value)?,
                None => primary.batch_delete_raw(&mut batch, *col, key)?,
            }
        }
        // These full snapshots are optional. An external writer creates none.
        let start = if self.primary.is_empty() { 0 } else { height };
        for period in start..=height {
            for prefix in [
                b"rustaxa:account_snapshot:".as_slice(),
                b"rustaxa:dpos_snapshot:",
            ] {
                primary.batch_delete_raw(
                    &mut batch,
                    Column::FinalChainMeta,
                    &[prefix, &period.to_le_bytes()].concat(),
                )?;
            }
        }
        primary.commit_write_batch_with_sync(batch, true)?;
        let concrete = state_db(root)?;
        let mut batch = rocksdb::WriteBatch::default();
        for (idx, key) in CONCRETE_HINTS.iter().enumerate() {
            match self.concrete.get(idx).and_then(Option::as_deref) {
                Some(value) => batch.put(key, value),
                None => batch.delete(key),
            }
        }
        concrete.write(batch)?;
        Ok(())
    }
}

#[test]
#[ignore = "requires a stopped copy of the devnet fixture advanced by upstream and its last RPC block"]
fn commit_after_upstream_returns_the_devnet_fixture() -> Result<()> {
    let root = std::path::PathBuf::from(
        std::env::var_os("RUSTAXA_HANDOFF_RETURN").context("Missing return path")?,
    );
    let block = std::env::var_os("RUSTAXA_HANDOFF_UPSTREAM_BLOCK")
        .context("Missing upstream RPC block path")?;
    let rpc: serde_json::Value = serde_json::from_slice(&std::fs::read(block)?)?;
    let expected = &rpc["result"];
    let field = |name: &str| -> Result<&str> {
        expected[name]
            .as_str()
            .and_then(|value| value.strip_prefix("0x"))
            .context("Invalid upstream block field")
    };
    let period = u64::from_str_radix(field("number")?, 16)?;
    ensure!(period > 3, "Upstream must advance the exported fixture");
    let (selected, vrf) = funded_fixture(&root)?;
    let selected = Arc::new(selected);
    let owner = open(&selected, &vrf)?;
    let query = owner.query_client();
    assert_eq!(query.final_chain_last_block_number()?, period);
    let parent = query.final_chain_block_by_number(period)?;
    assert_eq!(hex::encode(parent.hash), field("hash")?);
    assert_eq!(hex::encode(parent.state_root), field("stateRoot")?);
    drop(query);
    let deposit = U256::from_big_endian(
        &selected
            .bootstrap()
            .final_chain_genesis_dpos_config
            .minimum_deposit,
    );
    let (next, tx) = publish_delegation(&owner, &selected, vrf, deposit)?;
    drop(owner);
    let owner = open(&selected, &vrf)?;
    let query = owner.query_client();
    assert_eq!(next.period.as_u64(), period + 1);
    assert_eq!(query.final_chain_last_block_number()?, next.period.as_u64());
    let header = query.final_chain_block_by_number(next.period.as_u64())?;
    assert_eq!(header.state_root, next.state_root);
    let receipt = query.transaction_receipt_by_hash(tx)?;
    assert!(receipt.found && receipt.block_number == next.period.as_u64());
    assert_eq!(rlp::Rlp::new(&receipt.receipt_rlp).val_at::<u8>(0)?, 1);
    eprintln!(
        "Reopened Rustaxa period {} at {} after upstream period {} at {}",
        next.period.as_u64(),
        hex::encode(next.state_root),
        period,
        hex::encode(parent.state_root)
    );
    Ok(())
}
