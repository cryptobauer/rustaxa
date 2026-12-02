//! Private VRF keys for one running application. Startup binds each key to its
//! public signing identity. The scheduler can request proofs by wallet index.

use anyhow::{Result, ensure};
use rustaxa_config::SigningIdentity;
use rustaxa_consensus::{
    ConsensusSignReport, ConsensusSignRequest, ConsensusSigningPort, ConsensusVrfReport,
    ConsensusVrfRequest,
};
use rustaxa_vdf::vrf::{self, VRF_SECRET_KEY_BYTES};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use zeroize::Zeroizing;

/// Failed requests completed by the production signing port.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SigningFailureCounts {
    pub digest: u64,
    pub vrf: u64,
}

#[derive(Default)]
struct SigningFailureCounters {
    digest: AtomicU64,
    vrf: AtomicU64,
}

#[derive(Default)]
pub(super) struct SigningMetrics(OnceLock<SigningFailureCounters>);

impl SigningMetrics {
    pub(super) fn enable(&self) {
        self.0.get_or_init(SigningFailureCounters::default);
    }

    pub(super) fn snapshot(&self) -> SigningFailureCounts {
        self.0
            .get()
            .map_or_else(SigningFailureCounts::default, |counts| {
                SigningFailureCounts {
                    digest: counts.digest.load(Ordering::Relaxed),
                    vrf: counts.vrf.load(Ordering::Relaxed),
                }
            })
    }
}

struct Wallet {
    secret: Box<Zeroizing<[u8; VRF_SECRET_KEY_BYTES]>>,
    public: [u8; 32],
}

/// Holds one fixed allocation per wallet. Drop clears the secret in place.
pub(super) struct ProductionVrfKeys(Vec<Wallet>);

impl ProductionVrfKeys {
    /// Copies borrowed startup keys after checking their count, index and public
    /// identity. On error, all keys copied so far are cleared.
    pub(super) fn bind<'a>(
        identities: &[SigningIdentity],
        keys: impl ExactSizeIterator<Item = &'a [u8]>,
    ) -> Result<Self> {
        ensure!(keys.len() == identities.len(), "VRF_WALLET_COUNT_MISMATCH");
        let mut wallets = Vec::with_capacity(keys.len());
        for (index, (identity, bytes)) in identities.iter().zip(keys).enumerate() {
            ensure!(
                identity.wallet_index == index as u64,
                "VRF_WALLET_INDEX_MISMATCH"
            );
            let public = vrf::validated_public_key_from_secret(bytes)?;
            ensure!(
                public == identity.vrf_public_key,
                "VRF_WALLET_PUBLIC_KEY_MISMATCH"
            );
            let mut secret = Box::new(Zeroizing::new([0; VRF_SECRET_KEY_BYTES]));
            secret.copy_from_slice(bytes);
            wallets.push(Wallet { secret, public });
        }
        Ok(Self(wallets))
    }

    /// Produces a proof and its strictly verified output for the request. A
    /// failed request retains its effect ID and returns empty proof and output.
    fn prove(&self, request: &ConsensusVrfRequest) -> ConsensusVrfReport {
        let mut report = ConsensusVrfReport {
            effect_id: request.effect_id,
            succeeded: false,
            proof: Vec::new(),
            output: Vec::new(),
            error_code: String::new(),
        };
        let wallet = usize::try_from(request.wallet_index)
            .ok()
            .and_then(|i| self.0.get(i));
        let result = wallet
            .ok_or("VRF_WALLET_INDEX_OUT_OF_RANGE")
            .and_then(|wallet| {
                let proof = vrf::prove(wallet.secret.as_slice(), &request.message)
                    .map_err(|_| "VRF_PROOF_FAILED")?;
                let output = vrf::verify_output(&wallet.public, &proof, &request.message)
                    .ok()
                    .flatten()
                    .ok_or("VRF_OUTPUT_FAILED")?;
                Ok((proof, output))
            });
        match result {
            Ok((proof, output)) => {
                report.proof = proof.to_vec();
                report.output = output.to_vec();
                report.succeeded = true;
            }
            Err(code) => report.error_code = code.into(),
        }
        report
    }
}

/// Signs digests through the host and generates VRF proofs with the owner's keys.
pub(super) struct ProductionSigner<'a, F> {
    pub(super) sign_digest: F,
    pub(super) keys: &'a ProductionVrfKeys,
    pub(super) metrics: &'a SigningMetrics,
}

impl<F> ConsensusSigningPort for ProductionSigner<'_, F>
where
    F: Fn(&ConsensusSignRequest) -> Result<ConsensusSignReport>,
{
    fn sign_digest(&self, request: &ConsensusSignRequest) -> Result<ConsensusSignReport> {
        let result = (self.sign_digest)(request);
        if let Some(counts) = self.metrics.0.get()
            && !result.as_ref().is_ok_and(|report| report.succeeded)
        {
            counts.digest.fetch_add(1, Ordering::Relaxed);
        }
        result
    }

    fn prove_vrf(&self, request: &ConsensusVrfRequest) -> Result<ConsensusVrfReport> {
        let report = self.keys.prove(request);
        if let Some(counts) = self.metrics.0.get()
            && !report.succeeded
        {
            counts.vrf.fetch_add(1, Ordering::Relaxed);
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustaxa_consensus::ConsensusEffectId;

    #[test]
    fn signing_metrics_count_failed_leaf_requests_only() {
        let metrics = SigningMetrics::default();
        let signer = ProductionSigner {
            sign_digest: |request: &ConsensusSignRequest| {
                if request.digest[0] == 2 {
                    anyhow::bail!("test signing port error");
                }
                let succeeded = request.digest[0] == 0;
                Ok(ConsensusSignReport {
                    effect_id: request.effect_id,
                    succeeded,
                    signature: if succeeded { vec![1; 65] } else { Vec::new() },
                    error_code: String::new(),
                })
            },
            keys: &ProductionVrfKeys(Vec::new()),
            metrics: &metrics,
        };
        let effect_id = ConsensusEffectId {
            generation: 1,
            sequence: 1,
        };
        let mut request = ConsensusSignRequest {
            effect_id,
            wallet_index: 0,
            digest: [1; 32],
        };
        assert!(!signer.sign_digest(&request).unwrap().succeeded);
        assert_eq!(metrics.snapshot(), SigningFailureCounts::default());

        metrics.enable();
        request.effect_id.sequence += 1;
        assert!(!signer.sign_digest(&request).unwrap().succeeded);
        request.effect_id.sequence += 1;
        request.digest = [2; 32];
        assert!(signer.sign_digest(&request).is_err());
        request.effect_id.sequence += 1;
        request.digest = [0; 32];
        assert!(signer.sign_digest(&request).unwrap().succeeded);
        assert!(
            !signer
                .prove_vrf(&ConsensusVrfRequest {
                    effect_id: ConsensusEffectId {
                        generation: 1,
                        sequence: 5,
                    },
                    wallet_index: 0,
                    message: Vec::new(),
                })
                .unwrap()
                .succeeded
        );
        assert_eq!(
            metrics.snapshot(),
            SigningFailureCounts { digest: 2, vrf: 1 }
        );
    }

    // C++ getVrfProof and strict getVrfOutput for seeds filled with 1 and 2,
    // respectively, and the binary message [0, 255, 48, 0].
    const CPP_VECTORS: [(&str, &str, &str); 2] = [
        (
            "8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c",
            "ab7c787f5cbd5b08a5e4ddf4843e5800492a8c8acb9cdf4d3a877b6e421c02d3af0b91c0e7a78becd9c90fa7e0bfcfb85df394378dfae517e20d95aeb452fec98fd785559503dd0921e90354a26d5f0d",
            "011bf0843f30859c7e9b9cf06776dc1f7648c4012a0de9e4c96f0a52530243b4753e432aa5f6202bbc9608d5ba523e531afaf98af5b25eb4400211ee76d02685",
        ),
        (
            "8139770ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b394",
            "b4e92730721717f1acf3ec969d96a8eab12fcdaa748d9323f562d19a9d86b1a695822ccd946a8917afb0437feb185fb4168b5cb71ec97de90a564106ee4a8f622ac17d4f29cf8040a4120489710e770d",
            "91e1cb5c481037431bb0f9ac8282d978173d9f11c73737465794a02c59a1bfa10771756534538d6143ad33d2e11d12162769fa1eb8b33d14e6141e3bf0ff90f3",
        ),
    ];

    #[test]
    fn production_proofs_match_cpp_for_each_wallet() {
        let mut identities = Vec::new();
        let mut secrets = Vec::new();
        for (index, (pk, _, _)) in CPP_VECTORS.iter().enumerate() {
            let public: [u8; 32] = hex::decode(pk).unwrap().try_into().unwrap();
            let mut secret = [0; 64];
            secret[..32].fill(index as u8 + 1);
            secret[32..].copy_from_slice(&public);
            secrets.push(secret);
            identities.push(SigningIdentity {
                wallet_index: index as u64,
                address: [0; 20],
                node_public_key: [0; 64],
                vrf_public_key: public,
            });
        }
        let bind = |keys: &[[u8; 64]]| {
            ProductionVrfKeys::bind(&identities, keys.iter().map(|key| key.as_slice()))
        };
        let owner = bind(&secrets).unwrap();
        let mut request = ConsensusVrfRequest {
            effect_id: ConsensusEffectId {
                generation: 7,
                sequence: 13,
            },
            wallet_index: 0,
            message: vec![0, 255, 48, 0],
        };
        for (index, (_, proof, output)) in CPP_VECTORS.iter().enumerate() {
            request.wallet_index = index as u64;
            let report = owner.prove(&request);
            assert!(report.succeeded);
            assert!(report.error_code.is_empty());
            assert_eq!(report.effect_id, request.effect_id);
            assert_eq!(&hex::encode(report.proof), proof);
            assert_eq!(&hex::encode(report.output), output);
        }

        request.wallet_index = u64::MAX;
        let missing = owner.prove(&request);
        assert!(!missing.succeeded);
        assert_eq!(missing.effect_id, request.effect_id);
        assert_eq!(missing.error_code, "VRF_WALLET_INDEX_OUT_OF_RANGE");
        assert!(missing.proof.is_empty() && missing.output.is_empty());
        assert!(bind(&secrets[..1]).is_err());
        secrets.swap(0, 1);
        assert!(bind(&secrets).is_err());
    }

    #[test]
    fn bind_rejects_corrupt_seed_with_matching_embedded_and_configured_public_keys() {
        let public: [u8; 32] = hex::decode(CPP_VECTORS[0].0).unwrap().try_into().unwrap();
        let identity = SigningIdentity {
            wallet_index: 0,
            address: [0; 20],
            node_public_key: [0; 64],
            vrf_public_key: public,
        };
        let mut secret = [1; VRF_SECRET_KEY_BYTES];
        secret[32..].copy_from_slice(&public);
        secret[0] ^= 1;
        let error = ProductionVrfKeys::bind(&[identity], std::iter::once(secret.as_slice()))
            .err()
            .expect("corrupt seed must fail during startup");
        assert_eq!(error.to_string(), "VRF_WALLET_SEED_MISMATCH");
    }
}
