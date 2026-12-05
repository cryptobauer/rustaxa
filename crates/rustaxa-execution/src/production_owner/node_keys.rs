//! Holds the ordered account keys used by the validator's consensus and network paths.

use anyhow::{Context, Result, anyhow, ensure};
use ethereum_types::H256;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use k256::{FieldBytes, Scalar, ecdsa::SigningKey, elliptic_curve::ops::Reduce};
use rustaxa_config::SigningIdentity;
use rustaxa_consensus::{ConsensusSignReport, ConsensusSignRequest};
use rustaxa_types::keccak256;
use zeroize::Zeroizing;

const INDEX_OUT_OF_RANGE: &str = "SIGNER_WALLET_INDEX_OUT_OF_RANGE";
const SIGNATURE_FAILED: &str = "SIGNER_SIGNATURE_FAILED";

struct WalletKey {
    signer: SigningKey,
    address: [u8; 20],
}

/// Validated account keys in configuration order. Each signing key clears its
/// private scalar on drop. Share the owner between consensus and networking.
pub struct ProductionNodeKeys(Vec<WalletKey>);

impl ProductionNodeKeys {
    /// Takes custody of the ordered startup keys. Each index, public key, and
    /// address must match the selected identities. The input buffers clear on
    /// return, including on failure.
    pub fn bind(identities: &[SigningIdentity], keys: Vec<Zeroizing<[u8; 32]>>) -> Result<Self> {
        ensure!(
            keys.len() == identities.len(),
            "SIGNER_WALLET_COUNT_MISMATCH"
        );
        let mut wallets = Vec::with_capacity(keys.len());
        for (index, (identity, secret)) in identities.iter().zip(&keys).enumerate() {
            ensure!(
                identity.wallet_index == index as u64,
                "SIGNER_WALLET_INDEX_MISMATCH"
            );
            let (wallet, public) =
                WalletKey::from_secret(secret).context("SIGNER_WALLET_KEY_INVALID")?;
            ensure!(
                identity.node_public_key == public,
                "SIGNER_WALLET_PUBLIC_KEY_MISMATCH"
            );
            ensure!(
                identity.address == wallet.address,
                "SIGNER_WALLET_ADDRESS_MISMATCH"
            );
            wallets.push(wallet);
        }
        Ok(Self(wallets))
    }

    /// Gives the transport its static identity at wallet index zero.
    /// The existing RLPx and discovery APIs take the key bytes at startup.
    pub(super) fn network_key(&self) -> Result<Zeroizing<[u8; 32]>> {
        let wallet = self.0.first().context(INDEX_OUT_OF_RANGE)?;
        Ok(Zeroizing::new(wallet.signer.to_bytes().into()))
    }

    /// Signs the supplied digest and preserves the effect ID in all reports.
    /// A rejected index or signing failure returns an empty signature.
    pub fn sign_digest(&self, request: &ConsensusSignRequest) -> Result<ConsensusSignReport> {
        let mut report = ConsensusSignReport {
            effect_id: request.effect_id,
            succeeded: false,
            signature: Vec::new(),
            error_code: String::new(),
        };
        match self.sign(request.wallet_index, &request.digest) {
            Ok(signature) => {
                report.succeeded = true;
                report.signature = signature.to_vec();
            }
            Err(code) => report.error_code = code.into(),
        }
        Ok(report)
    }

    /// Signs an existing 32-byte digest with a configured wallet. Returns the
    /// compact low-S `r || s || recovery_id` bytes or a signer error.
    pub(super) fn sign_hash(&self, wallet_index: u64, digest: H256) -> Result<[u8; 65]> {
        self.sign(wallet_index, &digest.0)
            .map_err(|code| anyhow!(code))
    }

    /// Returns the addresses in the same order as the signing keys.
    pub(super) fn addresses(&self) -> impl ExactSizeIterator<Item = [u8; 20]> + '_ {
        self.0.iter().map(|wallet| wallet.address)
    }

    /// The existing network adapter supplies only private keys. Derive its
    /// slashing identities in their supplied order.
    pub(super) fn from_legacy_keys(keys: Vec<Zeroizing<[u8; 32]>>) -> Result<Self> {
        let wallets = keys
            .iter()
            .map(|secret| {
                WalletKey::from_secret(secret)
                    .map(|(wallet, _)| wallet)
                    .context("invalid slashing wallet key")
            })
            .collect::<Result<_>>()?;
        Ok(Self(wallets))
    }

    fn sign(
        &self,
        wallet_index: u64,
        digest: &[u8; 32],
    ) -> std::result::Result<[u8; 65], &'static str> {
        let wallet = usize::try_from(wallet_index)
            .ok()
            .and_then(|index| self.0.get(index))
            .ok_or(INDEX_OUT_OF_RANGE)?;
        // libsecp256k1 reduces the digest before it derives the nonce.
        let digest_scalar = <Scalar as Reduce<FieldBytes>>::reduce(digest.into());
        let (signature, recovery_id) = wallet
            .signer
            .sign_prehash(&digest_scalar.to_bytes())
            .map_err(|_| SIGNATURE_FAILED)?;
        let mut bytes = [0; 65];
        bytes[..64].copy_from_slice(&signature.to_bytes());
        bytes[64] = recovery_id.to_byte();
        Ok(bytes)
    }
}

impl WalletKey {
    fn from_secret(secret: &[u8; 32]) -> Result<(Self, [u8; 64])> {
        let signer = SigningKey::from_slice(secret)?;
        let encoded = signer.verifying_key().to_sec1_point(false);
        let public: [u8; 64] = encoded.as_bytes()[1..]
            .try_into()
            .expect("public key length");
        let address = keccak256(&public).0[12..]
            .try_into()
            .expect("address length");
        Ok((Self { signer, address }, public))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
    use rustaxa_consensus::ConsensusEffectId;

    // The C++ signer calls libsecp256k1 with the default nonce. These values
    // come from the reference library with scalar bytes 0x11 and 0x22.
    const PUBLIC_KEYS: [&str; 2] = [
        "4f355bdcb7cc0af728ef3cceb9615d90684bb5b2ca5f859ab0f0b704075871aa385b6b1b8ead809ca67454d9683fcf2ba03456d6fe2c4abe2b07f0fbdbb2f1c1",
        "466d7fcae563e5cb09a0d1870bb580344804617879a14949cf22285f1bae3f276728176c3c6431f8eeda4538dc37c865e2784f3a9e77d044f33e407797e1278a",
    ];
    const SIGNATURES: [(u8, [&str; 2]); 2] = [
        (
            42,
            [
                "6a11090c50d2225147ddc6946c023cd3039af052151120825130b382fc7db8a815bf091ff61ba2c91344c10139752da6bbb639f5a14164d38a50780ec2e2620b01",
                "d43388f63329c48156a10c96e0f187fe2e4d07b50989a483e055514fa7fdccd76402def02f9bd8518ab47f733e9056c736eae1b487211b379178057f6ec19ef801",
            ],
        ),
        (
            255,
            [
                "45c1e80d7a6594f02ee06e4539b015822faa10f1e210abfd717cf730527e47e70c795c208cf7025f80e87422b183a74793f2862e4ddf8ef3c1931fd7ff9da14801",
                "b3d3a63bb0d3758877a857937c00a13c8207cac00fe09c4ad93bb54f01814a92707efe5f7904fdc5f95868458a262b06bdd41a4402d3c94da1f35d061bab653d00",
            ],
        ),
    ];

    fn identities() -> [SigningIdentity; 2] {
        std::array::from_fn(|index| {
            let mut public = [0; 64];
            hex::decode_to_slice(PUBLIC_KEYS[index], &mut public).unwrap();
            SigningIdentity {
                wallet_index: index as u64,
                address: keccak256(&public).0[12..].try_into().unwrap(),
                node_public_key: public,
                vrf_public_key: [0; 32],
            }
        })
    }

    fn keys() -> Vec<Zeroizing<[u8; 32]>> {
        vec![Zeroizing::new([0x11; 32]), Zeroizing::new([0x22; 32])]
    }

    #[test]
    fn signs_each_selected_digest_and_recovers_the_reference_key() {
        let identities = identities();
        let owner = ProductionNodeKeys::bind(&identities, keys()).unwrap();
        assert_eq!(*owner.network_key().unwrap(), [0x11; 32]);
        assert!(owner.addresses().eq(identities.iter().map(|id| id.address)));
        let mut request = ConsensusSignRequest {
            effect_id: ConsensusEffectId {
                generation: 7,
                sequence: 13,
            },
            wallet_index: 0,
            digest: [42; 32],
        };
        for (digest_byte, signatures) in SIGNATURES {
            request.digest.fill(digest_byte);
            for (index, expected) in signatures.iter().enumerate() {
                request.wallet_index = index as u64;
                let report = owner.sign_digest(&request).unwrap();
                assert!(report.succeeded);
                assert!(report.error_code.is_empty());
                assert_eq!(report.effect_id, request.effect_id);
                assert_eq!(hex::encode(&report.signature), *expected);
                assert_eq!(
                    owner
                        .sign_hash(request.wallet_index, H256(request.digest))
                        .unwrap(),
                    report.signature.as_slice()
                );

                let signature = Signature::from_slice(&report.signature[..64]).unwrap();
                assert_eq!(signature.normalize_s(), signature);
                let recovery_id = RecoveryId::try_from(report.signature[64]).unwrap();
                let recovered =
                    VerifyingKey::recover_from_prehash(&request.digest, &signature, recovery_id)
                        .unwrap()
                        .to_sec1_point(false);
                assert_eq!(
                    &recovered.as_bytes()[1..],
                    &identities[index].node_public_key
                );
            }
        }

        request.wallet_index = u64::MAX;
        let report = owner.sign_digest(&request).unwrap();
        assert!(!report.succeeded);
        assert_eq!(report.effect_id, request.effect_id);
        assert!(report.signature.is_empty());
        assert_eq!(report.error_code, INDEX_OUT_OF_RANGE);
    }

    #[test]
    fn rejects_invalid_order_key_and_identity_during_startup() {
        fn reject(identities: &[SigningIdentity], keys: Vec<Zeroizing<[u8; 32]>>, code: &str) {
            assert_eq!(
                ProductionNodeKeys::bind(identities, keys)
                    .err()
                    .unwrap()
                    .to_string(),
                code
            );
        }

        reject(&identities()[..1], keys(), "SIGNER_WALLET_COUNT_MISMATCH");

        let mut reversed = keys();
        reversed.swap(0, 1);
        reject(&identities(), reversed, "SIGNER_WALLET_PUBLIC_KEY_MISMATCH");

        let mut invalid = keys();
        invalid[0].fill(0);
        reject(&identities(), invalid, "SIGNER_WALLET_KEY_INVALID");

        let mut bad_identity = identities();
        bad_identity[1].wallet_index = 0;
        reject(&bad_identity, keys(), "SIGNER_WALLET_INDEX_MISMATCH");
        bad_identity[1].wallet_index = 1;
        bad_identity[1].address[0] ^= 1;
        reject(&bad_identity, keys(), "SIGNER_WALLET_ADDRESS_MISMATCH");
    }
}
