//! Executes FinalChain tasks and drives retained finalization reports.

use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct NativeFinalChainAccountFact {
    address: [u8; 20],
    pub(super) found: bool,
    pub(super) nonce: Vec<u8>,
    pub(super) balance: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct NativeFinalChainAccountFacts {
    observed_block: u64,
    pub(super) accounts: Vec<NativeFinalChainAccountFact>,
}

impl ConsensusApplicationRuntime {
    pub(crate) fn proposal_period_dag_level_update(
        &self,
        anchor_rlp: &[u8],
    ) -> Result<crate::FinalChainProposalPeriodDagLevelUpdate> {
        if anchor_rlp.is_empty() {
            return Ok(crate::FinalChainProposalPeriodDagLevelUpdate::default());
        }
        let anchor = rustaxa_types::DagBlock::try_from(
            rustaxa_types::codec::rlp::dag::DagBlockRlp::new(anchor_rlp),
        )?;
        Ok(crate::FinalChainProposalPeriodDagLevelUpdate {
            has_update: true,
            level: anchor
                .level
                .checked_add(self.max_levels_per_period)
                .context("FINAL_CHAIN_PROPOSAL_PERIOD_LEVEL_OVERFLOW")?,
        })
    }

    pub(crate) fn execute_final_chain_task<E: ConsensusExecutionPort>(
        &self,
        pbft: &PbftService,
        final_chain: &FinalChain,
        request: EvmFinalizationRequest,
        evm: &E,
    ) -> Result<crate::FinalChainApplicationExecutionReport> {
        self.composition
            .require_execution_plan("period execution and publication")?;
        let execution_request =
            crate::pbft_application_finalization::final_chain_execution_request_from_period_data(
                &request.period_data_rlp,
                &request.previous_cert_vote_rlps,
                &request.previous_cert_vote_weights,
                request.blocks_per_year,
                {
                    let _operation = self.composition.callback()?;
                    final_chain.block_gas_limit()
                },
            )?;
        let period = rustaxa_types::PbftBlockMetadata::try_from(
            rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp::new(
                &execution_request.pbft_block_rlp,
            ),
        )?
        .period;
        let period: rustaxa_types::FinalChainBlockNumber = period.into();
        let expected_next = {
            let _operation = self.composition.mutation()?;
            final_chain.committed_state_descriptor()
        }?
        .period
        .checked_next()
        .context("FINAL_CHAIN_RUNTIME_PRIOR_PERIOD_OVERFLOW")?;
        ensure!(
            period == expected_next,
            "FINAL_CHAIN_RUNTIME_NON_CONSECUTIVE_PERIOD: expected {}, requested {}",
            expected_next.as_u64(),
            period.as_u64()
        );
        {
            let __scope_arg_0_1 = &request.period_data_rlp;
            let __scope_arg_0_0 = period;
            let _operation = self.composition.mutation()?;
            final_chain.ensure_period_data(__scope_arg_0_0, __scope_arg_0_1)
        }?;
        let proposal_period_update =
            self.proposal_period_dag_level_update(&request.anchor_block_rlp)?;
        let (ficus_activation, pillar_interval) = {
            let _operation = self.composition.callback()?;
            pbft.pillar_schedule()
        };
        let system_period = period
            .as_u64()
            .checked_add({
                let _operation = self.composition.callback()?;
                final_chain.dpos_delegation_delay()
            })
            .context("FINAL_CHAIN_SYSTEM_PERIOD_OVERFLOW")?;
        let first_pillar_period = if ficus_activation == 0 {
            pillar_interval
        } else {
            ficus_activation
        };
        let is_pillar_block_period = ficus_activation != u64::MAX
            && pillar_interval > 0
            && system_period >= first_pillar_period
            && system_period % pillar_interval == 0;
        crate::execute_final_chain_application_task(
            final_chain,
            execution_request,
            proposal_period_update,
            is_pillar_block_period,
            self.bridge_contract_address,
            evm,
        )
    }

    pub(super) fn load_account_facts(
        &self,
        addresses: Vec<[u8; 20]>,
        final_chain: &FinalChain,
    ) -> Result<NativeFinalChainAccountFacts> {
        let observed_block = {
            let _operation = self.composition.mutation()?;
            final_chain.last_block_number_typed()
        }?;
        if let ApplicationComposition::Production(scope) = &self.composition {
            let records = scope.account_records(observed_block, &addresses)?;
            let accounts = addresses
                .into_iter()
                .zip(records)
                .map(|(address, record)| match record {
                    Some(row) => NativeFinalChainAccountFact {
                        address,
                        found: true,
                        nonce: row.account.nonce.to_bytes(),
                        balance: row.account.balance.value().to_bytes_be(),
                    },
                    None => NativeFinalChainAccountFact {
                        address,
                        found: false,
                        nonce: Vec::new(),
                        balance: Vec::new(),
                    },
                })
                .collect();
            return Ok(NativeFinalChainAccountFacts {
                observed_block: observed_block.as_u64(),
                accounts,
            });
        }
        let accounts = addresses
            .into_iter()
            .map(|address| {
                let account = {
                    let __scope_arg_0_1 = address;
                    let __scope_arg_0_0 = observed_block;
                    let _operation = self.composition.mutation()?;
                    final_chain.account_at_block(__scope_arg_0_0, __scope_arg_0_1)
                }?;
                Ok(match account {
                    Some(account) => NativeFinalChainAccountFact {
                        address,
                        found: true,
                        nonce: account.nonce.to_bytes(),
                        balance: account.balance.to_snapshot_bytes(),
                    },
                    None => NativeFinalChainAccountFact {
                        address,
                        found: false,
                        nonce: Vec::new(),
                        balance: Vec::new(),
                    },
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(NativeFinalChainAccountFacts {
            observed_block: observed_block.as_u64(),
            accounts,
        })
    }

    /// Composes one pillar anchor from native FinalChain state and the exact
    /// bridge-contract facts supplied by the concrete EVM leaf.
    ///
    /// Header/state-root and DPoS snapshots never cross CXX. The host observes
    /// only `period` and returns bridge root/epoch; missing native rows, corrupt
    /// RLP, or report identity mismatches fail before protocol state advances.
    pub(super) fn load_pillar_anchor_state<E: ConsensusExecutionPort>(
        &self,
        effect_id: ConsensusEffectId,
        period: u64,
        pillar_block_period: u64,
        signer_addresses: Vec<[u8; 20]>,
        final_chain: &FinalChain,
        evm: &E,
    ) -> Result<PillarAnchorStateReport> {
        let mut report = evm.load_pillar_anchor_state(&PillarAnchorStateRequest {
            effect_id,
            period,
            pillar_block_period,
            signer_addresses: signer_addresses.clone(),
        })?;
        self.validate_report(effect_id, report.effect_id)?;
        if !report.succeeded {
            return Ok(report);
        }

        let block_header_rlp = {
            let __scope_arg_0_0 = period.into();
            let _operation = self.composition.mutation()?;
            final_chain.block_header(__scope_arg_0_0)
        }?
        .context("PILLAR_ANCHOR_HEADER_MISSING")?;
        let state_root = Rlp::new(&block_header_rlp)
            .val_at::<ethereum_types::H256>(3)
            .context("PILLAR_ANCHOR_STATE_ROOT_DECODE")?;
        report.block_header_rlp = block_header_rlp;
        report.state_root = state_root.into();
        report.validator_vote_counts = {
            let __scope_arg_0_0 = pillar_block_period.into();
            let _operation = self.composition.mutation()?;
            final_chain.dpos_validators_eligible_vote_counts(__scope_arg_0_0)
        }?
        .into_iter()
        .map(|count| PillarAnchorValidatorVoteCount {
            address: count.address,
            vote_count: count.vote_count,
        })
        .collect();
        report.signer_vote_counts = signer_addresses
            .into_iter()
            .map(|address| {
                let __scope_arg_0_1 = address;
                let __scope_arg_0_0 = pillar_block_period.into();
                let _operation = self.composition.mutation()?;
                final_chain.dpos_eligible_vote_count(__scope_arg_0_0, __scope_arg_0_1)
            })
            .collect::<Result<Vec<_>>>()?;
        report.total_eligible_vote_count = {
            let __scope_arg_0_0 = pillar_block_period.into();
            let _operation = self.composition.mutation()?;
            final_chain.dpos_eligible_total_vote_count(__scope_arg_0_0)
        }?;
        Ok(report)
    }

    /// Publishes one already-committed pillar block to the public observer.
    ///
    /// Persistence and native finalized state have already been acknowledged
    /// before this method receives the event. Observer unavailability,
    /// rejection, or a malformed acknowledgement therefore cannot roll back or
    /// fail consensus; the event leaf is deliberately best effort.

    pub(super) fn drive_application_finalization<E, S, T, O>(
        &self,
        generation: u64,
        request: &PbftApplicationFinalizationRequest,
        mut step: PbftApplicationFinalizationStep,
        services: ConsensusRuntimeServices<'_>,
        ports: FinalizationPorts<'_, S, T, E, O>,
    ) -> Result<bool>
    where
        E: ConsensusExecutionPort,
        S: ConsensusSigningPort,
        T: ConsensusTransportPort,
        O: ConsensusObserverPort,
    {
        self.composition
            .require_execution_plan("certified transition plan")?;
        let ConsensusRuntimeServices {
            pbft,
            dag,
            final_chain,
        } = services;
        let FinalizationPorts {
            signer,
            transport,
            evm,
            observer,
        } = ports;

        loop {
            step = match step {
                PbftApplicationFinalizationStep::Complete(_) => return Ok(true),
                PbftApplicationFinalizationStep::Rejected { .. } => return Ok(false),
                PbftApplicationFinalizationStep::AccountFacts(effect) => {
                    let report = self.load_account_facts(effect.addresses.clone(), final_chain)?;
                    report_pbft_application_finalization_account_facts(
                        pbft,
                        dag,
                        final_chain,
                        request,
                        &effect,
                        PbftApplicationAccountFactsReport {
                            cursor: effect.cursor,
                            succeeded: true,
                            observed_block: report.observed_block,
                            accounts: report
                                .accounts
                                .into_iter()
                                .map(|account| PbftApplicationAccountFact {
                                    address: account.address,
                                    found: account.found,
                                    nonce: ethereum_types::U256::from_big_endian(&account.nonce)
                                        .to_big_endian(),
                                })
                                .collect(),
                            error_code: String::new(),
                        },
                    )?
                }
                PbftApplicationFinalizationStep::PillarAnchor(effect) => {
                    let id = self.next_effect(generation)?;
                    let signer_addresses = self
                        .signing_identities
                        .iter()
                        .map(|identity| identity.address)
                        .collect();
                    let report = self.load_pillar_anchor_state(
                        id,
                        effect.period,
                        effect.pillar_block_period,
                        signer_addresses,
                        final_chain,
                        evm,
                    )?;
                    let succeeded = report.succeeded;
                    let failure = report.error_code.clone();
                    let identities = self
                        .signing_identities
                        .iter()
                        .map(|identity| (identity.wallet_index, identity.address))
                        .collect::<Vec<_>>();
                    let next = report_pbft_application_finalization_pillar_anchor(
                        pbft,
                        dag,
                        final_chain,
                        request,
                        &identities,
                        PbftApplicationPillarAnchorReport {
                            cursor: effect.cursor,
                            succeeded: report.succeeded,
                            block_header_rlp: report.block_header_rlp,
                            state_root: report.state_root,
                            bridge_root: report.bridge_root,
                            bridge_epoch: report.bridge_epoch,
                            validator_vote_counts: report
                                .validator_vote_counts
                                .into_iter()
                                .map(|count| crate::pillar_chain::PillarValidatorVoteCount {
                                    address: count.address.into(),
                                    vote_count: count.vote_count,
                                })
                                .collect(),
                            signer_vote_counts: report.signer_vote_counts,
                            total_eligible_vote_count: report.total_eligible_vote_count,
                            error_code: report.error_code,
                        },
                    )?;
                    ensure!(
                        succeeded,
                        "CONSENSUS_RUNTIME_PILLAR_ANCHOR_FAILED: {failure}"
                    );
                    next
                }
                PbftApplicationFinalizationStep::PillarSign(signing) => {
                    let signature = self.sign_digest(
                        generation,
                        signing.draft.wallet_index,
                        signing.draft.digest.0,
                        signer,
                    )?;
                    report_pbft_application_finalization_pillar_signature(
                        pbft,
                        dag,
                        final_chain,
                        request,
                        signing,
                        signature,
                    )?
                }
                PbftApplicationFinalizationStep::PillarGossip(gossip) => {
                    let id = self.next_effect(generation)?;
                    let report = {
                        let __scope_arg_0_0 = &GossipPillarVoteRequest {
                            effect_id: id,
                            pillar_vote_rlp: gossip.pillar_vote_rlp.clone(),
                            rebroadcast: false,
                        };
                        self.composition
                            .callback()
                            .and_then(|_operation| transport.gossip_pillar_vote(__scope_arg_0_0))
                    }?;
                    self.validate_report(id, report.effect_id)?;
                    let succeeded = report.succeeded;
                    let failure = report.error_code.clone();
                    let next = report_pbft_application_finalization_pillar_gossip(
                        pbft,
                        dag,
                        final_chain,
                        request,
                        gossip,
                        crate::pbft_application_finalization::PbftApplicationPillarGossipReport {
                            succeeded: report.succeeded,
                            status: u8::from(!report.succeeded),
                            error_code: report.error_code,
                        },
                    )?;
                    ensure!(
                        succeeded,
                        "CONSENSUS_RUNTIME_PILLAR_GOSSIP_FAILED: {failure}"
                    );
                    next
                }
                PbftApplicationFinalizationStep::Evm(effect) => {
                    let report = self.execute_final_chain_task(
                        pbft,
                        final_chain,
                        EvmFinalizationRequest {
                            effect_id: ConsensusEffectId::default(),
                            period_data_rlp: effect.period_data_rlp,
                            previous_cert_vote_rlps: effect.previous_cert_vote_rlps,
                            previous_cert_vote_weights: Vec::new(),
                            finalized_dag_hashes: effect.finalized_dag_hashes,
                            blocks_per_year: effect.blocks_per_year,
                            synchronous: effect.synchronous,
                            anchor_block_rlp: effect.anchor_block_rlp,
                        },
                        evm,
                    )?;
                    let succeeded = report.error_code.is_empty();
                    let failure = report.error_code.clone();
                    if succeeded {
                        self.observe_finalized_block(generation, &report, observer);
                    }
                    let next = report_pbft_application_finalization_evm(
                        pbft,
                        dag,
                        final_chain,
                        request,
                        PbftApplicationEvmReport {
                            cursor: effect.cursor,
                            succeeded,
                            status: report.status,
                            last_block_number: report.period.as_u64(),
                            error_code: report.error_code,
                        },
                    )?;
                    ensure!(
                        succeeded,
                        "CONSENSUS_RUNTIME_FINALIZATION_FAILED: {failure}"
                    );
                    next
                }
            };
        }
    }
}
