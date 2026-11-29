//! Load ordered wallets with separate public and private inputs.

use crate::SigningIdentity;
use anyhow::{Context, Result, anyhow, ensure};
use k256::ecdsa::SigningKey;
use rustaxa_types::keccak256;
use rustaxa_vdf::vrf::validated_public_key_from_secret;
use serde::Deserialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

pub(super) struct Wallet {
    pub identity: SigningIdentity,
    pub node_secret: Zeroizing<[u8; 32]>,
    pub vrf_secret: Zeroizing<[u8; 64]>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct WalletOverrides<'a> {
    pub node: Option<&'a str>,
    pub vrf: Option<&'a str>,
}

#[derive(Deserialize)]
struct WalletFile<'a> {
    node_secret: &'a str,
    vrf_secret: &'a str,
    node_public: Option<&'a str>,
    node_address: Option<&'a str>,
    vrf_public: Option<&'a str>,
}

impl Wallet {
    pub(super) fn load_ordered(paths: &[PathBuf], keys: WalletOverrides<'_>) -> Result<Vec<Self>> {
        let mut node_public_keys = HashSet::with_capacity(paths.len());
        let mut vrf_public_keys = HashSet::with_capacity(paths.len());
        paths
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let overrides = if index == 0 {
                    keys
                } else {
                    WalletOverrides::default()
                };
                let wallet = Self::load(path, index as u64, overrides)?;
                ensure!(
                    node_public_keys.insert(wallet.identity.node_public_key),
                    "duplicate node key at wallet {index}"
                );
                ensure!(
                    vrf_public_keys.insert(wallet.identity.vrf_public_key),
                    "duplicate VRF key at wallet {index}"
                );
                Ok(wallet)
            })
            .collect()
    }

    fn load(path: &Path, index: u64, overrides: WalletOverrides<'_>) -> Result<Self> {
        let input = Zeroizing::new(
            fs::read(path).with_context(|| format!("cannot read wallet at {}", path.display()))?,
        );
        Self::parse(&input, index, overrides)
            .with_context(|| format!("invalid wallet {index} at {}", path.display()))
    }

    fn parse(input: &[u8], wallet_index: u64, overrides: WalletOverrides<'_>) -> Result<Self> {
        let fields: WalletFile<'_> = serde_json::from_slice(input).map_err(|error| {
            anyhow!(
                "invalid wallet JSON at line {}, column {}",
                error.line(),
                error.column()
            )
        })?;
        let mut node_secret = Zeroizing::new([0; 32]);
        read_hex(
            overrides.node.unwrap_or(fields.node_secret),
            node_secret.as_mut(),
            "node_secret",
        )?;
        let signing_key = SigningKey::from_slice(node_secret.as_slice())
            .map_err(|_| anyhow!("invalid node_secret"))?;
        let encoded = signing_key.verifying_key().to_encoded_point(false);
        let node_public_key: [u8; 64] = encoded.as_bytes()[1..].try_into()?;
        let address: [u8; 20] = keccak256(&node_public_key).0[12..].try_into()?;

        let mut vrf_secret = Zeroizing::new([0; 64]);
        read_hex(
            overrides.vrf.unwrap_or(fields.vrf_secret),
            vrf_secret.as_mut(),
            "vrf_secret",
        )?;
        let vrf_public_key = validated_public_key_from_secret(vrf_secret.as_slice())?;
        if overrides.node.is_none() {
            verify_public(fields.node_public, &node_public_key, "node_public")?;
            verify_public(fields.node_address, &address, "node_address")?;
        }
        if overrides.vrf.is_none() {
            verify_public(fields.vrf_public, &vrf_public_key, "vrf_public")?;
        }
        Ok(Self {
            identity: SigningIdentity {
                wallet_index,
                address,
                node_public_key,
                vrf_public_key,
            },
            node_secret,
            vrf_secret,
        })
    }
}

fn read_hex(word: &str, output: &mut [u8], field: &str) -> Result<()> {
    hex::decode_to_slice(word.strip_prefix("0x").unwrap_or(word), output)
        .map_err(|_| anyhow!("invalid {field}, expected {} bytes", output.len()))
}

fn verify_public<const N: usize>(
    supplied: Option<&str>,
    expected: &[u8; N],
    field: &str,
) -> Result<()> {
    if let Some(supplied) = supplied {
        let mut actual = [0; N];
        read_hex(supplied, &mut actual, field)?;
        ensure!(
            &actual == expected,
            "{field} does not match derived identity"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;
