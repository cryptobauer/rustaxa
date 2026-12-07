use std::collections::BTreeMap;

use anyhow::{Context, Result};
use bytes::Bytes;
use ethereum_types::H256;
use rustaxa_network::packet::PacketType;
use rustaxa_types::keccak256;

use crate::fixtures::{DagFixture, Fixture, SenderPhase, VoteFixture, transaction_packet};

use super::{BATCH_SIZE, Case, DAG, GET_DAG_SYNC, Options, TIMESTAMP, TRANSACTION, VOTE};

pub(super) struct Input {
    pub(super) kind: PacketType,
    pub(super) batch: usize,
    pub(super) payload: Bytes,
}

pub(super) type InputId = (u8, usize);

impl Input {
    pub(super) fn id(&self) -> InputId {
        (self.kind.into(), self.batch)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Member {
    pub(super) sender: usize,
    pub(super) nonce: u64,
    pub(super) batch: usize,
    pub(super) warmup: bool,
}

pub(super) struct Traffic {
    pub(super) warmup: Vec<Input>,
    pub(super) measured: Vec<Input>,
    pub(super) transactions: Vec<Vec<u8>>,
    pub(super) members: BTreeMap<H256, Member>,
    pub(super) dag_transactions: Vec<Vec<u8>>,
    pub(super) vote: VoteFixture,
    pub(super) dag: DagFixture,
    pub(super) digest: H256,
    pub(super) backing_bytes: usize,
}

impl Traffic {
    pub(super) fn prepare(fixture: &Fixture, options: &Options) -> Result<Self> {
        let fresh = options.case == Case::Fresh;
        let measured_batches = options.unique_groups * if fresh { 2 } else { 1 };
        let warmup_batches = if fresh { options.warmup_groups * 2 } else { 0 };
        let mut members = BTreeMap::new();
        let transactions = (0..measured_batches + warmup_batches)
            .flat_map(|batch| (0..BATCH_SIZE).map(move |position| (batch, position)))
            .map(|(batch, position)| -> Result<_> {
                let warmup = batch >= measured_batches;
                let (sender, nonce) = if warmup {
                    let warmup_batch = batch - measured_batches;
                    (
                        options.senders + warmup_batch / 2,
                        (warmup_batch % 2 * BATCH_SIZE + position) as u64,
                    )
                } else if fresh {
                    (
                        batch / 2 % options.senders,
                        (batch / 2 / options.senders * 2 * BATCH_SIZE
                            + batch % 2 * BATCH_SIZE
                            + position) as u64,
                    )
                } else {
                    (
                        batch % options.senders,
                        (batch / options.senders * BATCH_SIZE + position) as u64,
                    )
                };
                let transaction = if warmup {
                    fixture.transaction_from(
                        SenderPhase::Warmup,
                        sender - options.senders,
                        nonce,
                    )?
                } else if fresh || options.senders > 1 {
                    fixture.transaction_from(SenderPhase::Measured, sender, nonce)?
                } else {
                    fixture.transaction(nonce)?
                };
                members.insert(
                    keccak256(&transaction),
                    Member {
                        sender,
                        nonce,
                        batch,
                        warmup,
                    },
                );
                Ok(transaction)
            })
            .collect::<Result<Vec<_>>>()?;
        let dag_transactions = if options.case == Case::DagTransactions {
            (transactions.len()..transactions.len() + BATCH_SIZE)
                .map(|nonce| fixture.transaction(nonce as u64))
                .collect::<Result<Vec<_>>>()?
        } else {
            Vec::new()
        };
        let batches = transactions
            .as_chunks::<BATCH_SIZE>()
            .0
            .iter()
            .map(|members| Bytes::from(transaction_packet(members, &[])))
            .collect::<Vec<_>>();
        let vote = fixture.vote(1)?;
        let dag = if dag_transactions.is_empty() {
            fixture.dag(TIMESTAMP)?
        } else {
            fixture.dag_with_transactions(TIMESTAMP, &dag_transactions)?
        };
        let vote_packet = Bytes::copy_from_slice(&vote.packet);
        let dag_packet = Bytes::copy_from_slice(&dag.packet);
        let dag_request = if options.case == Case::MixedPriorities {
            let mut request = rlp::RlpStream::new_list(2);
            request.append(&0_u64).begin_list(1).append(&dag.hash);
            Bytes::from(request.out().to_vec())
        } else {
            Bytes::new()
        };
        let build = |groups: usize, warmup: bool| {
            let input = |kind, batch, payload: &Bytes| Input {
                kind,
                batch,
                payload: if options.distinct_buffers {
                    Bytes::copy_from_slice(payload)
                } else {
                    payload.clone()
                },
            };
            let mut inputs = Vec::with_capacity(groups * (options.copies + 2));
            for group in 0..groups {
                let batch = if fresh {
                    usize::from(warmup) * measured_batches + group * 2
                } else if warmup {
                    0
                } else {
                    group % batches.len()
                };
                inputs.extend([
                    input(TRANSACTION, batch, &batches[batch]),
                    input(VOTE, 0, &vote_packet),
                    input(DAG, 0, &dag_packet),
                ]);
                for copy in 1..options.copies {
                    inputs.push(
                        if !warmup && group == 0 && copy == 1 && !dag_request.is_empty() {
                            input(GET_DAG_SYNC, 0, &dag_request)
                        } else {
                            let copy_batch = batch + usize::from(fresh) * copy;
                            input(TRANSACTION, copy_batch, &batches[copy_batch])
                        },
                    );
                }
            }
            inputs
        };
        let warmup = build(options.warmup_groups, true);
        let measured = build(options.groups, false);
        let canonical_payloads = batches
            .iter()
            .chain([&vote_packet, &dag_packet, &dag_request])
            .filter(|bytes| !bytes.is_empty());
        let backing_bytes = if options.distinct_buffers {
            warmup
                .iter()
                .chain(&measured)
                .map(|input| input.payload.len())
                .sum()
        } else {
            canonical_payloads.clone().map(Bytes::len).sum()
        };
        let mut fixture_bytes = Vec::new();
        for bytes in canonical_payloads {
            fixture_bytes.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
            fixture_bytes.extend_from_slice(bytes);
        }
        Ok(Self {
            warmup,
            measured,
            transactions,
            members,
            dag_transactions,
            vote,
            dag,
            digest: keccak256(&fixture_bytes),
            backing_bytes,
        })
    }

    pub(super) fn member(&self, transaction: &[u8]) -> Result<Member> {
        self.members
            .get(&keccak256(transaction))
            .copied()
            .context("Unexpected transaction gossip member")
    }
}
