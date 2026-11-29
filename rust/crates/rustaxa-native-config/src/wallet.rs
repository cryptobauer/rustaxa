//! Load one existing wallet. Public identities and private input are separate.

use crate::SigningIdentity;
use anyhow::{Context, Result, anyhow, ensure};
use k256::ecdsa::SigningKey;
use rustaxa_types::keccak256;
use rustaxa_vdf::vrf::validated_public_key_from_secret;
use serde::Deserialize;
use std::fs;
use std::path::Path;
use zeroize::Zeroizing;

pub(super) struct Wallet {
    pub identity: SigningIdentity,
    pub node_secret: Zeroizing<[u8; 32]>,
    pub vrf_secret: Zeroizing<[u8; 64]>,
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
    pub(super) fn load(path: &Path) -> Result<Self> {
        let input = Zeroizing::new(
            fs::read(path).with_context(|| format!("cannot read wallet at {}", path.display()))?,
        );
        Self::parse(&input).with_context(|| format!("invalid wallet at {}", path.display()))
    }

    fn parse(input: &[u8]) -> Result<Self> {
        let fields: WalletFile<'_> = serde_json::from_slice(input).map_err(|error| {
            anyhow!(
                "invalid wallet JSON at line {}, column {}",
                error.line(),
                error.column()
            )
        })?;
        let mut node_secret = Zeroizing::new([0; 32]);
        read_hex(fields.node_secret, node_secret.as_mut(), "node_secret")?;
        let signing_key = SigningKey::from_slice(node_secret.as_slice())
            .map_err(|_| anyhow!("invalid node_secret"))?;
        let encoded = signing_key.verifying_key().to_encoded_point(false);
        let node_public_key: [u8; 64] = encoded.as_bytes()[1..].try_into()?;
        let address: [u8; 20] = keccak256(&node_public_key).0[12..].try_into()?;

        let mut vrf_secret = Zeroizing::new([0; 64]);
        read_hex(fields.vrf_secret, vrf_secret.as_mut(), "vrf_secret")?;
        let vrf_public_key = validated_public_key_from_secret(vrf_secret.as_slice())?;
        verify_public(fields.node_public, &node_public_key, "node_public")?;
        verify_public(fields.node_address, &address, "node_address")?;
        verify_public(fields.vrf_public, &vrf_public_key, "vrf_public")?;
        Ok(Self {
            identity: SigningIdentity {
                wallet_index: 0,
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
mod tests {
    use super::*;
    use rustaxa_vdf::vrf::{prove, verify_output};

    #[test]
    fn wallet_derives_public_identity_and_validates_the_vrf_public_half() {
        let public = "8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c";
        let mut vrf_secret = [0; 64];
        vrf_secret[..32].fill(1);
        read_hex(public, &mut vrf_secret[32..], "test key").unwrap();
        let node_secret = [0x55; 32];
        let mut input = serde_json::json!({
            "node_secret": hex::encode(node_secret),
            "vrf_secret": hex::encode(vrf_secret),
            "vrf_public": public,
            "node_address": "e1fae9b4fab2f5726677ecfa912d96b0b683e6a9",
        });
        let wallet = Wallet::parse(input.to_string().as_bytes()).unwrap();
        assert_eq!(wallet.identity.wallet_index, 0);
        let proof = prove(wallet.vrf_secret.as_slice(), &[0, 255, 48, 0]).unwrap();
        assert!(
            verify_output(&wallet.identity.vrf_public_key, &proof, &[0, 255, 48, 0])
                .unwrap()
                .is_some()
        );

        vrf_secret[63] ^= 1;
        input["vrf_secret"] = hex::encode(vrf_secret).into();
        let reject = Wallet::parse(input.to_string().as_bytes()).err().unwrap();
        assert_eq!(reject.to_string(), "VRF_WALLET_SEED_MISMATCH");
    }
}
