//! Integration-only fixtures for certified and scheduled application execution.

use super::*;
use k256::ecdsa::SigningKey;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use rustaxa_storage::ConcreteStateLifecycle;
use tiny_keccak::{Hasher, Keccak};

mod setup;

pub use setup::{
    prepare_disposable_bridge_fixture, prepare_disposable_native_fixture,
    signed_fixture_bridge_creation, signed_fixture_transaction,
};

impl BoundConsensusApplication {
    /// Admits remote test inputs through the real native certificate service.
    pub fn integration_admit_current_certificate(
        &self,
        block_rlp: &[u8],
        votes: Vec<Vec<u8>>,
    ) -> Result<()> {
        let _action = self.source.mutation()?;
        let link = rustaxa_types::pbft::PbftBlockLink::try_from(
            rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp::new(block_rlp),
        )?;
        let step = self.core.pbft.begin_pbft_sync_cert_bundle(
            &self.core.final_chain,
            link.period,
            link.block_hash,
            votes,
            || Ok(Vec::new()),
        )?;
        ensure!(
            step.action == crate::pbft_service::PbftSyncCertBundleAction::Accepted
                && step.error_code.is_empty()
                && !step.weighted_vote_rlps.is_empty()
                && step.total_weight >= step.two_t_plus_one
                && step.two_t_plus_one > 0,
            "PRODUCTION_TEST_CERTIFICATE_ADMISSION: {step:?}"
        );
        Ok(())
    }

    /// Sets the proposed-cache input for the closed finalization route test.
    /// This setup does not prove proposal admission.
    pub fn integration_retain_finalization_candidate(&self, block_rlp: &[u8]) -> Result<()> {
        let _action = self.source.mutation()?;
        let link = rustaxa_types::pbft::PbftBlockLink::try_from(
            rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp::new(block_rlp),
        )?;
        self.core
            .pbft
            .publish_proposed_block_effect(block_rlp.to_vec())?;
        self.core
            .pbft
            .mark_proposed_block_valid(link.period, link.block_hash)
    }

    /// Installs explicit unchecked retained input before the test baseline.
    /// This does not model network admission or grant certificate authority.
    pub fn integration_retain_certificate_test_input(
        &self,
        canonical: &[u8],
        weight: u64,
        transplant: Option<(u64, [u8; 32])>,
    ) -> Result<()> {
        let _action = self.source.mutation()?;
        let raw = if let Some((round, secret)) = transplant {
            let input = crate::pbft_vote_validation::inspect_canonical_pbft_vote(canonical)?;
            let mut sortition = RlpStream::new_list(4);
            sortition
                .append(&input.period)
                .append(&round)
                .append(&input.step)
                .append(&input.vrf_proof.as_slice());
            let sortition = sortition.out().to_vec();
            let hash = crate::pbft_vote_validation::legacy_pbft_vote_signing_hash(
                input.block_hash,
                &sortition,
            );
            let (signature, recovery) =
                SigningKey::from_slice(&secret)?.sign_prehash(hash.as_bytes())?;
            let mut signature = signature.to_bytes().to_vec();
            signature.push(recovery.to_byte());
            let mut vote = RlpStream::new_list(3);
            vote.append(&input.block_hash)
                .append(&sortition)
                .append(&signature);
            vote.out().to_vec()
        } else {
            canonical.to_vec()
        };
        let weighted = crate::pbft_vote_payload::build_weighted_pbft_vote_payload(&raw, weight)?;
        self.core
            .pbft
            .integration_retain_certificate_input(weighted.vote_rlp)
    }

    /// Exercises the live proposal proof checks in both vote scopes.
    pub fn integration_check_proposal_vote(
        &self,
        proof: &CheckedProposalExecution,
        block_rlp: &[u8],
        period: u64,
    ) -> Result<(bool, bool)> {
        let source = &self.source;
        let services = crate::consensus_application_runtime::ConsensusRuntimeServices {
            pbft: &self.core.pbft,
            dag: &self.core.dag_transaction,
            final_chain: &self.core.final_chain,
        };
        let sign = source.check_proposal_vote(
            proof,
            &ApplicationOperationScope::Read(source.read()?),
            block_rlp,
            period,
            false,
            &services,
        )?;
        let admit = source.check_proposal_vote(
            proof,
            &ApplicationOperationScope::Mutation(source, source.mutation()?),
            block_rlp,
            period,
            true,
            &services,
        )?;
        Ok((sign, admit))
    }

    pub fn integration_certificate_input_snapshot(
        &self,
    ) -> Result<crate::pbft_vote_runtime::VerifiedVotesStateSnapshot> {
        let _action = self.source.read()?;
        self.core.pbft.verified_votes_state_snapshot()
    }

    pub fn integration_transition_database_images(
        &self,
    ) -> Result<(
        rustaxa_storage::integration_inspection::DatabaseImage,
        rustaxa_storage::integration_inspection::DatabaseImage,
    )> {
        let action = self.source.read()?;
        action.validate(self)?;
        Ok((
            self.core.storage.integration_database_image()?,
            self.source
                .concrete_state
                .integration_database_image(&action.guard)?,
        ))
    }

    /// Installs canonical functional inputs in this disposable fixture only.
    /// It does not claim that DAG admission or a certificate has passed.
    pub fn integration_transition_candidates(
        &self,
        transactions: &[Vec<u8>],
        secret: [u8; 32],
        timestamp: u64,
    ) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>)> {
        self.integration_make_candidates(transactions, secret, timestamp, false)
    }

    /// Builds fixture candidates with the delayed FinalChain hash checked by the scheduler.
    pub fn integration_scheduled_transition_candidates(
        &self,
        transactions: &[Vec<u8>],
        secret: [u8; 32],
        timestamp: u64,
    ) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>)> {
        self.integration_make_candidates(transactions, secret, timestamp, true)
    }

    fn integration_make_candidates(
        &self,
        transactions: &[Vec<u8>],
        secret: [u8; 32],
        timestamp: u64,
        use_delayed_hash: bool,
    ) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>)> {
        use rustaxa_types::DagBlock;
        let _action = self.source.mutation()?;
        let head = load_persisted_pbft_chain_head_identity(&self.core.storage)?
            .context("fixture PBFT head")?;
        ensure!(
            head.size == read_committed_identity(&self.core.storage)?.period.as_u64(),
            "transition fixture requires matching committed heads"
        );
        let key = SigningKey::from_slice(&secret)?;
        let reward_hashes: Vec<H256> = if head.size == 0 {
            Vec::new()
        } else {
            self.core
                .pbft
                .current_reward_vote_snapshot()?
                .records
                .into_iter()
                .map(|r| r.hash)
                .collect()
        };
        let (mut dag, mut transaction) = self.core.dag_transaction.lock_dag_and_transaction()?;
        let mut hashes = Vec::new();
        for raw in transactions {
            let h = fixture_hash(raw);
            if !transaction.sidecar.contains_non_finalized(h) {
                let count = transaction
                    .sidecar
                    .transaction_count()
                    .checked_add(1)
                    .context("fixture transaction count")?;
                self.core
                    .storage
                    .metadata()
                    .write_status_field(StatusField::TrxCount as u8, count)?;
                transaction.sidecar.set_transaction_count(count);
            }
            transaction.sidecar.insert_non_finalized(h, raw.clone())?;
            self.core.storage.transaction().write(h, raw)?;
            hashes.push(h);
        }
        let mut vdf = RlpStream::new_list(4);
        vdf.append(&vec![0x11_u8; 80])
            .append(&vec![0x22_u8])
            .append(&vec![0x33_u8])
            .append(&1_u16);
        let mut block = DagBlock {
            pivot: dag.state.anchor(),
            level: dag
                .state
                .max_level()
                .checked_add(1)
                .context("fixture DAG level")?,
            timestamp,
            vdf: vdf.out().to_vec(),
            tips: Vec::new(),
            transactions: hashes,
            signature: [0; 65],
            gas_estimation: 63_000,
        };
        let (signature, recovery) = key.sign_prehash(block.signing_hash().as_bytes())?;
        block.signature[..64].copy_from_slice(&signature.to_bytes());
        block.signature[64] = recovery.to_byte();
        let mut raw = RlpStream::new_list(8);
        raw.append(&block.pivot)
            .append(&block.level)
            .append(&block.timestamp)
            .append(&block.vdf)
            .append_list(&block.tips)
            .append_list(&block.transactions)
            .append(&block.signature.as_slice())
            .append(&block.gas_estimation);
        let raw = raw.out().to_vec();
        let facts = crate::dag::dag_manager_block_from_rlp(&raw)?;
        dag.state.add_block(facts.clone())?;
        crate::dag::save_dag_block_to_storage(
            &self.core.storage,
            facts.hash,
            block.level,
            0,
            &raw,
        )?;
        crate::dag::ensure_proposal_period_mapping(
            &self.core.storage,
            block.level,
            dag.state.period(),
        )?;
        let order = dag
            .state
            .compute_order(facts.hash)
            .context("fixture order")?;
        let mut order_bytes = RlpStream::new_list(1);
        order_bytes.begin_list(order.len());
        for hash in order {
            order_bytes.append(&hash);
        }
        let order_hash = fixture_hash(&order_bytes.out());
        let prior_hash = if use_delayed_hash {
            self.core
                .final_chain
                .pbft_final_chain_hash(head.size.checked_add(1).context("fixture period")?)?
                .context("fixture delayed final-chain hash")?
                .to_vec()
        } else {
            self.core
                .final_chain
                .block_hash(head.size.into())?
                .context("fixture final-chain hash")?
        };
        ensure!(prior_hash.len() == 32, "fixture final-chain hash width");
        let period = head.size.checked_add(1).context("fixture period")?;
        let policy = self
            .core
            .pbft
            .value_proposal_admission_request(period, H256::zero());
        let extra = if policy.extra_data_required {
            let mut out = RlpStream::new_list(6);
            out.append(&1_u16)
                .append(&0_u16)
                .append(&0_u16)
                .append(&0_u16)
                .append(&"rustaxa-fixture");
            if policy.pillar_block_required {
                let raw = self.core.pbft.current_pillar_block_rlp()?;
                let block = rustaxa_types::PillarBlock::decode_rlp(&raw)?;
                out.append(&block.hash());
            } else {
                out.append_empty_data();
            }
            Some(out.out().to_vec())
        } else {
            None
        };
        let candidate = |pivot: H256, ordered: H256| -> Result<Vec<u8>> {
            let fields = |out: &mut RlpStream| {
                out.append(&head.last_pbft_block_hash)
                    .append(&pivot)
                    .append(&ordered)
                    .append(&H256::from_slice(&prior_hash))
                    .append(
                        &head
                            .size
                            .checked_add(1)
                            .expect("fixture period was checked"),
                    )
                    .append(&timestamp)
                    .begin_list(reward_hashes.len());
                for hash in &reward_hashes {
                    out.append(hash);
                }
                if let Some(extra) = &extra {
                    out.append(extra);
                }
            };
            let fields_count = 7 + usize::from(extra.is_some());
            let mut unsigned = RlpStream::new_list(fields_count);
            fields(&mut unsigned);
            let (signature, recovery) =
                key.sign_prehash(fixture_hash(&unsigned.out()).as_bytes())?;
            let mut sig = signature.to_bytes().to_vec();
            sig.push(recovery.to_byte());
            let mut signed = RlpStream::new_list(fields_count + 1);
            fields(&mut signed);
            signed.append(&sig);
            Ok(signed.out().to_vec())
        };
        Ok((
            candidate(facts.hash, order_hash)?,
            candidate(H256::zero(), H256::zero())?,
            candidate(facts.hash, H256::repeat_byte(0xa7))?,
        ))
    }
}

fn fixture_hash(bytes: &[u8]) -> H256 {
    let mut hash = Keccak::v256();
    let mut out = [0; 32];
    hash.update(bytes);
    hash.finalize(&mut out);
    H256(out)
}
