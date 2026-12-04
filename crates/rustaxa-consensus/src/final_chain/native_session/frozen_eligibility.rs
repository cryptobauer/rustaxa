//! DPoS eligibility reads from authenticated storage at one finalized state root.
use anyhow::{Result, ensure};
use ethereum_types::{H160, U256};
use rlp::Rlp;
use rustaxa_storage::{ConcreteCheckpointReaders, ConcreteStoragePath};
use rustaxa_types::concrete_state::{
    ConcreteAccountRecord, ConcreteRead, ConcreteStateIdentity, ConcreteStorageKey,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;
use tiny_keccak::{Hasher, Keccak};

const FE: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xfe,
];
const EE: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xee,
];

type VerifiedPaths = BTreeMap<([u8; 20], [u8; 32]), VerifiedPath>;

/// Only the owning session may create this from a header-bound checkpoint.
pub struct FrozenEligibility {
    pub(crate) state: FinalizedEligibility,
    pub(super) request_id: [u8; 32],
    pub(super) epoch: u64,
    pub(super) generation: u64,
    pub(super) parent: u64,
    pub(super) pending: u64,
    pub(super) basis: super::reward_scheduler::FinalChainRewardSchedulerBasis,
}

/// Authenticates DPoS and slashing slots against one retained finalized header.
pub(crate) struct FinalizedEligibility {
    reader: Arc<ConcreteCheckpointReaders>,
    pub(super) identity: ConcreteStateIdentity,
    cache: RefCell<VerifiedPaths>,
}

#[derive(Clone)]
struct VerifiedPath {
    account: ConcreteRead<ConcreteAccountRecord>,
    path: ConcreteStoragePath,
}

impl FrozenEligibility {
    pub(crate) fn validate_binding(
        &self,
        request_id: [u8; 32],
        epoch: u64,
        generation: u64,
        parent: u64,
        pending: u64,
    ) -> Result<()> {
        ensure!(
            self.request_id == request_id
                && self.epoch == epoch
                && self.generation == generation
                && self.parent == parent
                && self.pending == pending,
            "FINAL_CHAIN_DELAYED_VIEW_BINDING_MISMATCH"
        );
        Ok(())
    }
    pub(super) fn from_owner(
        reader: Arc<ConcreteCheckpointReaders>,
        identity: ConcreteStateIdentity,
        request_id: [u8; 32],
        epoch_generation: (u64, u64),
        parent: u64,
        pending: u64,
        basis: super::reward_scheduler::FinalChainRewardSchedulerBasis,
    ) -> Result<Self> {
        let (epoch, generation) = epoch_generation;
        Ok(Self {
            state: FinalizedEligibility::new(reader, identity)?,
            request_id,
            epoch,
            generation,
            parent,
            pending,
            basis,
        })
    }
}

impl FinalizedEligibility {
    pub(crate) fn new(
        reader: Arc<ConcreteCheckpointReaders>,
        identity: ConcreteStateIdentity,
    ) -> Result<Self> {
        ensure!(
            reader.retained_identities().contains(&identity),
            "FINAL_CHAIN_DELAYED_IDENTITY_MISSING"
        );
        Ok(Self {
            reader,
            identity,
            cache: RefCell::new(BTreeMap::new()),
        })
    }

    pub(in crate::final_chain) fn slot(
        &self,
        address: [u8; 20],
        key: [u8; 32],
    ) -> Result<Option<Vec<u8>>> {
        if let Some(value) = self.cache.borrow().get(&(address, key)) {
            return value.logical();
        }
        let value = VerifiedPath {
            account: self.reader.account_at(self.identity, address)?,
            path: self.reader.verify_storage_path_at(
                self.identity,
                address,
                ConcreteStorageKey(key),
            )?,
        };
        let logical = value.logical()?;
        self.cache.borrow_mut().insert((address, key), value);
        Ok(logical)
    }

    pub(crate) fn jail_block(&self, validator: [u8; 20]) -> Result<Option<u64>> {
        self.slot(EE, hash(&[&[0], &validator]))?
            .map(|bytes| Ok(exact(&bytes)?.as_val::<u64>()?))
            .transpose()
    }

    pub(crate) fn jailed_validators(&self) -> Result<Vec<[u8; 20]>> {
        let mut key = [0; 32];
        key[31] = 2;
        match self.slot(EE, key)? {
            None => Ok(Vec::new()),
            Some(bytes) => decode_jailed_validators(&bytes),
        }
    }

    pub(super) fn stake(&self, validator: [u8; 20]) -> Result<U256> {
        Ok(self.validator_stake(validator)?.unwrap_or_default())
    }

    fn validator_stake(&self, validator: [u8; 20]) -> Result<Option<U256>> {
        let Some(bytes) = self.slot(FE, hash(&[&[0, 0], &validator]))? else {
            return Ok(None);
        };
        ensure!(
            bytes.len() <= 4096,
            "FINAL_CHAIN_DELAYED_VALIDATOR_SIZE_LIMIT"
        );
        let row = exact(&bytes)?;
        let base = match row.item_count()? {
            2 => {
                row.val_at::<u16>(1)?;
                row.at(0)?
            }
            4 => row,
            _ => anyhow::bail!("FINAL_CHAIN_DELAYED_VALIDATOR_LAYOUT"),
        };
        ensure!(
            base.item_count()? == 4,
            "FINAL_CHAIN_DELAYED_VALIDATOR_LAYOUT"
        );
        base.val_at::<u16>(1)?;
        base.val_at::<u64>(2)?;
        base.val_at::<u64>(3)?;
        Ok(Some(base.val_at(0)?))
    }

    fn jail(&self, validator: [u8; 20], period: u64, cacti: bool, magnolia: bool) -> Result<bool> {
        if !cacti || !magnolia {
            return Ok(false);
        }
        let Some(bytes) = self.slot(EE, hash(&[&[0], &validator]))? else {
            return Ok(false);
        };
        Ok(exact(&bytes)?.as_val::<u64>()? >= period)
    }

    pub(crate) fn eligible(&self, validator: [u8; 20], policy: &EligibilityPolicy) -> Result<bool> {
        if self.jail(validator, policy.period, policy.cacti, policy.magnolia)? {
            return Ok(false);
        }
        Ok(self.stake(validator)? >= policy.threshold)
    }

    pub(crate) fn validator_votes(
        &self,
        validator: [u8; 20],
        policy: &EligibilityPolicy,
    ) -> Result<u64> {
        if self.jail(validator, policy.period, policy.cacti, policy.magnolia)? {
            return Ok(0);
        }
        votes(self.stake(validator)?, policy)
    }

    pub(crate) fn total_votes(&self, policy: &EligibilityPolicy) -> Result<u64> {
        let raw = self.slot(FE, hash(&[&[4]]))?.unwrap_or_default();
        ensure!(raw.len() <= 8, "FINAL_CHAIN_DELAYED_TOTAL_WIDTH");
        let mut total = raw.iter().fold(0_u64, |n, b| (n << 8) | u64::from(*b));
        for address in self.jailed_validators()? {
            total = total
                .checked_sub(votes(self.stake(address)?, policy)?)
                .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_DELAYED_TOTAL_UNDERFLOW"))?;
        }
        Ok(total)
    }
}

impl VerifiedPath {
    fn logical(&self) -> Result<Option<Vec<u8>>> {
        match (&self.account, &self.path) {
            (ConcreteRead::Present(_), ConcreteStoragePath::Member(bytes)) => {
                Ok(Some(bytes.clone()))
            }
            (_, ConcreteStoragePath::NonMember) => Ok(None),
            _ => anyhow::bail!("FINAL_CHAIN_DELAYED_ACCOUNT_PROOF_MISMATCH"),
        }
    }
}

pub(crate) struct EligibilityPolicy {
    pub period: u64,
    pub cacti: bool,
    pub magnolia: bool,
    pub aspen: bool,
    pub threshold: U256,
    pub step: U256,
    pub maximum: U256,
}

fn votes(stake: U256, policy: &EligibilityPolicy) -> Result<u64> {
    ensure!(
        !policy.step.is_zero() && (policy.maximum.is_zero() || policy.threshold <= policy.maximum),
        "FINAL_CHAIN_DELAYED_POLICY"
    );
    ensure!(
        policy.maximum.is_zero() || stake <= policy.maximum,
        "FINAL_CHAIN_DELAYED_STAKE_EXCEEDS_MAXIMUM"
    );
    let mut value = U256::zero();
    if policy.aspen && stake >= policy.maximum {
        value = policy.maximum / policy.step;
    }
    if stake >= policy.threshold {
        value = stake / policy.step;
    }
    ensure!(
        value <= U256::from(u64::MAX),
        "FINAL_CHAIN_DELAYED_VOTE_OVERFLOW"
    );
    Ok(value.as_u64())
}

fn decode_jailed_validators(bytes: &[u8]) -> Result<Vec<[u8; 20]>> {
    ensure!(
        bytes.len() <= 1_048_576,
        "FINAL_CHAIN_DELAYED_JAIL_LIST_SIZE_LIMIT"
    );
    let list = exact(bytes)?;
    ensure!(list.is_list(), "FINAL_CHAIN_DELAYED_JAIL_LIST");
    let payload = list.payload_info()?;
    // Each canonical H160 item contains one length byte and twenty address bytes.
    ensure!(
        payload.value_len.is_multiple_of(21),
        "FINAL_CHAIN_DELAYED_JAIL_LIST"
    );
    let count = payload.value_len / 21;
    ensure!(count <= 10_000, "FINAL_CHAIN_DELAYED_JAIL_LIST_LIMIT");
    (0..count).map(|i| Ok(list.val_at::<H160>(i)?.0)).collect()
}

fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Keccak::v256();
    for part in parts {
        h.update(part);
    }
    let mut result = [0; 32];
    h.finalize(&mut result);
    result
}

fn exact(bytes: &[u8]) -> Result<Rlp<'_>> {
    let rlp = Rlp::new(bytes);
    ensure!(
        rlp.payload_info()?.total() == bytes.len(),
        "FINAL_CHAIN_DELAYED_RLP_TRAILING"
    );
    Ok(rlp)
}

mod finalized;
mod retained_config;

#[cfg(test)]
mod tests;
