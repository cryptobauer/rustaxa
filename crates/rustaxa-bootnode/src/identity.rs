//! Load an operator-selected wallet or create a private default node key.

use std::{
    env,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
};

use anyhow::{Context, Result, anyhow, ensure};
use secp256k1::SecretKey;
use serde::Deserialize;
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

/// Loads a wallet without modifying it. With no wallet, uses a private
/// key file in the operator's home directory and creates it if necessary.
pub(super) fn load(wallet: Option<&Path>) -> Result<SecretKey> {
    if let Some(path) = wallet {
        return load_wallet(path).with_context(|| format!("load wallet {}", path.display()));
    }
    let home = env::home_dir().context("cannot find the home directory")?;
    ensure!(
        home.is_absolute(),
        "home directory must be an absolute path"
    );
    let directory = home.join(".taraxa");
    let path = directory.join("taraxa-bootnode.key");
    load_or_create(&directory, &path)
        .with_context(|| format!("load bootnode key {}", path.display()))
}

/// Reads only the node key field. Errors identify the invalid field and omit
/// wallet contents.
fn load_wallet(path: &Path) -> Result<SecretKey> {
    #[derive(Deserialize)]
    struct Wallet {
        node_secret: String,
    }

    let input = Zeroizing::new(fs::read(path)?);
    let wallet: Wallet = serde_json::from_slice(&input).map_err(|error| {
        anyhow!(
            "expected JSON with a node_secret string at line {}, column {}",
            error.line(),
            error.column()
        )
    })?;
    let mut bytes = Zeroizing::new([0; 32]);
    let input = Zeroizing::new(wallet.node_secret);
    let hex = input.strip_prefix("0x").unwrap_or(&input);
    hex::decode_to_slice(hex, bytes.as_mut())
        .map_err(|_| anyhow!("node_secret must contain 32 hex bytes"))?;
    SecretKey::from_byte_array(&bytes).context("node_secret is not a valid secp256k1 key")
}

/// Publishes only a fully written key. If another process publishes a key
/// first, both processes use the same published key.
fn load_or_create(directory: &Path, path: &Path) -> Result<SecretKey> {
    match load_default(path) {
        Ok(key) => {
            File::open(directory)?.sync_all()?;
            return Ok(key);
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let mut bytes = Zeroizing::new([0; 32]);
    let secret = loop {
        getrandom::fill(bytes.as_mut())
            .map_err(|error| anyhow!("read OS random source: {error}"))?;
        if let Ok(secret) = SecretKey::from_byte_array(&bytes) {
            break secret;
        }
    };
    let mut file = NamedTempFile::new_in(directory)?;
    file.write_all(bytes.as_ref())?;
    file.as_file().sync_all()?;
    let secret = match file.persist_noclobber(path) {
        Ok(_) => secret,
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => load_default(path)?,
        Err(error) => return Err(error.error.into()),
    };
    File::open(directory)?.sync_all()?;
    Ok(secret)
}

/// Reads an existing private, regular key file. Invalid files must be fixed
/// by the operator so startup cannot silently change the node identity.
fn load_default(path: &Path) -> io::Result<SecretKey> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    // geteuid gets the owner ID that applies to files created by this process.
    let owner = unsafe { libc::geteuid() };
    if !metadata.is_file()
        || metadata.uid() != owner
        || metadata.mode() & 0o077 != 0
        || metadata.len() != 32
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a private 32-byte key file owned by the current user",
        ));
    }
    let mut bytes = Zeroizing::new([0; 32]);
    file.read_exact(bytes.as_mut())?;
    SecretKey::from_byte_array(&bytes).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::{load_default, load_or_create, load_wallet};
    use std::{fs, sync::Barrier, thread};

    #[test]
    fn invalid_wallet_hex_omits_the_offending_character() {
        let home = tempfile::tempdir().unwrap();
        let wallet = home.path().join("wallet.json");
        let secret = format!("{}!", "a".repeat(63));
        fs::write(
            &wallet,
            serde_json::json!({"node_secret": secret}).to_string(),
        )
        .unwrap();
        let error = load_wallet(&wallet).unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            "node_secret must contain 32 hex bytes"
        );
    }

    #[test]
    fn simultaneous_first_starts_use_one_private_key() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path().join(".taraxa");
        let path = directory.join("taraxa-bootnode.key");
        let start = Barrier::new(2);
        thread::scope(|scope| {
            let load = || {
                start.wait();
                load_or_create(&directory, &path).unwrap()
            };
            let first = scope.spawn(load);
            let second = scope.spawn(load);
            let key = first.join().unwrap();
            assert_eq!(key, second.join().unwrap());
            assert_eq!(key, load_default(&path).unwrap());
        });
    }
}
