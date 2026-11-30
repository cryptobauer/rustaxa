//! Signs local transactions for native double-vote proofs.

use ethereum_types::U256;
use k256::ecdsa::SigningKey;
use rustaxa_types::keccak256;

use super::*;

/// Derives public submitter addresses in configured wallet order.
pub(super) fn slashing_submitters<'a>(
    secrets: impl Iterator<Item = &'a [u8; 32]>,
) -> Result<Vec<SlashingSubmitterIdentity>> {
    secrets
        .enumerate()
        .map(|(wallet_index, secret)| {
            let key = SigningKey::from_slice(secret).context("invalid slashing wallet key")?;
            let public_key = key.verifying_key().to_encoded_point(false);
            let hash = keccak256(&public_key.as_bytes()[1..]);
            Ok(SlashingSubmitterIdentity {
                wallet_index,
                address: hash.0[12..].try_into().expect("address length"),
                nonce: U256::zero(),
                balance: U256::zero(),
            })
        })
        .collect()
}

impl Worker {
    /// Signs one planned proof transaction and returns the native pool admission result.
    /// The caller reports that result to the owner of the vote or sync ingress.
    pub(super) fn submit_slashing_transaction(
        &self,
        effect: &SlashingTransactionEffect,
    ) -> Result<bool> {
        ensure!(
            effect.status == DoubleVotingProofPlanStatus::Planned,
            "slashing transaction is not executable"
        );
        let secret = self
            .wallet_secrets
            .get(effect.wallet_index)
            .context("slashing wallet index is outside the configured range")?;
        let key = SigningKey::from_slice(secret.as_ref()).context("invalid slashing wallet key")?;
        let gas_price = U256::from_big_endian(&self.client.transaction_gas_price_bid()?);
        let transaction_rlp = sign_slashing_transaction(effect, self.chain_id, gas_price, &key)?;
        let report = self
            .client
            .submit_transaction_from_native_state(transaction_rlp)?;
        Ok(report.accepted)
    }

    pub(super) fn report_vote_slashing(&self, effects: &[SlashingTransactionEffect]) -> Result<()> {
        for effect in effects
            .iter()
            .filter(|effect| effect.status == DoubleVotingProofPlanStatus::Planned)
        {
            let inserted = self.submit_slashing_transaction(effect)?;
            self.client
                .report_verified_vote_slashing_transaction_submission(
                    effect.proof_hash,
                    inserted,
                )?;
        }
        Ok(())
    }
}

fn sign_slashing_transaction(
    effect: &SlashingTransactionEffect,
    chain_id: u64,
    gas_price: U256,
    key: &SigningKey,
) -> Result<Vec<u8>> {
    let digest = effect.legacy_transaction_signing_hash(chain_id, gas_price);
    let (sig, recovery_id) = key
        .sign_prehash_recoverable(digest.as_bytes())
        .context("could not sign the slashing transaction")?;
    let mut signature = [0; 65];
    signature[..64].copy_from_slice(&sig.to_bytes());
    signature[64] = recovery_id.to_byte();
    effect.encode_legacy_transaction(chain_id, gas_price, &signature)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slashing_transaction_matches_cpp_signed_bytes() {
        let key = SigningKey::from_slice(&[0x11; 32]).unwrap();
        let mut contract_address = [0; 20];
        contract_address[19] = 0xee;
        let effect = SlashingTransactionEffect {
            status: DoubleVotingProofPlanStatus::Planned,
            proof_hash: Default::default(),
            wallet_index: 0,
            nonce: U256::from(3),
            contract_address,
            value: U256::zero(),
            gas_limit: 100_000,
            call_data: vec![0xde, 0xad, 0xbe, 0xef, 0],
        };

        // C++ Transaction::rlp() with the same wallet and call fields.
        let vectors = [
            (
                0,
                concat!(
                    "f86903843b9aca01830186a09400000000000000000000000000000000000000ee8085deadbeef001c",
                    "a0cf64c951056a56e865d769236568254ef0e1d4382a618ad3f08f9fceaf849535",
                    "a07be581c6d3922d4933f72a8490d784035eb597f3b2f8f73c0535973f96edf23a",
                ),
            ),
            (
                841,
                concat!(
                    "f86b03843b9aca01830186a09400000000000000000000000000000000000000ee8085deadbeef008206b5",
                    "a0b129206f3132f4fa28b669e1d11b0ae5e3241a7cd78d5cea108eaa7729ce9d8d",
                    "a03cf8060a2f4729c3874132cbe2df56fd4482fd01bf848c9c69f6b68662be9b35",
                ),
            ),
        ];
        for (chain_id, expected) in vectors {
            let rlp = sign_slashing_transaction(&effect, chain_id, U256::from(1_000_000_001), &key)
                .unwrap();
            assert_eq!(hex::encode(rlp), expected);
        }
    }
}
