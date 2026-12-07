//! Reads sender account nonces for DAG publication.

use super::*;

impl ConsensusIngressService {
    pub(super) fn load_operation_account_nonces(
        &self,
        addresses: Vec<[u8; 20]>,
        trace: &mut Option<&mut dyn DagIngressTrace>,
    ) -> Result<Vec<U256>> {
        let _operation = self.composition.mutation()?;
        let block = self.final_chain.last_block_number_typed()?;
        if let production_application::ApplicationComposition::Production(source) =
            &self.composition
        {
            let mut unique_addresses = Vec::new();
            let mut positions = std::collections::HashMap::new();
            let member_positions = addresses
                .into_iter()
                .map(|address| {
                    *positions.entry(address).or_insert_with(|| {
                        let position = unique_addresses.len();
                        unique_addresses.push(address);
                        position
                    })
                })
                .collect::<Vec<_>>();
            if let Some(trace) = trace.as_mut() {
                trace.observe_publication_account_requests(
                    member_positions.len(),
                    unique_addresses.len(),
                );
            }
            // One account read authenticates the nonce for each member with
            // this sender at the same committed state.
            let nonces = source
                .account_records(block, &unique_addresses)?
                .into_iter()
                .map(|record| {
                    let nonce = record
                        .map(|row| row.account.nonce.to_bytes())
                        .unwrap_or_default();
                    production_application::bounded_account_integer(&nonce)
                })
                .collect::<Result<Vec<_>>>()?;
            return Ok(member_positions
                .into_iter()
                .map(|index| nonces[index])
                .collect());
        }
        if let Some(trace) = trace.as_mut() {
            trace.observe_publication_account_requests(addresses.len(), 0);
        }
        addresses
            .into_iter()
            .map(|address| {
                Ok(self
                    .final_chain
                    .account_at_block(block, address)?
                    .map(|account| U256::from_big_endian(&account.nonce.to_bytes()))
                    .unwrap_or_default())
            })
            .collect()
    }
}
