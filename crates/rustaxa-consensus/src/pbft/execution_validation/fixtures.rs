//! Signed block and execution request fixtures for PBFT unit tests.

use super::*;
use k256::ecdsa::SigningKey;
use k256::ecdsa::signature::hazmat::PrehashSigner;

fn address(key: &SigningKey) -> [u8; 20] {
    hash(&key.verifying_key().to_sec1_point(false).as_bytes()[1..])[12..]
        .try_into()
        .unwrap()
}

/// Builds the execution context for the fixture signer and period 10.
pub(crate) fn context() -> PbftExecutionContext {
    PbftExecutionContext::new(PbftExecutionContextFacts {
        schedule: PbftExecutionSchedule::new(841, [1; 32], [2; 32], Some(10.into())),
        period: 10.into(),
        previous_pbft_hash: [7; 32],
        prior: ConcreteStateIdentity {
            period: 9.into(),
            state_root: [3; 32],
        },
        native_prior_digest: [4; 32],
        delayed: ConcreteStateIdentity {
            period: 8.into(),
            state_root: [5; 32],
        },
        concrete_provenance_digest: [6; 32],
        concrete_generation: 9,
        owner_generation: 1,
        state_api_epoch: 11,
        instruction_phase: PbftInstructionPhase::Ficus,
        cornus: true,
        author: address(&SigningKey::from_slice(&[1; 32]).unwrap()),
        timestamp: 100,
        gas_limit: 1_000_000,
        system_policy_digest: [8; 32],
    })
    .unwrap()
}

/// Signs a period 10 PBFT block with the ordered DAG block hashes.
pub(crate) fn signed_block(dag: &[DagSyncBlockRlp]) -> Vec<u8> {
    let order_hash = if dag.is_empty() {
        H256::zero()
    } else {
        let mut order = RlpStream::new_list(1);
        order.begin_list(dag.len());
        for block in dag {
            order.append(&block.hash.0.as_slice());
        }
        H256(hash(&order.out()))
    };
    let fields = |out: &mut RlpStream| {
        out.append(&H256([7; 32]))
            .append(&dag.last().map_or(H256::zero(), |block| block.hash))
            .append(&order_hash)
            .append(&H256([9; 32]))
            .append(&10_u64)
            .append(&100_u64)
            .begin_list(0);
    };
    let mut unsigned = RlpStream::new_list(7);
    fields(&mut unsigned);
    let key = SigningKey::from_slice(&[1; 32]).unwrap();
    let (signature, recovery) = key.sign_prehash(&hash(&unsigned.out())).unwrap();
    let mut signature = signature.to_bytes().to_vec();
    signature.push(recovery.to_byte());
    let mut signed = RlpStream::new_list(8);
    fields(&mut signed);
    signed.append(&signature);
    signed.out().to_vec()
}

/// Returns the snapshot size and item limits for execution tests.
pub(crate) fn limits() -> PbftExecutionInputLimits {
    PbftExecutionInputLimits {
        maximum_bytes: 1_048_576,
        maximum_transactions: 100,
        maximum_dag_blocks: 100,
    }
}
/// Builds a signed request with an empty DAG and transaction list.
pub(crate) fn empty_request() -> Arc<PbftExecutionRequest> {
    let context = context();
    let snapshot = PbftExecutionSnapshot::new(
        signed_block(&[]),
        vec![],
        vec![],
        vec![],
        &context,
        limits(),
    )
    .unwrap();
    Arc::new(PbftExecutionRequest::new(Arc::new(snapshot), context).unwrap())
}
