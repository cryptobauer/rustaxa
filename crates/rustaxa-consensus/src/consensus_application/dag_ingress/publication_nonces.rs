//! Reads sender account nonces for DAG publication.

use super::*;

impl ConsensusIngressService {
    pub(super) fn load_operation_account_nonces(
        &self,
        addresses: Vec<[u8; 20]>,
        trace: &mut Option<&mut dyn DagIngressTrace>,
    ) -> Result<Vec<U256>> {
        self.composition
            .dag_publication_nonces(&self.final_chain, addresses, trace)
    }
}

impl production_application::ApplicationComposition {
    /// Resolve all DAG member nonces at one head. Local proposals and incoming
    /// blocks require one fact per input, including repeated senders.
    pub(crate) fn dag_publication_nonces(
        &self,
        final_chain: &FinalChain,
        addresses: Vec<[u8; 20]>,
        trace: &mut Option<&mut dyn DagIngressTrace>,
    ) -> Result<Vec<U256>> {
        let _operation = self.mutation()?;
        let block = final_chain.last_block_number_typed()?;
        if let Self::Production(source) = self {
            let count = addresses.len();
            return member_nonces(addresses, |unique| {
                if let Some(trace) = trace.as_mut() {
                    trace.observe_publication_account_requests(count, unique.len());
                }
                source
                    .account_records(block, unique)?
                    .into_iter()
                    .map(|record| {
                        let nonce = record
                            .map(|row| row.account.nonce.to_bytes())
                            .unwrap_or_default();
                        production_application::bounded_account_integer(&nonce)
                    })
                    .collect()
            });
        }
        if let Some(trace) = trace.as_mut() {
            trace.observe_publication_account_requests(addresses.len(), 0);
        }
        addresses
            .into_iter()
            .map(|address| {
                let nonce = final_chain
                    .account_at_block(block, address)?
                    .map(|account| account.nonce.to_bytes())
                    .unwrap_or_default();
                production_application::bounded_account_integer(&nonce)
            })
            .collect()
    }
}

fn member_nonces(
    addresses: Vec<[u8; 20]>,
    read: impl FnOnce(&[[u8; 20]]) -> Result<Vec<U256>>,
) -> Result<Vec<U256>> {
    let mut unique_addresses = Vec::new();
    let mut positions = HashMap::new();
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
    let nonces = read(&unique_addresses)?;
    anyhow::ensure!(
        nonces.len() == unique_addresses.len(),
        "PRODUCTION_ACCOUNT_READ_COUNT_MISMATCH"
    );
    Ok(member_positions
        .into_iter()
        .map(|index| nonces[index])
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_each_sender_once_and_restores_dag_member_order() -> Result<()> {
        let a = [9; 20];
        let b = [2; 20];
        let c = [3; 20];
        let values = member_nonces(vec![a, a, b, a, c, b], |senders| {
            assert_eq!(senders, &[a, b, c]);
            Ok(vec![U256::MAX, U256::zero(), U256::one()])
        })?;
        assert_eq!(
            values,
            [
                U256::MAX,
                U256::MAX,
                U256::zero(),
                U256::MAX,
                U256::one(),
                U256::zero()
            ]
        );
        Ok(())
    }

    #[test]
    fn nonce_lookup_propagates_read_and_length_errors() {
        let error = member_nonces(Vec::new(), |senders| {
            assert!(senders.is_empty());
            anyhow::bail!("changed head")
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "changed head");
        assert!(member_nonces(vec![[1; 20]; 1499], |_| Ok(Vec::new())).is_err());
    }

    #[test]
    fn oversized_nonce_is_rejected_before_member_expansion() {
        let error = member_nonces(vec![[1; 20]; 2], |senders| {
            assert_eq!(senders.len(), 1);
            Ok(vec![production_application::bounded_account_integer(
                &[1; 33],
            )?])
        })
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "PRODUCTION_ACCOUNT_ADMISSION_WIDTH_UNAVAILABLE"
        );
    }
}
