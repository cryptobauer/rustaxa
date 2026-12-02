//! Plans slashing-list cleanup for the selected scheduler and replay context.

use super::*;

pub(super) type CleanupBatch<'a> = (&'a [[u8; 20]], &'a BTreeMap<[u8; 20], u64>);

pub(super) fn plan_bound_cleanup(
    basis: reward_scheduler::FinalChainRewardSchedulerBasis,
    jailed: &[[u8; 20]],
    blocks: &BTreeMap<[u8; 20], u64>,
    batched: Option<CleanupBatch<'_>>,
    accounts: &HashMap<[u8; 20], Account>,
    context: Option<&crate::native_projection_context::FinalChainNativeProjectionContext>,
) -> Result<reward_scheduler::FinalChainRewardSchedulerCleanupPlan> {
    let (list, blocks) = batched.unwrap_or((jailed, blocks));
    let ordinary = basis.plan_cleanup(list, blocks);
    if ordinary.ran
        && batched.is_none()
        && let Some(context) = context
        && absent_slashing_cleanup_input(accounts, context)?.is_some()
    {
        return Ok(basis.plan_cleanup(&[], &BTreeMap::new()));
    }
    Ok(ordinary)
}
