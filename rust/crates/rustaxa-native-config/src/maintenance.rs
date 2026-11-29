//! Check maintenance modes before changing files. Apply explicit removals to the selected data directory.

use crate::arguments::{assign, single_value};
use crate::node_settings::NodePaths;
use anyhow::{Context, Result, ensure};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

#[derive(Default)]
pub(super) struct Maintenance {
    destroy_db: bool,
    rebuild_network: bool,
    rebuild_db: bool,
    migrate_only: bool,
    migrate_receipts: bool,
    rebuild_period: Option<u64>,
    revert_period: Option<u64>,
}

impl Maintenance {
    pub(super) fn parse_option(&mut self, flag: &str, values: &[&str]) -> Result<bool> {
        let switch = match flag {
            "--destroy-db" => &mut self.destroy_db,
            "--rebuild-network" => &mut self.rebuild_network,
            "--rebuild-db" => &mut self.rebuild_db,
            "--migrate-only" => &mut self.migrate_only,
            "--migrate-receipts-by-period" => &mut self.migrate_receipts,
            "--rebuild-db-period" | "--revert-to-period" => {
                let period = single_value(flag, values)?
                    .parse::<u64>()
                    .with_context(|| format!("{flag} requires an unsigned period"))?;
                let target = if flag == "--revert-to-period" {
                    &mut self.revert_period
                } else {
                    &mut self.rebuild_period
                };
                assign(target, period, flag)?;
                return Ok(true);
            }
            _ => return Ok(false),
        };
        ensure!(values.is_empty() && !*switch, "invalid {flag}");
        *switch = true;
        Ok(true)
    }

    /// The existing-store owner supports normal startup only. A config command
    /// does not open the owner or execute a rebuild, revert, or migration.
    pub(super) fn validate(&self, config_only: bool) -> Result<()> {
        let incompatible = self.rebuild_db
            || self.migrate_only
            || self.migrate_receipts
            || self.rebuild_period.unwrap_or_default() > 0
            || self.revert_period.unwrap_or_default() > 0;
        ensure!(
            config_only || !incompatible,
            "PRODUCTION_EXISTING_STATE_REQUIRED"
        );
        Ok(())
    }

    /// Remove only requested children after successful configuration validation.
    pub(super) fn apply(&self, paths: &NodePaths) -> Result<()> {
        if self.destroy_db {
            remove(&paths.storage())?;
        }
        if self.rebuild_network {
            remove(&paths.data.join("net"))?;
        }
        Ok(())
    }
}

fn remove(path: &Path) -> Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot inspect {}", path.display()));
        }
    };
    // Unlink a symlink itself, including one that points to a directory.
    if metadata.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
    .with_context(|| format!("cannot remove {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arguments::StartArgs;
    use std::os::unix::fs::symlink;

    #[test]
    fn explicit_removal_unlinks_a_root_symlink_and_accepts_missing_targets() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let other = temp.path().join("other");
        fs::create_dir(&data).unwrap();
        fs::create_dir(&other).unwrap();
        fs::write(other.join("sentinel"), b"keep").unwrap();
        symlink(&other, data.join("db")).unwrap();
        fs::write(data.join("net"), b"peers").unwrap();
        let flags =
            StartArgs::parse_words(["--destroy-db", "--rebuild-network"].into_iter()).unwrap();
        let paths = NodePaths::select(&flags, &data).unwrap();
        flags.maintenance.apply(&paths).unwrap();
        flags.maintenance.apply(&paths).unwrap();
        assert!(fs::symlink_metadata(data.join("db")).is_err());
        assert!(!data.join("net").exists());
        assert_eq!(fs::read(other.join("sentinel")).unwrap(), b"keep");
    }

    #[test]
    fn only_nonzero_periods_request_rebuild_or_revert() {
        for option in ["--revert-to-period", "--rebuild-db-period"] {
            let flags = StartArgs::parse_words([option, "0"].into_iter()).unwrap();
            assert!(flags.maintenance.validate(false).is_ok());
            let flags = StartArgs::parse_words([option, "1"].into_iter()).unwrap();
            assert!(flags.maintenance.validate(false).is_err());
            assert!(flags.maintenance.validate(true).is_ok());
            assert!(StartArgs::parse_words([option, "-1"].into_iter()).is_err());
        }
    }
}
