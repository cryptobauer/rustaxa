//! Runs signed transactions through the production EVM and native journal at a retained root.
use super::*;
use rustaxa_consensus::native_projection_context::{
    FinalChainLifecycleEvent, FinalChainNativeProjectionContext,
};
use rustaxa_consensus::{FinalChain, FinalChainGenesisAllocation};
use rustaxa_evm::journal::ExecutionJournal;
use rustaxa_storage::ConcreteExecutionProbeView;
use rustaxa_storage::{Column, ConcreteCheckpointReaders, ConcreteExecutionProbe, Config, Storage};
use rustaxa_types::{FinalChainRewardsConfig, GenesisDposConfig};
use std::{path::Path, sync::Arc};

pub(super) struct ReplayBlock {
    pub parent: ConcreteStateIdentity,
    pub delayed: ConcreteStateIdentity,
    pub dpos: GenesisDposConfig,
    pub rewards: FinalChainRewardsConfig,
    pub ficus: FinalChainBlockNumber,
}

impl PeriodState for ConcreteExecutionProbe {
    type View<'a> = ConcreteExecutionProbeView<'a>;
    fn view(&self) -> Result<Self::View<'_>> {
        Ok(self.imported_replay_view()?)
    }
    fn records_lifecycle(&self) -> bool {
        true
    }
    fn apply_phase(&mut self, delta: ConcreteObserverPhaseDelta) -> Result<()> {
        Ok(self.prepare_observer_phase(delta)?)
    }
}

impl ReplayBlock {
    #[allow(
        clippy::too_many_arguments,
        reason = "Keep the input roots, envelope rules and EVM profile explicit for replay."
    )]
    pub(super) fn replay(
        &self,
        state_db: &Path,
        head: ConcreteStateIdentity,
        block: &ExecutionBlockContext,
        transactions: &[Vec<u8>],
        profile: ExecutionProfile,
        cornus: bool,
        credit_fees: bool,
    ) -> Result<(ConcreteStateIdentity, Vec<PeriodTransactionOutput>)> {
        ensure!(
            self.parent.period.checked_next() == Some(block.period),
            "Replay parent mismatch"
        );
        let (source, checkpoints) = ConcreteCheckpointReaders::historical_replay_fixture(
            state_db,
            head,
            self.parent,
            self.delayed,
        )?;
        let scratch = tempfile::tempdir()?;
        let primary = Arc::new(Storage::new(Config::new(scratch.path().to_owned()))?);
        let chain = FinalChain::new_with_rewards_config_and_ficus_activation(
            primary.clone(),
            block.gas_limit,
            0,
            FinalChainGenesisAllocation {
                accounts: vec![],
                validators: vec![],
            },
            self.dpos.clone(),
            self.rewards.clone(),
            self.ficus,
        )?
        .with_correction_stage(profile.correction_stage());
        let mut batch = primary.create_write_batch();
        primary.batch_put_raw(
            &mut batch,
            Column::FinalChainMeta,
            &1_u32.to_le_bytes(),
            &self.parent.period.as_u64().to_le_bytes(),
        )?;
        // Only the state-root field of these scratch headers participates in native capture.
        for identity in [self.parent, self.delayed] {
            let mut header = rlp::RlpStream::new_list(7);
            let zero_hash = [0; 32];
            header
                .append(&zero_hash.as_slice())
                .append(&identity.state_root.as_slice())
                .append(&zero_hash.as_slice())
                .append(&zero_hash.as_slice())
                .append(&[0; 256].as_slice())
                .append(&0u64)
                .append(&0u64);
            primary.batch_put_raw(
                &mut batch,
                Column::FinalChainBlkByNumber,
                &identity.period.as_u64().to_le_bytes(),
                &header.out(),
            )?;
        }
        let mut pairing = rlp::RlpStream::new_list(4);
        pairing
            .append(&1u32)
            .append(&[1; 32].as_slice())
            .append(&[2; 32].as_slice())
            .append(&[3; 32].as_slice());
        primary.batch_put_raw(
            &mut batch,
            Column::FinalChainMeta,
            b"rustaxa:concrete_state_pairing:v1",
            &pairing.out(),
        )?;
        primary.commit_write_batch_with_sync(batch, false)?;
        let mut probe = ConcreteExecutionProbe::open_read_only(state_db, head, self.parent)?;
        prepare_native_code(&mut probe, |empty| {
            chain.native_code_updates(block.period, empty)
        })?;
        let (session, rewards_plan) = chain.historical_replay_fixture(source, checkpoints)?;
        let mut native = PreparedNativeExecutionPort::new(session);
        let classify = |_: FinalChainBlockNumber, address: [u8; 20]| {
            address[..19] == [0; 19]
                && (address[19] == 0xfe
                    || address[19] == 0xee && block.period >= self.rewards.magnolia_period)
        };
        let outcome = execute_transaction_stream(
            &mut probe,
            &mut native,
            block,
            profile,
            cornus,
            credit_fees,
            transactions
                .iter()
                .map(|bytes| (bytes.as_slice(), LegacyInputKind::Signed)),
            &Hashes(|_| anyhow::bail!("Block hash unavailable in native fixture")),
            &Natives(classify, profile, true),
            &Natives(classify, profile, false),
            &mut (),
        )?;
        let PeriodKernelOutcome::Completed(results) = outcome else {
            anyhow::bail!("Malformed slashing proof in fixture")
        };
        let mut journal =
            ExecutionJournal::new_with_correction_stage(probe.view()?, profile.correction_stage());
        let (native, invocations, rewards) = native.finish(rewards_plan, &journal)?;
        let receipts = results
            .iter()
            .map(prepared::lifecycle_receipt)
            .collect::<Result<Vec<_>>>()?;
        let retained_input = receipts
            .iter()
            .flat_map(|receipt| &receipt.events)
            .any(|event| matches!(event, FinalChainLifecycleEvent::NativeInputChanged { .. }));
        if retained_input {
            let [output] = results.as_slice() else {
                anyhow::bail!("Historical registration requires its settled transaction view")
            };
            let view = probe.view()?;
            let mut effect = FinalChainConcreteTransactionEffect::default();
            for slot in &output.raw_slots {
                let value = match view.native_storage(slot.address, ConcreteStorageKey(slot.key))? {
                    ConcreteRead::Present(bytes) => bytes,
                    ConcreteRead::Tombstone | ConcreteRead::Absent => Vec::new(),
                };
                effect.storage.push(FinalChainConcreteStorageProjection {
                    contract: slot.address,
                    key: slot.key,
                    value,
                });
            }
            for address in output
                .raw_slots
                .iter()
                .map(|slot| slot.address)
                .collect::<BTreeSet<_>>()
            {
                let raw_account_rlp = match view.account(address)? {
                    ConcreteRead::Present(row) => row.physical_rlp,
                    _ => Vec::new(),
                };
                effect.accounts.push(FinalChainConcreteAccountProjection {
                    address,
                    raw_account_rlp,
                });
            }
            let projection = FinalChainConcreteStateProjection {
                version: Default::default(),
                transaction_effects: vec![effect],
                invocations: output
                    .native
                    .iter()
                    .map(project_native_invocation)
                    .collect(),
                ..Default::default()
            };
            let context = FinalChainNativeProjectionContext {
                request_id: [0; 32],
                projection_hash: [0; 32],
                invocations,
                rewards,
                lifecycle: receipts,
            };
            native.verify_historical_native_transactions(&projection, &context)?;
        }
        journal.apply_native_account_mutations(&crate::native::ordinary_mutations(
            &native.rewards().account_mutations,
        ))?;
        for mutation in crate::native::raw_mutations(&native.rewards().raw_mutations)? {
            ensure!(
                journal.raw_storage(mutation.address, mutation.key)? == mutation.expected,
                "EndBlock raw storage mismatch"
            );
            journal.set_raw_storage(mutation.address, mutation.key, mutation.operation)?;
        }
        let settled = journal.settle_transaction()?;
        drop(journal);
        probe.apply_phase(settlement_delta(settled.writes))?;
        Ok((probe.identity()?, results))
    }
}
