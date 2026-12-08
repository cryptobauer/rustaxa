//! Routes transaction packets and submissions through the production owner.

use super::*;

use rustaxa_types::validator_signals::network::{
    PEER_TRANSACTION_PACKETS, PeerTransactionPacketOutcome,
};

impl BoundConsensusApplication {
    #[doc(hidden)]
    pub fn network_ingest_transaction_packet(
        &self,
        context: NetworkTransactionPacketContext,
        packet_rlp: &[u8],
    ) -> Result<NetworkTransactionPacketReport> {
        let mut timing = OwnerTiming::start();
        let mut accounts = TransactionPacketAccounts::new(&self.source).inspect_err(|_| {
            PEER_TRANSACTION_PACKETS.increment(PeerTransactionPacketOutcome::Received as usize);
            PEER_TRANSACTION_PACKETS.increment(PeerTransactionPacketOutcome::Error as usize);
        })?;
        OwnerTiming::acquired(&mut timing);
        self.core
            .network_api
            .ingest_transaction_packet_with_accounts(context, packet_rlp, &mut accounts)
    }

    #[cfg(feature = "production_integration_test")]
    #[doc(hidden)]
    pub fn integration_ingest_transaction_packet_observed(
        &self,
        context: NetworkTransactionPacketContext,
        packet_rlp: &[u8],
        member_admitted: impl FnMut(),
    ) -> Result<NetworkTransactionPacketReport> {
        let mut accounts = TransactionPacketAccounts::new(&self.source)?;
        self.core.network_api.ingest_transaction_packet_observed(
            context,
            packet_rlp,
            &mut accounts,
            member_admitted,
        )
    }
    /// Identifies the cache set for a signed fixture before the benchmark starts.
    #[cfg(feature = "packet_pipeline_bench")]
    pub fn transaction_verification_cache_set(&self, bytes: &[u8]) -> usize {
        self.core
            .ingress
            .transaction_verification_cache
            .set_index(bytes)
    }

    /// Returns a benchmark snapshot of this application's signed transaction cache.
    #[cfg(feature = "packet_pipeline_bench")]
    pub fn transaction_verification_cache_stats(
        &self,
    ) -> crate::consensus_application::TransactionVerificationCacheStats {
        self.core.ingress.transaction_verification_cache.stats()
    }
    #[doc(hidden)]
    pub fn network_transaction_gas_price_bid(&self) -> Result<[u8; 32]> {
        let _action = self.source.mutation()?;
        self.core.network_api.transaction_gas_price_bid()
    }
    #[doc(hidden)]
    pub fn network_submit_transaction_from_native_state(
        &self,
        transaction_rlp: Vec<u8>,
    ) -> Result<PublicTransactionSubmissionReport> {
        let _action = self.source.mutation()?;
        self.core
            .network_api
            .submit_transaction_from_native_state(transaction_rlp)
    }
}
