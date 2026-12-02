//! Signs local transactions for native double-vote proofs.

use ethereum_types::U256;

use super::*;

/// Derives public submitter addresses in configured wallet order.
pub(super) fn slashing_submitters(keys: &ProductionNodeKeys) -> Vec<SlashingSubmitterIdentity> {
    keys.addresses()
        .enumerate()
        .map(|(wallet_index, address)| SlashingSubmitterIdentity {
            wallet_index,
            address,
            nonce: U256::zero(),
            balance: U256::zero(),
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
        let gas_price = U256::from_big_endian(&self.client.transaction_gas_price_bid()?);
        let transaction_rlp =
            sign_slashing_transaction(effect, self.chain_id, gas_price, &self.keys)?;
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
    keys: &ProductionNodeKeys,
) -> Result<Vec<u8>> {
    let digest = effect.legacy_transaction_signing_hash(chain_id, gas_price);
    let signature = keys
        .sign_hash(effect.wallet_index.try_into()?, digest)
        .context("could not sign the slashing transaction")?;
    effect.encode_legacy_transaction(chain_id, gas_price, &signature)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slashing_transaction_matches_cpp_signed_bytes() {
        let keys = ProductionNodeKeys::from_legacy_keys(vec![Zeroizing::new([0x11; 32])]).unwrap();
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
            let rlp =
                sign_slashing_transaction(&effect, chain_id, U256::from(1_000_000_001), &keys)
                    .unwrap();
            assert_eq!(hex::encode(rlp), expected);
        }
    }
}
