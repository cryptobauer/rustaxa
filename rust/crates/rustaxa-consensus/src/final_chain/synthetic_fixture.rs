//! Explicit fixture-only nonzero native/header initialization.
//!
//! Concrete roots must already have been computed from the complete declared
//! logical inventory by the incremental writer. No production execution marker
//! or imported-state adoption capability is created here. Subsequent execution
//! uses the existing application owner and ordinary publication/recovery paths.
use super::*;
use rustaxa_types::concrete_lifecycle::ConcreteStorageSlot;
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStateRead, ConcreteStorageKey};

#[derive(Clone, Debug, Eq, PartialEq)]
struct DonorPolicy {
    genesis_root: H256,
    rewards: FinalChainRewardsConfig,
    amounts: [DposTokenAmount; 4],
    distances: [u64; 7],
    periods: [u64; 5],
    batched: bool,
}

/// Authenticated native state produced by an actual task-owned fixture owner.
/// Fields are private: callers cannot import a Go snapshot or assert flags.
pub struct FinalChainSyntheticDonor {
    source: rustaxa_types::concrete_state::ConcreteStateIdentity,
    snapshot: DposSnapshot,
    snapshot_hash: [u8; 32],
    policy: DonorPolicy,
    raw: BTreeMap<ConcreteStorageSlot, Option<Vec<u8>>>,
    present_accounts: BTreeSet<[u8; 20]>,
}

impl FinalChainSyntheticDonor {
    pub fn source_identity(&self) -> rustaxa_types::concrete_state::ConcreteStateIdentity {
        self.source
    }
    pub fn native_snapshot_hash(&self) -> [u8; 32] {
        self.snapshot_hash
    }
}

impl FinalChain {
    /// Plans bound rewards from explicitly declared synthetic component facts.
    ///
    /// This test-only seam preserves the private planner's head, generation and
    /// request checks and returns its opaque plan unchanged. It does not write
    /// storage, publish a period or authenticate a real-network input bundle.
    #[cfg(feature = "synthetic-fixtures")]
    pub fn plan_synthetic_external_evm_rewards_stats(
        &self,
        request_id: [u8; 32],
        fact: FinalizedRewardsPeriodFact,
    ) -> Result<FinalChainPreparedExternalEvmRewardsStatsPlan> {
        self.plan_external_evm_rewards_stats(request_id, fact)
    }

    fn synthetic_donor_policy(&self) -> DonorPolicy {
        DonorPolicy {
            genesis_root: self.genesis_state_root,
            rewards: self.rewards_config.clone(),
            amounts: [
                self.dpos_eligibility_balance_threshold,
                self.dpos_vote_eligibility_balance_step,
                self.dpos_validator_maximum_stake,
                self.dpos_minimum_deposit,
            ],
            distances: [
                self.dpos_delegation_delay,
                self.dpos_delegation_locking_period,
                self.dpos_cornus_delegation_locking_period,
                self.dpos_cacti_delegation_locking_period,
                u64::from(self.dpos_commission_change_delta),
                u64::from(self.dpos_commission_change_frequency),
                self.dag_vdf_sortition_max_vote_count,
            ],
            periods: [
                self.dpos_cornus_period.as_u64(),
                self.dpos_phalaenopsis_period.as_u64(),
                self.dpos_cacti_period.as_u64(),
                self.ficus_activation_period.as_u64(),
                self.dag_vdf_sortition_total_vote_count_until_period
                    .as_u64(),
            ],
            batched: self.synthetic_batched_lifecycle,
        }
    }

    fn synthetic_donor_era(&self, period: u64) -> Vec<bool> {
        [
            self.rewards_config.fix_redelegate_block_num,
            self.rewards_config.magnolia_period,
            self.rewards_config.phalaenopsis_period,
            self.rewards_config.fix_claim_all_block_num,
            self.rewards_config.aspen_part_one_period,
            self.rewards_config.aspen_part_two_period,
            self.ficus_activation_period,
            self.dpos_cornus_period,
            self.dpos_cacti_period,
        ]
        .iter()
        .map(|boundary| period >= boundary.as_u64())
        .collect()
    }

    /// Captures only an actually finalized, fully paired donor with execution
    /// provenance. No caller-supplied semantic snapshot enters this token.
    pub fn capture_synthetic_fixture_donor(
        &self,
        owner: &rustaxa_storage::ConcreteStateLifecycle,
        proof_reader: &rustaxa_storage::ConcreteStateReader,
        known_history: &BTreeSet<[u8; 32]>,
    ) -> Result<FinalChainSyntheticDonor, anyhow::Error> {
        let observation = owner.observation()?;
        let provenance =
            rustaxa_types::codec::rlp::concrete_lifecycle::decode_concrete_state_provenance(
                &observation.provenance_rlp,
            )?;
        let source = observation.committed;
        anyhow::ensure!(
            observation.identity.chain_id == self.concrete_chain_identity()?
                && observation.pending_marker_rlp.is_empty()
                && self.last_block_number_typed()? == source.period
                && provenance.plan_hash != [0; 32]
                && provenance.projection_hash != [0; 32],
            "SYNTHETIC_DONOR_NOT_EXECUTED_AND_PAIRED"
        );
        let header_raw = self
            .storage
            .final_chain()
            .block_header_raw(source.period.as_u64())?
            .ok_or_else(|| anyhow::anyhow!("SYNTHETIC_DONOR_HEADER_MISSING"))?;
        let header = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&header_raw))?;
        anyhow::ensure!(
            header.state_root.0 == source.state_root,
            "SYNTHETIC_DONOR_HEADER_ROOT"
        );
        let mut snapshot = self.dpos_snapshot_at_finalized_block(source.period)?;
        let encoded = encode_dpos_snapshot_rlp(&snapshot)?;
        anyhow::ensure!(
            self.storage
                .final_chain()
                .dpos_snapshot_raw(source.period.as_u64())?
                .as_deref()
                == Some(encoded.as_slice()),
            "SYNTHETIC_DONOR_NATIVE_SNAPSHOT"
        );
        let reader = owner.prior_reader();
        anyhow::ensure!(
            proof_reader.identity() == source && reader.identity() == source,
            "SYNTHETIC_DONOR_READER_IDENTITY"
        );
        anyhow::ensure!(
            &proof_reader.synthetic_storage_history_prefixes()? == known_history,
            "SYNTHETIC_DONOR_HISTORY_INVENTORY"
        );
        let mut raw = BTreeMap::new();
        for slot in rustaxa_types::codec::rlp::concrete_lifecycle::decode_concrete_storage_catalog(
            &observation.catalog_rlp,
        )? {
            let value = match reader.storage(slot.address, ConcreteStorageKey(slot.key)) {
                Ok(ConcreteRead::Present(value)) if !value.is_empty() => Some(value),
                Ok(ConcreteRead::Absent | ConcreteRead::Tombstone | ConcreteRead::Present(_)) => {
                    None
                }
                Err(
                    error @ rustaxa_types::concrete_state::ConcreteReadError::HistoryUnavailable(_),
                ) => {
                    anyhow::ensure!(
                        !known_history.contains(&rustaxa_storage::storage_version_prefix(
                            slot.address,
                            ConcreteStorageKey(slot.key)
                        )) && matches!(
                            proof_reader
                                .verify_storage_path(slot.address, ConcreteStorageKey(slot.key))?,
                            rustaxa_storage::ConcreteStoragePath::NonMember
                        ),
                        "SYNTHETIC_DONOR_HISTORY_UNAVAILABLE:{error:?}"
                    );
                    None
                }
                Err(error) => return Err(error.into()),
            };
            if value.is_none() {
                anyhow::ensure!(
                    matches!(
                        proof_reader
                            .verify_storage_path(slot.address, ConcreteStorageKey(slot.key))?,
                        rustaxa_storage::ConcreteStoragePath::NonMember
                    ),
                    "SYNTHETIC_DONOR_ABSENCE_PROOF"
                );
            }
            anyhow::ensure!(
                raw.insert(slot, value).is_none(),
                "SYNTHETIC_DONOR_DUPLICATE_SLOT"
            );
        }
        // Full catalog values above are authenticated against the one committed
        // source root, including explicit NonMember proofs for retained absences.
        let bound_rows = raw
            .iter()
            .map(|(slot, value)| ((slot.address, slot.key), value.clone()))
            .collect();
        snapshot = stage_validator_rows_from_authenticated_catalog(
            &snapshot,
            &bound_rows,
            source.period >= self.rewards_config.magnolia_period,
        )?;
        let canonical = canonical_concrete_precompile_storage(
            &snapshot,
            source.period >= self.rewards_config.magnolia_period,
        )?;
        for ((address, key), allowed) in canonical {
            let value = raw
                .get(&ConcreteStorageSlot { address, key })
                .cloned()
                .flatten()
                .unwrap_or_default();
            let mut jail_list = [0; 32];
            jail_list[31] = 2;
            let fresh_jail = address == SLASHING_CONTRACT_ADDRESS
                && key == jail_list
                && value.is_empty()
                && snapshot.slashing_jailed_validators.is_empty()
                && allowed.contains(&vec![0xc0]);
            anyhow::ensure!(
                allowed.contains(&value) || fresh_jail,
                "SYNTHETIC_DONOR_NATIVE_RAW_MISMATCH"
            );
        }
        let present_accounts = self
            .current_account_snapshot()?
            .into_keys()
            .collect::<BTreeSet<_>>();
        for address in &present_accounts {
            anyhow::ensure!(
                matches!(reader.account(*address)?, ConcreteRead::Present(_)),
                "SYNTHETIC_DONOR_ACCOUNT_INVENTORY"
            );
        }
        Ok(FinalChainSyntheticDonor {
            source,
            snapshot,
            snapshot_hash: concrete_storage_key(&[&encoded]),
            policy: self.synthetic_donor_policy(),
            raw,
            present_accounts,
        })
    }
    /// Selects the pinned public Go batched transaction lifecycle in a fixture.
    /// Concrete StateAPI execution remains the default. This is a construction
    /// input, retained separately from durable state and the cleanup timer.
    pub fn configure_synthetic_batched_lifecycle(&mut self) {
        self.synthetic_batched_lifecycle = true;
    }
    /// Binds an exact independently captured pre-Aspen C++ scheduling vector to
    /// one fixture distribution. Runtime processing checks complete membership
    /// and preserves every supplied period occurrence without normalization.
    pub fn configure_synthetic_legacy_distribution_order(
        &self,
        period: u64,
        order: Vec<u64>,
    ) -> Result<(), anyhow::Error> {
        let frequency = rewards_distribution_frequency(
            &self.rewards_config.rewards_distribution_frequency,
            period.into(),
        );
        anyhow::ensure!(
            period < self.rewards_config.aspen_part_one_period.as_u64(),
            "SYNTHETIC_LEGACY_ORDER_SCOPE"
        );
        // Frequency one already has the deterministic current-period singleton.
        // Authenticate that input without installing a fixture order override.
        if frequency == 1 {
            anyhow::ensure!(order == [period], "SYNTHETIC_LEGACY_ORDER_MEMBERSHIP");
            return Ok(());
        }
        anyhow::ensure!(
            frequency > 1 && period.is_multiple_of(u64::from(frequency)),
            "SYNTHETIC_LEGACY_ORDER_SCOPE"
        );
        let unique = order.iter().copied().collect::<BTreeSet<_>>();
        anyhow::ensure!(
            !order.is_empty() && unique.len() == order.len() && unique.last() == Some(&period),
            "SYNTHETIC_LEGACY_ORDER_MEMBERSHIP"
        );
        self.synthetic_legacy_distribution_orders
            .lock()
            .map_err(|_| anyhow::anyhow!("synthetic distribution order lock"))?
            .insert(period, order);
        Ok(())
    }

    /// Pairs one synthetic prehistory coordinate with its concrete reader.
    ///
    /// The first coordinate requires an empty application head; further seed
    /// coordinates must be consecutive. All native state is the independently
    /// configured genesis ledger plus explicit supply/yield rows, checked byte
    /// for byte against the concrete reader. Every ordinary account comes from
    /// that same reader. `present_native_slots` and `present_accounts` are the
    /// complete declared creation inventory, authenticated by the fixture owner
    /// through independent Go/root reconstruction. This seam does not infer
    /// absence for arbitrary readers and is unavailable in production builds.
    ///
    /// Pending reward facts must cover the exact active unfinished interval.
    /// They are processed by RewardsStatsRuntime, persisted before LAST_NUMBER,
    /// and reloaded by the normal constructor on concrete close/reopen.
    pub fn initialize_synthetic_fixture_snapshot(
        &self,
        owner: &rustaxa_storage::ConcreteStateLifecycle,
        present_accounts: &[[u8; 20]],
        present_native_slots: &[ConcreteStorageSlot],
        pending_facts: Vec<FinalizedRewardsPeriodFact>,
    ) -> Result<(), anyhow::Error> {
        self.initialize_synthetic_fixture_snapshot_inner(
            owner,
            present_accounts,
            present_native_slots,
            pending_facts,
            None,
        )
    }

    /// Creates a new synthetic retained state from independently executed donor
    /// facts. This does not claim replay of the omitted interval or copy timers.
    pub fn initialize_synthetic_fixture_snapshot_from_donor(
        &self,
        owner: &rustaxa_storage::ConcreteStateLifecycle,
        present_accounts: &[[u8; 20]],
        present_native_slots: &[ConcreteStorageSlot],
        pending_facts: Vec<FinalizedRewardsPeriodFact>,
        donor: &FinalChainSyntheticDonor,
    ) -> Result<(), anyhow::Error> {
        self.initialize_synthetic_fixture_snapshot_inner(
            owner,
            present_accounts,
            present_native_slots,
            pending_facts,
            Some(donor),
        )
    }
}

mod initialization;
