//! Stage complete documents beside their destinations before publishing any change.

use anyhow::{Context, Result, ensure};
use std::collections::BTreeSet;
use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

pub(super) struct InputFile {
    path: PathBuf,
    metadata: Option<Metadata>,
    pub bytes: Option<Zeroizing<Vec<u8>>>,
}

impl InputFile {
    pub(super) fn read(path: &Path) -> Result<Self> {
        let path = resolved_path(path)?;
        let metadata = metadata(&path)?;
        let bytes = if let Some(info) = &metadata {
            ensure!(
                info.is_file(),
                "expected an operator file at {}",
                path.display()
            );
            let mut file = File::open(&path)
                .with_context(|| format!("cannot read operator file at {}", path.display()))?;
            let length =
                usize::try_from(info.len()).context("operator file exceeds address space")?;
            let mut bytes = Zeroizing::new(Vec::new());
            bytes
                .try_reserve_exact(length)
                .context("operator file exceeds available memory")?;
            bytes.resize(length, 0);
            file.read_exact(&mut bytes)?;
            ensure!(
                stamp(info) == stamp(&file.metadata()?),
                "operator file changed at {}",
                path.display()
            );
            Some(bytes)
        } else {
            None
        };
        Ok(Self {
            path,
            metadata,
            bytes,
        })
    }

    pub(super) fn modified(&self) -> SystemTime {
        self.metadata
            .as_ref()
            .and_then(|info| info.modified().ok())
            .unwrap_or(SystemTime::UNIX_EPOCH)
    }
}

fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(info) => Ok(Some(info)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => {
            Err(err).with_context(|| format!("cannot inspect operator file at {}", path.display()))
        }
    }
}

// Resolve existing symlinks and preserve a missing final path for generation.
fn resolved_path(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    match fs::canonicalize(&path) {
        Ok(existing) => Ok(existing),
        Err(err) if err.kind() == ErrorKind::NotFound && metadata(&path)?.is_none() => {
            let name = path.file_name().context("invalid operator file path")?;
            let parent = path
                .parent()
                .context("operator file requires a parent directory")?;
            Ok(resolved_path(parent)?.join(name))
        }
        Err(err) => {
            Err(err).with_context(|| format!("cannot resolve operator file at {}", path.display()))
        }
    }
}

fn stamp(info: &Metadata) -> (u64, u64, i64, i64) {
    (info.dev(), info.ino(), info.ctime(), info.ctime_nsec())
}

#[derive(Default)]
pub(crate) struct PendingWrites {
    files: Vec<(InputFile, Option<Zeroizing<Vec<u8>>>)>,
}

impl PendingWrites {
    pub(super) fn add(
        &mut self,
        input: InputFile,
        update: Option<Zeroizing<Vec<u8>>>,
    ) -> Result<()> {
        for (other, _) in &self.files {
            let same_inode = input
                .metadata
                .as_ref()
                .zip(other.metadata.as_ref())
                .is_some_and(|(a, b)| a.dev() == b.dev() && a.ino() == b.ino());
            ensure!(
                input.path != other.path && !same_inode,
                "operator file paths overlap at {}",
                input.path.display()
            );
        }
        self.files.push((input, update));
        Ok(())
    }

    /// Lock selected parent directories in path order, recheck all inputs, and
    /// stage replacements before the first rename. Restore prior files if a rename fails.
    pub(crate) fn commit(self) -> Result<()> {
        let dirty = self.files.iter().any(|(_, update)| update.is_some());
        let mut locks = Vec::new();
        if dirty {
            let mut parents = BTreeSet::new();
            for (input, _) in &self.files {
                parents.insert(
                    input
                        .path
                        .parent()
                        .context("missing operator file parent")?,
                );
            }
            for parent in parents {
                fs::create_dir_all(parent)
                    .with_context(|| format!("cannot create {}", parent.display()))?;
                let directory = File::open(parent)?;
                directory
                    .lock()
                    .with_context(|| format!("cannot lock {}", parent.display()))?;
                locks.push(directory);
            }
        }
        let mut staged = Vec::new();
        for (input, update) in self.files {
            let current = metadata(&input.path)?;
            ensure!(
                current.as_ref().map(stamp) == input.metadata.as_ref().map(stamp),
                "operator file changed at {}",
                input.path.display()
            );
            if let Some(bytes) = update {
                let next = stage(&input, &bytes)?;
                let backup = input
                    .bytes
                    .as_ref()
                    .map(|bytes| stage(&input, bytes))
                    .transpose()?;
                staged.push((input.path, next, backup));
            }
        }
        let mut published: Vec<(PathBuf, Option<NamedTempFile>)> = Vec::new();
        let publication = (|| -> Result<()> {
            for (path, next, backup) in staged {
                let result = if backup.is_some() {
                    next.persist(&path)
                } else {
                    next.persist_noclobber(&path)
                };
                result.with_context(|| {
                    format!("cannot publish operator file at {}", path.display())
                })?;
                published.push((path, backup));
            }
            for directory in &locks {
                directory.sync_all()?;
            }
            Ok(())
        })();
        if let Err(error) = publication {
            for (path, original) in published.into_iter().rev() {
                restore(&path, original)?;
            }
            return Err(error);
        }
        Ok(())
    }
}

fn restore(path: &Path, original: Option<NamedTempFile>) -> Result<()> {
    if let Some(original) = original {
        original
            .persist(path)
            .with_context(|| format!("cannot restore {}", path.display()))?;
    } else {
        fs::remove_file(path)
            .with_context(|| format!("cannot remove incomplete output {}", path.display()))?;
    }
    Ok(())
}

fn stage(input: &InputFile, bytes: &[u8]) -> Result<NamedTempFile> {
    let parent = input
        .path
        .parent()
        .context("missing operator file parent")?;
    let mut staged = NamedTempFile::new_in(parent)
        .with_context(|| format!("cannot stage operator file at {}", input.path.display()))?;
    staged.write_all(bytes)?;
    if let Some(info) = &input.metadata {
        staged.as_file().set_permissions(info.permissions())?;
    }
    staged.as_file().sync_all()?;
    Ok(staged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alias_destinations_are_rejected_before_creation_or_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path();
        std::os::unix::fs::symlink(parent, parent.join("alias")).unwrap();
        let mut updates = PendingWrites::default();
        updates
            .add(InputFile::read(&parent.join("missing/key")).unwrap(), None)
            .unwrap();
        let alias = InputFile::read(&parent.join("alias/missing/key")).unwrap();
        assert!(
            updates
                .add(alias, None)
                .unwrap_err()
                .to_string()
                .contains("overlap")
        );
        assert!(!parent.join("missing").exists());
        fs::write(parent.join("one"), b"operator input").unwrap();
        fs::hard_link(parent.join("one"), parent.join("two")).unwrap();
        let mut updates = PendingWrites::default();
        updates
            .add(InputFile::read(&parent.join("one")).unwrap(), None)
            .unwrap();
        assert!(
            updates
                .add(InputFile::read(&parent.join("two")).unwrap(), None)
                .is_err()
        );
    }

    #[test]
    fn a_concurrent_update_preserves_every_destination_and_discards_staged_files() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        let mut updates = PendingWrites::default();
        for path in [&first, &second] {
            updates
                .add(
                    InputFile::read(path).unwrap(),
                    Some(Zeroizing::new(vec![1, 2, 3])),
                )
                .unwrap();
        }
        fs::write(&second, b"concurrent edit").unwrap();
        assert!(updates.commit().is_err());
        assert!(!first.exists());
        assert_eq!(fs::read(second).unwrap(), b"concurrent edit");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}
