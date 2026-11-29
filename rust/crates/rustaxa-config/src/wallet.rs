//! Load ordered wallets with separate public and private inputs.

use crate::SigningIdentity;
use anyhow::{Result, anyhow, ensure};
use k256::ecdsa::SigningKey;
use k256::elliptic_curve::rand_core::{OsRng, RngCore};
use rustaxa_types::keccak256;
use rustaxa_vdf::vrf::{keypair_from_seed, validated_public_key_from_secret};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::collections::{BTreeMap, HashSet};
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

/// Secret and derived identity for an account wallet or the account command.
pub(super) struct NodeKey {
    pub secret: Zeroizing<[u8; 32]>,
    pub public: [u8; 64],
    pub address: [u8; 20],
}

impl NodeKey {
    /// Decode an explicit scalar or sample a valid secp256k1 scalar with the OS RNG.
    pub(super) fn select(input: Option<&str>) -> Result<Self> {
        let mut secret = Zeroizing::new([0; 32]);
        let signing_key = if let Some(key) = input {
            read_hex(key, secret.as_mut(), "node_secret")?;
            SigningKey::from_slice(secret.as_slice()).map_err(|_| anyhow!("invalid node_secret"))?
        } else {
            loop {
                random_bytes(secret.as_mut())?;
                if let Ok(key) = SigningKey::from_slice(secret.as_slice()) {
                    break key;
                }
            }
        };
        let encoded = signing_key.verifying_key().to_encoded_point(false);
        let public: [u8; 64] = encoded.as_bytes()[1..].try_into()?;
        let address = keccak256(&public).0[12..].try_into()?;
        Ok(Self {
            secret,
            public,
            address,
        })
    }
}

/// VRF signing key with its verified public half.
pub(super) struct VrfKey {
    pub secret: Zeroizing<[u8; 64]>,
    pub public: [u8; 32],
}

impl VrfKey {
    /// Validate an explicit 64-byte secret or derive a pair from a new independent seed.
    pub(super) fn select(input: Option<&str>) -> Result<Self> {
        if let Some(key) = input {
            let mut secret = Zeroizing::new([0; 64]);
            read_hex(key, secret.as_mut(), "vrf_secret")?;
            let public = validated_public_key_from_secret(secret.as_slice())?;
            Ok(Self { secret, public })
        } else {
            let mut seed = Zeroizing::new([0; 32]);
            random_bytes(seed.as_mut())?;
            let (public, secret) = keypair_from_seed(&seed)?;
            Ok(Self { secret, public })
        }
    }
}

fn random_bytes(output: &mut [u8]) -> Result<()> {
    OsRng
        .try_fill_bytes(output)
        .map_err(|_| anyhow!("cannot read OS random source"))
}

impl Wallet {
    /// Reject duplicate account or VRF identities before publishing wallets or opening stores.
    pub(super) fn validate_ordered(wallets: &[Self]) -> Result<()> {
        let mut node_public_keys = HashSet::with_capacity(wallets.len());
        let mut vrf_public_keys = HashSet::with_capacity(wallets.len());
        for (index, wallet) in wallets.iter().enumerate() {
            ensure!(
                node_public_keys.insert(wallet.identity.node_public_key),
                "duplicate node key at wallet {index}"
            );
            ensure!(
                vrf_public_keys.insert(wallet.identity.vrf_public_key),
                "duplicate VRF key at wallet {index}"
            );
        }
        Ok(())
    }

    /// Generate the missing keys independently. Supplied keys follow normal startup validation.
    pub(super) fn generate(index: u64, overrides: WalletOverrides<'_>) -> Result<Self> {
        Ok(Self::from_keys(
            index,
            NodeKey::select(overrides.node)?,
            VrfKey::select(overrides.vrf)?,
        ))
    }

    fn from_keys(index: u64, node: NodeKey, vrf: VrfKey) -> Self {
        Self {
            identity: SigningIdentity {
                wallet_index: index,
                address: node.address,
                node_public_key: node.public,
                vrf_public_key: vrf.public,
            },
            node_secret: node.secret,
            vrf_secret: vrf.secret,
        }
    }

    /// Decode existing secrets, apply explicit overrides, and verify all retained public fields.
    pub(super) fn parse(
        input: &[u8],
        wallet_index: u64,
        overrides: WalletOverrides<'_>,
    ) -> Result<Self> {
        let fields: WalletFile<'_> = serde_json::from_slice(input).map_err(|error| {
            anyhow!(
                "invalid wallet JSON at line {}, column {}",
                error.line(),
                error.column()
            )
        })?;
        let node = NodeKey::select(Some(overrides.node.unwrap_or(fields.node_secret)))?;
        let vrf = VrfKey::select(Some(overrides.vrf.unwrap_or(fields.vrf_secret)))?;
        if overrides.node.is_none() {
            verify_public(fields.node_public, &node.public, "node_public")?;
            verify_public(fields.node_address, &node.address, "node_address")?;
        }
        if overrides.vrf.is_none() {
            verify_public(fields.vrf_public, &vrf.public, "vrf_public")?;
        }
        Ok(Self::from_keys(wallet_index, node, vrf))
    }

    /// Serialize a new operator wallet with both secrets and all three public fields.
    pub(super) fn to_json(&self) -> Result<Zeroizing<Vec<u8>>> {
        self.encode(BTreeMap::new(), 0)
    }

    /// Replace the key fields of an existing wallet. Borrow unrelated values
    /// from the original JSON so their contents survive an explicit update.
    pub(super) fn updated_json(&self, original: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let mut extra: BTreeMap<String, &RawValue> =
            serde_json::from_slice(original).map_err(|_| anyhow!("invalid wallet JSON"))?;
        for field in [
            "node_secret",
            "node_public",
            "node_address",
            "vrf_secret",
            "vrf_public",
        ] {
            extra.remove(field);
        }
        self.encode(extra, original.len())
    }

    fn encode(
        &self,
        extra: BTreeMap<String, &RawValue>,
        original_len: usize,
    ) -> Result<Zeroizing<Vec<u8>>> {
        #[derive(Serialize)]
        struct WalletOutput<'a> {
            node_secret: &'a str,
            node_public: String,
            node_address: String,
            vrf_secret: &'a str,
            vrf_public: String,
            #[serde(flatten)]
            extra: BTreeMap<String, &'a RawValue>,
        }
        let node_secret = Zeroizing::new(hex::encode(self.node_secret.as_slice()));
        let vrf_secret = Zeroizing::new(hex::encode(self.vrf_secret.as_slice()));
        let document = WalletOutput {
            node_secret: node_secret.as_str(),
            node_public: hex::encode(self.identity.node_public_key),
            node_address: hex::encode(self.identity.address),
            vrf_secret: vrf_secret.as_str(),
            vrf_public: hex::encode(self.identity.vrf_public_key),
            extra,
        };
        // Reserve the original metadata size plus all encoded key fields so
        // growing the output does not leave secret bytes in a freed allocation.
        let mut output = Zeroizing::new(Vec::with_capacity(original_len + 640));
        serde_json::to_writer(&mut *output, &document)?;
        output.push(b'\n');
        Ok(output)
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
