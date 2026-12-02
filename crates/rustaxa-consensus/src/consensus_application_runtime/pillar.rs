//! Recovers and gossips production-owned pillar votes.

use super::*;

impl ConsensusApplicationRuntime {
    pub(super) fn recover_owned_pillar_anchor<E: ConsensusExecutionPort>(
        &self,
        generation: u64,
        pbft: &PbftService,
        final_chain: &FinalChain,
        evm: &E,
    ) -> Result<()> {
        use crate::pbft_application_finalization::{
            pillar_anchor_state_period, prepare_owner_pillar_anchor,
            process_pillar_after_finalization,
        };
        let (head, checkpoint) = {
            let _read = self.composition.callback()?;
            let head = final_chain.last_block_number_typed()?.as_u64();
            let (ficus, interval) = pbft.pillar_schedule();
            if !process_pillar_after_finalization(ficus, interval, head) {
                return Ok(());
            }
            let anchor = pbft.current_pillar_block_rlp()?;
            if !anchor.is_empty() && rustaxa_types::PillarBlock::decode_rlp(&anchor)?.period == head
            {
                return Ok(());
            }
            (
                head,
                pillar_anchor_state_period(head, final_chain.dpos_delegation_delay())?,
            )
        };
        let effect = self.next_effect(generation)?;
        let report =
            self.load_pillar_anchor_state(effect, checkpoint, head, Vec::new(), final_chain, evm)?;
        ensure!(
            report.succeeded,
            "PRODUCTION_STARTUP_PILLAR_CHECKPOINT:{}",
            report.error_code
        );
        let _operation = self.composition.mutation()?;
        ensure!(
            head == final_chain.last_block_number_typed()?.as_u64(),
            "PRODUCTION_STARTUP_PILLAR_HEAD_CHANGED"
        );
        let anchor = prepare_owner_pillar_anchor(
            pbft,
            final_chain,
            head,
            report.state_root,
            report.bridge_root,
            report.bridge_epoch,
        )?;
        pbft.apply_pillar_current_block_data_for_generation(anchor.data_rlp, anchor.generation)
    }

    pub(super) fn dispatch_owned_pillar_votes<
        S: ConsensusSigningPort,
        T: ConsensusTransportPort,
    >(
        &self,
        generation: u64,
        pbft: &PbftService,
        final_chain: &FinalChain,
        signer: &S,
        transport: &T,
        announced: &mut Option<ethereum_types::H256>,
    ) -> Result<()> {
        use crate::consensus_application_startup::StartupPillarVoteDraft;
        use rustaxa_types::{PillarBlock, PillarVote};
        let (binding, anchor, packets) = {
            let operation = self.composition.callback()?;
            let rlp = pbft.current_pillar_block_rlp()?;
            if rlp.is_empty() {
                return Ok(());
            }
            let block = PillarBlock::decode_rlp(&rlp)?;
            let anchor = block.hash();
            let period = block
                .period
                .checked_add(1)
                .context("PRODUCTION_PILLAR_VOTE_PERIOD_OVERFLOW")?;
            if *announced == Some(anchor) || pbft.manager_snapshot().period != period {
                return Ok(());
            }
            let eligibility_period = block.period.into();
            let total = final_chain.dpos_eligible_total_vote_count(eligibility_period)?;
            let retained = pbft.load_pillar_startup_bootstrap()?.own_vote_rlp;
            let retained = (!retained.is_empty())
                .then(|| PillarVote::decode_rlp(&retained))
                .transpose()?;
            let unsigned = PillarVote {
                period,
                block_hash: anchor,
                signature: [0; 65],
            };
            let digest = unsigned.hash(false);
            let mut packets = Vec::new();
            for identity in &self.signing_identities {
                let count =
                    final_chain.dpos_eligible_vote_count(eligibility_period, identity.address)?;
                if count == 0 {
                    continue;
                }
                let draft = StartupPillarVoteDraft {
                    period,
                    block_hash: anchor,
                    digest,
                    wallet_index: identity.wallet_index,
                    expected_voter: identity.address,
                    validator_vote_count: count,
                    total_eligible_vote_count: total,
                };
                let signature = if let Some(vote) = retained.as_ref().filter(|vote| {
                    vote.period == period
                        && vote.block_hash == anchor
                        && vote.recover_voter_address().map(Into::<[u8; 20]>::into)
                            == Some(identity.address)
                }) {
                    vote.signature.to_vec()
                } else {
                    let effect_id = self.next_effect_in_scope(generation)?;
                    let report = signer.sign_digest(&ConsensusSignRequest {
                        effect_id,
                        wallet_index: identity.wallet_index,
                        digest: digest.into(),
                    })?;
                    self.validate_report_in_scope(effect_id, report.effect_id)?;
                    Self::checked_signature(report)?
                };
                packets.push((draft, signature));
            }
            (operation.generation(), anchor, packets)
        };
        let (owner_generation, requests) = {
            let operation = self.composition.mutation()?;
            if !operation.follows(binding) {
                return Ok(());
            }
            let mut requests = Vec::with_capacity(packets.len());
            for (draft, signature) in packets {
                let pillar_vote_rlp = apply_startup_pillar_vote(&draft, &signature, pbft)?;
                requests.push(ProposalEgressPacket::Pillar(GossipPillarVoteRequest {
                    effect_id: self.next_effect_in_scope(generation)?,
                    pillar_vote_rlp,
                    rebroadcast: false,
                }));
            }
            (
                operation
                    .generation()
                    .context("PRODUCTION_PILLAR_EGRESS_SCOPE")?,
                requests,
            )
        };
        if matches!(
            self.send_persisted_proposal(owner_generation, requests, pbft, transport, true)?,
            OwnedVoteTransport::Completed(_)
        ) {
            *announced = Some(anchor);
        }
        Ok(())
    }
}
