//! Qualifies persisted certificate evidence before recovery publishes a paired state.

use super::*;
use crate::concrete_state_projection::FinalChainConcreteProjectionVersion;

impl BoundConsensusApplication {
    /// Qualifies durable recovery before the factory exposes any application client.
    #[doc(hidden)]
    pub fn recover_existing_publication(
        selected: &rustaxa_config::SelectedProductionConfig,
        storage: &Arc<Storage>,
        owner: &ApplicationOwner,
        concrete: &mut ConcreteStateLifecycle,
    ) -> Result<Option<u64>> {
        ensure!(owner.is_for(storage), "PRODUCTION_RECOVERY_FOREIGN_OWNER");
        let read = owner.try_read(READ_WAIT)?;
        let Some(intent) = storage.pending_certified_intent()? else {
            return Ok(None);
        };
        let binding = Rlp::new(intent.binding());
        let field_count = binding.item_count()?;
        ensure!(
            matches!(field_count, 8 | 9),
            "PRODUCTION_RECOVERY_BINDING_VERSION"
        );
        let version: u8 = binding.val_at(0)?;
        let logical_projection = match (version, field_count, intent.has_logical_effects()) {
            (1, 8, false) => None,
            (2, 9, true) => {
                let raw = binding.at(8)?;
                ensure!(
                    raw.item_count()? == 3,
                    "PRODUCTION_RECOVERY_BINDING_VERSION"
                );
                let projection = intent.projection_hash()?;
                ensure!(
                    raw.val_at::<Vec<u8>>(0)? == projection,
                    "PRODUCTION_RECOVERY_PROJECTION_HASH_MISMATCH"
                );
                let (prior_provenance, next_provenance) = intent.provenance_digests();
                ensure!(
                    raw.val_at::<Vec<u8>>(1)? == prior_provenance
                        && raw.val_at::<Vec<u8>>(2)? == next_provenance,
                    "PRODUCTION_RECOVERY_PROVENANCE_HASH_MISMATCH"
                );
                Some(LogicalProjectionBinding {
                    projection,
                    prior_provenance,
                    next_provenance,
                })
            }
            _ => bail!("PRODUCTION_RECOVERY_BINDING_VERSION"),
        };
        let bootstrap = crate::production_bootstrap::application_bootstrap_from_selected(selected)?;
        exact_status(
            storage,
            StatusField::DbMajorVersion,
            u64::from(bootstrap.schema_major),
        )?;
        exact_status(
            storage,
            StatusField::DbMinorVersion,
            u64::from(bootstrap.schema_minor),
        )?;
        bootstrap::concrete_root_policy_present(storage).context("PRODUCTION_STATUS_MISMATCH")?;
        ensure!(
            storage
                .final_chain()
                .external_evm_pending_publication_raw()?
                .is_none(),
            "PRODUCTION_RECOVERY_LEGACY_PUBLICATION_CONFLICT"
        );
        ensure!(
            storage.metadata().genesis_hash()?.as_deref()
                == Some(bootstrap.storage_genesis_hash.as_bytes()),
            "PRODUCTION_RECOVERY_GENESIS"
        );
        let genesis_raw = storage
            .final_chain()
            .block_header_raw(0)?
            .context("PRODUCTION_RECOVERY_GENESIS_HEADER")?;
        let genesis =
            StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&genesis_raw))?
                .state_root;
        let input = &bootstrap.final_chain;
        let final_chain = FinalChain::new_with_genesis_state_root_and_ficus_activation(
            Arc::clone(storage),
            input.block_gas_limit,
            input.genesis_timestamp,
            genesis,
            true,
            input.genesis_accounts.clone(),
            input.genesis_validators.clone(),
            input.genesis_dpos.clone(),
            input.rewards.clone(),
            bootstrap.consensus.pbft.ficus_activation_period.into(),
        )?;
        let observed = concrete.observation()?;
        let final_chain = if observed.imported_anchor.is_some() {
            final_chain.with_imported_state(intent.recovery_reader_source(concrete)?)?
        } else {
            final_chain
        };
        let configuration = crate::ExecutionConfiguration::capture(
            storage,
            bootstrap.storage_genesis_hash,
            &final_chain,
            &bootstrap.consensus,
            input.bridge_contract_address,
        )?;
        let production = ProductionConfiguration::new(
            &configuration,
            &ProductionAdmissionPolicy::from_selected(selected),
        );
        let schedule = PbftExecutionSchedule::new(
            bootstrap.consensus.pbft.network_identity.chain_id,
            bootstrap.storage_genesis_hash.0,
            production.digest(),
            None,
        );
        check_rule_binding(storage, &schedule)?;
        ensure!(
            binding.val_at::<Vec<u8>>(1)? == bootstrap.storage_genesis_hash.as_bytes()
                && binding.val_at::<Vec<u8>>(2)? == production.digest()
                && binding.val_at::<Vec<u8>>(3)? == schedule.digest()
                && storage.metadata().pbft_execution_schedule_raw()?.is_none(),
            "PRODUCTION_RECOVERY_CONFIGURATION_OR_SCHEDULE"
        );
        let block: Vec<u8> = binding.val_at(4)?;
        let link = rustaxa_types::pbft::PbftBlockLink::try_from(SignedPbftBlockRlp::new(&block))?;
        let head = load_persisted_pbft_chain_head_identity(storage)?
            .context("PRODUCTION_RECOVERY_PBFT_HEAD")?;
        ensure!(
            read_committed_identity(storage)? == intent.prior_committed()
                && head.size == intent.prior_committed().period.as_u64()
                && link.period == intent.next_identity()?.period.as_u64()
                && link.prev_block_hash == head.last_pbft_block_hash,
            "PRODUCTION_RECOVERY_HEAD_LINEAGE"
        );
        ensure!(
            observed.identity == intent.prior_database_identity()
                && observed.identity.chain_id
                    == concrete_chain_config_identity(bootstrap.storage_genesis_hash),
            "PRODUCTION_RECOVERY_PAIRING"
        );
        let pairing = storage
            .final_chain()
            .concrete_state_pairing_raw()?
            .context("PRODUCTION_RECOVERY_PAIRING_MISSING")?;
        let mut expected = RlpStream::new_list(4);
        expected
            .append(&1_u64)
            .append(&bootstrap.storage_genesis_hash.as_bytes())
            .append(&observed.identity.database_id.as_slice())
            .append(&observed.identity.chain_id.as_slice());
        ensure!(
            expected.out().as_ref() == pairing,
            "PRODUCTION_RECOVERY_PAIRING_MISMATCH"
        );
        let encoded: Vec<u8> = binding.val_at(6)?;
        let cert = Rlp::new(&encoded);
        let round: u64 = binding.val_at(5)?;
        ensure!(
            cert.item_count()? == 10
                && cert.val_at::<Vec<u8>>(0)? == b"rustaxa-verified-certificate-context"
                && cert.val_at::<u8>(1)? == 2
                && cert.val_at::<u64>(2)? == link.period
                && cert.val_at::<u64>(3)? == round
                && cert.val_at::<H256>(4)? == link.block_hash,
            "PRODUCTION_RECOVERY_CERTIFICATE_IDENTITY"
        );
        ensure!(
            encoded.len() <= 16 * 1024 * 1024
                && cert.at(6)?.item_count()? > 0
                && cert.at(6)?.item_count()? <= 65536,
            "PRODUCTION_RECOVERY_CERTIFICATE_LIMIT"
        );
        let request_digest: Vec<u8> = binding.val_at(7)?;
        let request_hash: [u8; 32] = request_digest
            .as_slice()
            .try_into()
            .map_err(|_| anyhow::anyhow!("PRODUCTION_RECOVERY_REQUEST_PLAN_MISMATCH"))?;
        let projection_version = if logical_projection.is_some() {
            FinalChainConcreteProjectionVersion::LogicalEffects
        } else {
            FinalChainConcreteProjectionVersion::TrieRoots
        };
        ensure!(
            projection_version.plan_hash(request_hash) == intent.plan_hash()?,
            "PRODUCTION_RECOVERY_REQUEST_PLAN_MISMATCH"
        );
        let mut canonical = RlpStream::new_list(field_count);
        canonical
            .append(&version)
            .append(&bootstrap.storage_genesis_hash.as_bytes())
            .append(&production.digest().as_slice())
            .append(&schedule.digest().as_slice())
            .append(&block)
            .append(&round)
            .append(&encoded)
            .append(&request_digest);
        if let Some(logical_projection) = logical_projection {
            logical_projection.append(&mut canonical);
        }
        ensure!(
            canonical.out().as_ref() == intent.binding(),
            "PRODUCTION_RECOVERY_BINDING_NONCANONICAL"
        );
        let mut voters = std::collections::BTreeSet::new();
        let mut records = Vec::new();
        for raw in cert.at(6)?.iter() {
            let vote_rlp: Vec<u8> = raw.as_val()?;
            let vote = crate::pbft_vote_validation::inspect_canonical_pbft_vote(&vote_rlp)?;
            ensure!(
                vote.signature_valid
                    && vote.block_hash == link.block_hash
                    && vote.period == link.period
                    && vote.round == round
                    && vote.step == cert.val_at::<u64>(5)?
                    && vote.vote_type == PbftVoteType::Cert
                    && vote.has_embedded_weight
                    && voters.insert(vote.recovered_voter),
                "PRODUCTION_RECOVERY_CERTIFICATE_SOURCE"
            );
            records.push(crate::pbft_vote_payload::PbftVotePayloadRecord {
                hash: vote.vote_hash,
                vote_rlp,
            });
        }
        ensure!(
            !records.is_empty() && records.len() <= 65536,
            "PRODUCTION_RECOVERY_CERTIFICATE_COUNT"
        );
        let policy = transition_preparation::TransitionPolicy::new(&bootstrap)?;
        let checked = qualify_certificate_from_chain(
            &final_chain,
            &policy,
            head.size,
            link.period,
            &records,
        )?;
        ensure!(
            checked == cert.val_at::<Vec<u8>>(9)?,
            "PRODUCTION_RECOVERY_CERTIFICATE_NATIVE_FACTS"
        );
        let advanced = owner.recover_certified_state(read, concrete, intent)?;
        Ok(advanced.then_some(link.period))
    }
}
