//! The two balances in a Taraxa validator rewards slot.
use super::*;

pub(super) struct ValidatorRewards {
    pub(super) delegator: U256,
    pub(super) commission: U256,
}

impl ValidatorRewards {
    pub(super) fn credit(
        bytes: &[u8],
        commission_rate: u16,
        minted: U256,
        fee: U256,
    ) -> Result<Self, FinalChainNativeSessionError> {
        let row = exact_rlp(bytes, "validator rewards")?;
        let decode_error = |error| raw_integrity("validator rewards", error);
        if row.item_count().map_err(decode_error)? != 2 {
            return Err(raw_integrity("validator rewards", "expected two balances"));
        }
        let delegator = row.val_at::<U256>(0).map_err(decode_error)?;
        let commission = row.val_at::<U256>(1).map_err(decode_error)?;
        let share = percent_of_max_commission(minted, commission_rate)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        let delegator_credit = minted
            .checked_sub(share)
            .ok_or_else(|| domain("selected delegator reward subtraction underflow"))?;
        let commission_credit = share
            .checked_add(fee)
            .ok_or_else(|| domain("selected validator commission reward overflow"))?;
        Ok(Self {
            delegator: delegator
                .checked_add(delegator_credit)
                .ok_or_else(|| domain("selected validator reward pool overflow"))?,
            commission: commission
                .checked_add(commission_credit)
                .ok_or_else(|| domain("selected validator reward pool overflow"))?,
        })
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let mut row = rlp::RlpStream::new_list(2);
        row.append(&self.delegator).append(&self.commission);
        row.out().to_vec()
    }
}
