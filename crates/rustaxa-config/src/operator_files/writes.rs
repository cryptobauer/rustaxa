//! Stage complete documents beside their destinations before publishing any change.

use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata, TryLockError};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

pub(super) struct InputFile {
    selected_path: PathBuf,
    path: PathBuf,
    metadata: Option<Metadata>,
    pub bytes: Option<Zeroizing<Vec<u8>>>,
}

impl InputFile {
    pub(super) fn read(path: &Path) -> Result<Self> {
        let selected_path = std::path::absolute(path)?;
        let path = resolved_path(&selected_path)?;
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
            selected_path,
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
    match fs::canonicalize(path) {
        Ok(existing) => Ok(existing),
        Err(err) if err.kind() == ErrorKind::NotFound && metadata(path)?.is_none() => {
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
        mut input: InputFile,
        update: Option<Zeroizing<Vec<u8>>>,
    ) -> Result<()> {
        for (other, _) in &self.files {
            let same_inode = input
                .metadata
                .as_ref()
                .zip(other.metadata.as_ref())
                .is_some_and(|(a, b)| a.dev() == b.dev() && a.ino() == b.ino());
            ensure!(
                !input.path.starts_with(&other.path)
                    && !other.path.starts_with(&input.path)
                    && !same_inode,
                "operator file paths overlap at {}",
                input.path.display()
            );
        }
        if update.is_none() {
            input.bytes = None;
        }
        self.files.push((input, update));
        Ok(())
    }

    /// Lock distinct parent directories, recheck all inputs, and
    /// stage replacements before the first rename. Restore prior files if a rename fails.
    pub(crate) fn commit(self) -> Result<()> {
        let dirty = self.files.iter().any(|(_, update)| update.is_some());
        let locks = if dirty {
            let mut parents = BTreeSet::new();
            for (input, _) in &self.files {
                parents.insert(
                    input
                        .path
                        .parent()
                        .context("missing operator file parent")?,
                );
            }
            lock_directories(parents)?
        } else {
            Vec::new()
        };
        let mut staged = Vec::new();
        for (input, update) in self.files {
            let current = metadata(&input.path)?;
            ensure!(
                resolved_path(&input.selected_path)? == input.path
                    && current.as_ref().map(stamp) == input.metadata.as_ref().map(stamp),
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
        publication.map_err(|error| rollback(published, error))
    }
}

/// Order locks by filesystem identity so mount aliases agree. Older writers
/// acquire locks by path. Release all held locks before waiting for one of theirs.
fn lock_directories(parents: BTreeSet<&Path>) -> Result<Vec<File>> {
    let mut distinct = BTreeMap::new();
    for parent in parents {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
        let directory = File::open(parent)?;
        let info = directory.metadata()?;
        distinct
            .entry((info.dev(), info.ino()))
            .or_insert((directory, parent));
    }
    let directories: Vec<_> = distinct.into_values().collect();
    while let Some(index) = try_lock_directories(&directories)? {
        let (directory, parent) = &directories[index];
        directory
            .lock()
            .with_context(|| format!("cannot lock {}", parent.display()))?;
        directory.unlock()?;
    }
    Ok(directories.into_iter().map(|(file, _)| file).collect())
}

/// Return the first busy directory and release the locks obtained in this pass.
fn try_lock_directories(directories: &[(File, &Path)]) -> Result<Option<usize>> {
    for (index, (directory, parent)) in directories.iter().enumerate() {
        match directory.try_lock() {
            Ok(()) => (),
            Err(TryLockError::WouldBlock) => {
                for (held, _) in &directories[..index] {
                    held.unlock()?;
                }
                return Ok(Some(index));
            }
            Err(TryLockError::Error(error)) => {
                return Err(error).with_context(|| format!("cannot lock {}", parent.display()));
            }
        }
    }
    Ok(None)
}

/// Attempt each restoration even if an earlier one fails. Keep the publication
/// error and each restoration error for the caller.
fn rollback(
    published: Vec<(PathBuf, Option<NamedTempFile>)>,
    mut error: anyhow::Error,
) -> anyhow::Error {
    for (path, original) in published.into_iter().rev() {
        if let Err(restore_error) = restore(&path, original) {
            error = error.context(format!("{restore_error:#}"));
        }
    }
    error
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
    fn an_output_cannot_be_another_outputs_parent() {
        let directory = tempfile::tempdir().unwrap();
        let parent = directory.path().join("wallet");
        let child = parent.join("genesis");
        for paths in [[&parent, &child], [&child, &parent]] {
            let mut updates = PendingWrites::default();
            updates
                .add(InputFile::read(paths[0]).unwrap(), None)
                .unwrap();
            assert!(
                updates
                    .add(InputFile::read(paths[1]).unwrap(), None)
                    .is_err()
            );
            assert!(!parent.exists());
        }
    }

    #[test]
    fn commit_rechecks_the_selected_symlink() {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        let link = directory.path().join("selected");
        fs::write(&first, b"first").unwrap();
        fs::write(&second, b"second").unwrap();
        std::os::unix::fs::symlink(&first, &link).unwrap();
        let mut updates = PendingWrites::default();
        updates
            .add(
                InputFile::read(&link).unwrap(),
                Some(Zeroizing::new(vec![1])),
            )
            .unwrap();
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&second, &link).unwrap();
        assert!(updates.commit().is_err());
        assert_eq!(fs::read(first).unwrap(), b"first");
        assert_eq!(fs::read(link).unwrap(), b"second");
    }

    #[test]
    fn a_writer_releases_earlier_locks_before_waiting() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let pending = [
            (File::open(first.path()).unwrap(), first.path()),
            (File::open(second.path()).unwrap(), second.path()),
        ];
        let other_second = File::open(second.path()).unwrap();
        other_second.lock().unwrap();
        assert_eq!(try_lock_directories(&pending).unwrap(), Some(1));
        let other_first = File::open(first.path()).unwrap();
        other_first.try_lock().unwrap();
        drop((other_first, other_second));
        assert_eq!(try_lock_directories(&pending).unwrap(), None);
    }

    #[test]
    fn rollback_restores_other_destinations_after_a_restore_error() {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        fs::write(&first, b"new output").unwrap();
        fs::create_dir(&second).unwrap();
        let error = rollback(
            vec![(first.clone(), None), (second, None)],
            anyhow::anyhow!("publication failed"),
        );
        assert!(!first.exists());
        let message = format!("{error:#}");
        assert!(message.contains("cannot remove incomplete output"));
        assert!(message.contains("publication failed"));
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
