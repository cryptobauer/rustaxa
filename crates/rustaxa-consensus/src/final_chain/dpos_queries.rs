//! Reads finalized DPoS, VRF, wallet and DAG authorization facts.

use super::*;
use native_session::frozen_eligibility::{EligibilityPolicy, FinalizedEligibility};
use rustaxa_types::concrete_state::ConcreteStateRead;

impl FinalChain {
    pub(super) fn imported_eligibility(
        &self,
        requested: FinalChainBlockNumber,
    ) -> anyhow::Result<Option<(FinalizedEligibility, EligibilityPolicy)>> {
        self.imported_concrete_reader()?
            .map(|reader| {
                FinalizedEligibility::delayed(
                    reader,
                    &self.storage,
                    requested,
                    &self.rewards_config,
                )
            })
            .transpose()
    }

    fn imported_current_dpos(
        &self,
        requested: FinalChainBlockNumber,
    ) -> anyhow::Result<Option<FinalizedEligibility>> {
        self.imported_concrete_reader()?
            .map(|reader| FinalizedEligibility::at_header(reader, &self.storage, requested))
            .transpose()
    }

    pub fn vrf_key(&self, address: [u8; 20]) -> Result<Option<[u8; 32]>, anyhow::Error> {
        let latest_block = self.last_block_number_typed()?;
        self.vrf_key_at_block(latest_block, address)
    }

    /// Returns the validator VRF key from the DPoS snapshot at a block.
    ///
    /// Inputs are a finalized block number and validator address. The output is
    /// the snapshot VRF key when the validator exists at that block, or `None`
    /// when the snapshot exists without that validator. Missing or corrupt
    /// snapshots remain hard errors so callers do not silently use stale keys.
    pub fn vrf_key_at_block(
        &self,
        block_number: FinalChainBlockNumber,
        address: [u8; 20],
    ) -> Result<Option<[u8; 32]>, anyhow::Error> {
        if let Some((state, _)) = self.imported_eligibility(block_number)? {
            return state.vrf_key(address);
        }
        if let Some(vrf_key) = self.dpos_snapshot(block_number)?.vrf_keys.get(&address) {
            return Ok(Some(*vrf_key));
        }
        Ok(self.genesis_vrf_keys.get(&address).copied())
    }

    /// Resolves the PBFT validator VRF key using the legacy exact/prior/next policy.
    ///
    /// `period` is the vote's DPoS period. Exact and prior snapshots are
    /// queried in that order; the next period is queried only when it is ready
    /// under the configured delegation delay. A missing key returns `None`,
    /// while unavailable or corrupt snapshots in the ready range remain hard
    /// errors. The operation does not retain a snapshot or caller-owned handle.
    pub fn pbft_vrf_key_with_fallback(
        &self,
        period: u64,
        address: [u8; 20],
    ) -> Result<Option<[u8; 32]>, anyhow::Error> {
        for lookup_period in [Some(period), period.checked_sub(1)].into_iter().flatten() {
            if let Some(key) = self.vrf_key_at_block(lookup_period.into(), address)? {
                return Ok(Some(key));
            }
        }
        if let Some(next) = period.checked_add(1)
            && self.pbft_dpos_facts_available(next)?
        {
            return self.vrf_key_at_block(next.into(), address);
        }
        Ok(None)
    }

    /// Returns the DPoS eligible vote count for one validator address at a block.
    pub fn dpos_eligible_vote_count(
        &self,
        block_number: FinalChainBlockNumber,
        address: [u8; 20],
    ) -> Result<u64, anyhow::Error> {
        if let Some((state, policy)) = self.imported_eligibility(block_number)? {
            return state.validator_votes(address, &policy);
        }
        let snapshot = self.dpos_snapshot(block_number)?;
        Ok(self.dpos_effective_vote_count(&snapshot, block_number, address))
    }

    /// Returns the total DPoS eligible vote count at a block.
    pub fn dpos_eligible_total_vote_count(
        &self,
        block_number: FinalChainBlockNumber,
    ) -> Result<u64, anyhow::Error> {
        if let Some((state, policy)) = self.imported_eligibility(block_number)? {
            return state.total_votes(&policy);
        }
        let snapshot = self.dpos_snapshot(block_number)?;
        self.dpos_effective_total_vote_count(&snapshot, block_number)
    }

    /// Returns the DPoS eligible vote count for PBFT consensus-period facts.
    ///
    /// PBFT asks eligibility for a consensus period while FinalChain may lag by
    /// the configured DPoS delegation delay. The result is `Ok(None)` when the
    /// requested period is ahead of the latest finalized block plus that delay,
    /// matching the legacy manager's wait/guard boundary. Ready periods still
    /// use the normal DPoS snapshot selector so missing finalized snapshots stay
    /// explicit errors instead of silently falling back to stale state.
    pub fn pbft_dpos_eligible_vote_count(
        &self,
        period: u64,
        address: [u8; 20],
    ) -> Result<Option<u64>, anyhow::Error> {
        if !self.pbft_dpos_facts_available(period)? {
            return Ok(None);
        }
        self.dpos_eligible_vote_count(period.into(), address)
            .map(Some)
    }

    /// Returns the total DPoS eligible vote count for PBFT consensus-period facts.
    ///
    /// The output is `Ok(None)` only for periods that are still too far ahead of
    /// Rust FinalChain publication. Snapshot corruption or missing snapshots for
    /// an otherwise ready period remain hard errors so consensus does not use
    /// stale validator weights.
    pub fn pbft_dpos_eligible_total_vote_count(
        &self,
        period: u64,
    ) -> Result<Option<u64>, anyhow::Error> {
        if !self.pbft_dpos_facts_available(period)? {
            return Ok(None);
        }
        self.dpos_eligible_total_vote_count(period.into()).map(Some)
    }

    /// Returns DPoS eligible vote counts for a requested wallet subset.
    ///
    /// Ready periods return one fact per requested wallet in the same order as
    /// `addresses`. Future periods return `Ok(None)` and do not perform partial
    /// snapshot reads. Snapshot corruption or missing required rows remains a hard
    /// error for ready periods.
    pub fn pbft_dpos_eligible_wallet_vote_counts(
        &self,
        period: u64,
        addresses: &[[u8; 20]],
    ) -> Result<Option<Vec<DposValidatorVoteCount>>, anyhow::Error> {
        if !self.pbft_dpos_facts_available(period)? {
            return Ok(None);
        }
        if addresses.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let block_number = period.into();
        if let Some((state, policy)) = self.imported_eligibility(block_number)? {
            let counts = addresses
                .iter()
                .map(|address| {
                    Ok(DposValidatorVoteCount {
                        address: *address,
                        vote_count: state.validator_votes(*address, &policy)?,
                    })
                })
                .collect::<anyhow::Result<_>>()?;
            return Ok(Some(counts));
        }
        let snapshot = self.dpos_snapshot(block_number)?;
        let out = addresses
            .iter()
            .map(|address| DposValidatorVoteCount {
                address: *address,
                vote_count: self.dpos_effective_vote_count(&snapshot, block_number, *address),
            })
            .collect();
        Ok(Some(out))
    }

    /// Returns whether the validator has nonzero DPoS eligible votes at a block.
    pub fn dpos_is_eligible(
        &self,
        block_number: FinalChainBlockNumber,
        address: [u8; 20],
    ) -> Result<bool, anyhow::Error> {
        if let Some((state, policy)) = self.imported_eligibility(block_number)? {
            return state.eligible(address, &policy);
        }
        Ok(self.dpos_eligible_vote_count(block_number, address)? > 0)
    }

    pub(super) fn pbft_dpos_facts_available(&self, period: u64) -> Result<bool, anyhow::Error> {
        if let Some(reader) = self.imported_concrete_reader()? {
            let policy = EligibilityPolicy::from_retained_config(
                &reader,
                period.into(),
                &self.rewards_config,
            )?;
            return Ok(policy.period <= reader.identity().period.as_u64());
        }
        Ok(period
            <= self
                .last_block_number_typed()?
                .as_u64()
                .saturating_add(self.dpos_delegation_delay))
    }

    /// Collects DagManager authorization facts for the given block and sender.
    ///
    /// Missing DPoS snapshots are represented as
    /// `DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE` so callers can carry the
    /// failure as data through the staged decision pipeline.
    ///
    /// Output contract (Rust-only):
    /// - `vdf_sortition_max_vote_count` is the snapshot total eligible vote
    ///   count before the configured legacy boundary, otherwise the
    ///   post-Magnolia validator maximum vote ceiling derived from genesis DPoS
    ///   config.
    /// - `eligibility_status` is one of the `DAG_VERIFY_DPOS_STATUS_*` values.
    pub fn dag_dpos_authorization_facts(
        &self,
        block_number: FinalChainBlockNumber,
        sender: [u8; 20],
    ) -> Result<DagDposAuthorizationFacts, anyhow::Error> {
        if let Some((state, policy)) = self.imported_eligibility(block_number)? {
            let vrf_key = state.vrf_key(sender)?;
            let Some(key) = vrf_key else {
                return Ok(DagDposAuthorizationFacts {
                    vrf_key: None,
                    vrf_key_found: false,
                    sender_eligible_vote_count: 0,
                    vdf_sortition_max_vote_count: 0,
                    eligibility_status: DAG_VERIFY_DPOS_STATUS_NOT_CHECKED,
                });
            };
            let sender_eligible_vote_count = state.validator_votes(sender, &policy)?;
            let vdf_sortition_max_vote_count =
                if block_number < self.dag_vdf_sortition_total_vote_count_until_period {
                    state.total_votes(&policy)?
                } else {
                    self.dag_vdf_sortition_max_vote_count
                };
            return Ok(DagDposAuthorizationFacts {
                vrf_key: Some(key),
                vrf_key_found: true,
                sender_eligible_vote_count,
                vdf_sortition_max_vote_count,
                eligibility_status: if state.eligible(sender, &policy)? {
                    DAG_VERIFY_DPOS_STATUS_ELIGIBLE
                } else {
                    DAG_VERIFY_DPOS_STATUS_NOT_ELIGIBLE
                },
            });
        }
        let Some(snapshot) = self.dpos_snapshot_optional(block_number)? else {
            let vrf_key = self.genesis_vrf_keys.get(&sender).copied();
            let vrf_key_found = vrf_key.is_some();
            return Ok(DagDposAuthorizationFacts {
                vrf_key,
                vrf_key_found,
                sender_eligible_vote_count: 0,
                vdf_sortition_max_vote_count: 0,
                eligibility_status: DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE,
            });
        };
        let vrf_key = snapshot
            .vrf_keys
            .get(&sender)
            .copied()
            .or_else(|| self.genesis_vrf_keys.get(&sender).copied());
        let vrf_key_found = vrf_key.is_some();

        if !vrf_key_found {
            return Ok(DagDposAuthorizationFacts {
                vrf_key,
                vrf_key_found,
                sender_eligible_vote_count: 0,
                vdf_sortition_max_vote_count: 0,
                eligibility_status: DAG_VERIFY_DPOS_STATUS_NOT_CHECKED,
            });
        }

        let sender_eligible_vote_count =
            self.dpos_effective_vote_count(&snapshot, block_number, sender);
        let vdf_sortition_max_vote_count =
            if block_number < self.dag_vdf_sortition_total_vote_count_until_period {
                self.dpos_effective_total_vote_count(&snapshot, block_number)?
            } else {
                self.dag_vdf_sortition_max_vote_count
            };
        let eligibility_status = if sender_eligible_vote_count > 0 {
            DAG_VERIFY_DPOS_STATUS_ELIGIBLE
        } else {
            DAG_VERIFY_DPOS_STATUS_NOT_ELIGIBLE
        };

        Ok(DagDposAuthorizationFacts {
            vrf_key,
            vrf_key_found,
            sender_eligible_vote_count,
            vdf_sortition_max_vote_count,
            eligibility_status,
        })
    }

    /// Returns validator total stakes at a block, sorted by validator address.
    pub fn dpos_validators_total_stakes(
        &self,
        block_number: FinalChainBlockNumber,
    ) -> Result<Vec<DposValidatorStake>, anyhow::Error> {
        if let Some(state) = self.imported_current_dpos(block_number)? {
            return state.validator_stakes();
        }
        Ok(self
            .dpos_snapshot(block_number)?
            .total_stakes
            .iter()
            .map(|(address, stake)| DposValidatorStake {
                address: *address,
                stake: stake.to_snapshot_bytes(),
            })
            .collect())
    }

    /// Returns the block-scoped total amount delegated in DPoS.
    ///
    /// The value is derived from the Rust DPoS snapshot total-stake map and is
    /// encoded as unsigned big-endian bytes for C++ `u256` conversion.
    pub fn dpos_total_amount_delegated(
        &self,
        block_number: FinalChainBlockNumber,
    ) -> Result<Vec<u8>, anyhow::Error> {
        if let Some(state) = self.imported_current_dpos(block_number)? {
            return state.total_delegated();
        }
        Ok(u256_to_big_endian(
            self.dpos_total_amount_delegated_u256(block_number)?,
        ))
    }

    /// Returns the block-scoped Aspen part-two yield value.
    ///
    /// Before Aspen part two this matches the legacy state API and returns
    /// zero. After part two, the value is the persisted yield fraction scaled
    /// by `ASPEN_YIELD_PRECISION`.
    pub fn dpos_yield(&self, block_number: FinalChainBlockNumber) -> Result<u64, anyhow::Error> {
        if let Some((state, policy)) = self.imported_eligibility(block_number)? {
            return if self.aspen_part_two_active(policy.period.into()) {
                state.current_yield()
            } else {
                Ok(0)
            };
        }
        if !self.aspen_part_two_active(block_number) {
            return Ok(0);
        }
        Ok(self
            .dpos_snapshot_at_finalized_block(block_number)?
            .aspen_supply_state
            .current_yield()
            .unwrap_or_default()
            .as_u64())
    }

    /// Returns the block-scoped Aspen part-two total supply.
    ///
    /// Before Aspen part two this matches the legacy state API and returns
    /// zero. After part two, missing supply is surfaced as an explicit Rust
    /// state error instead of silently falling back to legacy C++.
    pub fn dpos_total_supply(
        &self,
        block_number: FinalChainBlockNumber,
    ) -> Result<Vec<u8>, anyhow::Error> {
        if !self.aspen_part_two_active(block_number) {
            return Ok(Vec::new());
        }
        if let Some(state) = self.imported_current_dpos(block_number)? {
            return state.total_supply();
        }
        let snapshot = self.dpos_snapshot_at_finalized_block(block_number)?;
        anyhow::ensure!(
            snapshot.aspen_supply_state.total_supply().is_some(),
            "Rust FinalChain Aspen total supply is missing for block {}",
            block_number.as_u64()
        );
        Ok(snapshot
            .aspen_supply_state
            .total_supply()
            .unwrap()
            .to_snapshot_bytes())
    }

    /// Returns nonzero validator eligible vote counts at a block, sorted by validator address.
    pub fn dpos_validators_eligible_vote_counts(
        &self,
        block_number: FinalChainBlockNumber,
    ) -> Result<Vec<DposValidatorVoteCount>, anyhow::Error> {
        if let Some((state, policy)) = self.imported_eligibility(block_number)? {
            return state.validator_vote_counts(&policy);
        }
        let snapshot = self.dpos_snapshot(block_number)?;
        Ok(snapshot
            .vote_counts
            .keys()
            .map(|address| {
                let vote_count = self.dpos_effective_vote_count(&snapshot, block_number, *address);
                (*address, vote_count)
            })
            .filter(|(_, vote_count)| *vote_count > 0)
            .map(|(address, vote_count)| DposValidatorVoteCount {
                address,
                vote_count,
            })
            .collect())
    }

    /// Returns a cloned DPoS snapshot for a finalized block number.
    ///
    /// Missing snapshots are treated as explicit unsupported historical state
    /// rather than falling back to genesis data or C++ state.
    pub(super) fn dpos_snapshot(
        &self,
        block_number: FinalChainBlockNumber,
    ) -> Result<DposSnapshot, anyhow::Error> {
        self.dpos_snapshot_optional(block_number)?.ok_or_else(|| {
            anyhow::anyhow!(
                "Rust FinalChain DPoS snapshot for block {} is not implemented",
                block_number.as_u64()
            )
        })
    }

    pub(super) fn dpos_snapshot_optional(
        &self,
        block_number: FinalChainBlockNumber,
    ) -> Result<Option<DposSnapshot>, anyhow::Error> {
        let snapshot_block_number = FinalChainBlockNumber::new(
            block_number
                .as_u64()
                .saturating_sub(self.dpos_delegation_delay),
        );
        Ok(self
            .dpos_snapshots
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain DPoS snapshot lock poisoned"))?
            .get(&snapshot_block_number)
            .cloned())
    }

    /// Loads the delayed DPoS reader state used by legacy eligibility methods.
    ///
    /// Both the snapshot selection and hardfork/jail evaluation block are
    /// delayed. This prevents a current-block mutation from being combined
    /// with historical stake when evaluating validator eligibility.
    pub(super) fn dpos_eligibility_snapshot(
        &self,
        block_number: FinalChainBlockNumber,
    ) -> Result<(DposSnapshot, FinalChainBlockNumber), anyhow::Error> {
        let effective_block = FinalChainBlockNumber::new(
            block_number
                .as_u64()
                .saturating_sub(self.dpos_delegation_delay),
        );
        Ok((self.dpos_snapshot(block_number)?, effective_block))
    }

    /// Returns the DPoS snapshot produced for the requested finalized block.
    ///
    /// Read-only DPoS precompile calls use the current finalized validator
    /// state. Delegation-delay snapshot selection is reserved for DAG
    /// authorization and explicit DPoS eligibility APIs.
    pub(super) fn dpos_snapshot_at_finalized_block(
        &self,
        block_number: FinalChainBlockNumber,
    ) -> Result<DposSnapshot, anyhow::Error> {
        self.dpos_snapshots
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain DPoS snapshot lock poisoned"))?
            .get(&block_number)
            .cloned()
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Rust FinalChain DPoS snapshot for finalized block {} is not implemented",
                    block_number.as_u64()
                )
            })
    }
}
