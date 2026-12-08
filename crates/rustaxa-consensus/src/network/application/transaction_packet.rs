//! Routes ordered transaction members to admission and returns network effects.

use super::{ConsensusNetworkApi, Result, TransactionPacketIngressReport};
use crate::consensus_application::production_application::TransactionPacketAccounts;
use crate::{NetworkTransactionPacketContext, NetworkTransactionPacketReport};

impl ConsensusNetworkApi {
    /// Decodes a transaction packet, admits each canonical member through the
    /// application ingress owner, and queues exact native network effects.
    pub fn ingest_transaction_packet(
        &self,
        context: NetworkTransactionPacketContext,
        packet_rlp: &[u8],
    ) -> Result<NetworkTransactionPacketReport> {
        self.ingest_transaction_packet_inner(context, packet_rlp, None, || {})
    }

    pub(crate) fn ingest_transaction_packet_with_accounts(
        &self,
        context: NetworkTransactionPacketContext,
        packet_rlp: &[u8],
        accounts: &mut TransactionPacketAccounts<'_>,
    ) -> Result<NetworkTransactionPacketReport> {
        self.ingest_transaction_packet_inner(context, packet_rlp, Some(accounts), || {})
    }

    #[cfg(feature = "production_integration_test")]
    pub(crate) fn ingest_transaction_packet_observed(
        &self,
        context: NetworkTransactionPacketContext,
        packet_rlp: &[u8],
        accounts: &mut TransactionPacketAccounts<'_>,
        member_admitted: impl FnMut(),
    ) -> Result<NetworkTransactionPacketReport> {
        self.ingest_transaction_packet_inner(context, packet_rlp, Some(accounts), member_admitted)
    }

    fn ingest_transaction_packet_inner(
        &self,
        context: NetworkTransactionPacketContext,
        packet_rlp: &[u8],
        mut accounts: Option<&mut TransactionPacketAccounts<'_>>,
        mut member_admitted: impl FnMut(),
    ) -> Result<NetworkTransactionPacketReport> {
        let peer_id = context.peer_id;
        let mut packet_head = None;
        self.network
            .ingest_transaction_packet_observed(context, packet_rlp, |transaction_rlp| {
                let (submission, outcome) = self.ingress.submit_packet_member(
                    &transaction_rlp,
                    &mut packet_head,
                    accounts.as_deref_mut(),
                )?;
                member_admitted();
                Ok((
                    TransactionPacketIngressReport {
                        observe_transaction: submission.transaction_observed,
                        submission,
                        peer_id,
                        transaction_rlp,
                    },
                    outcome,
                ))
            })
    }
}
