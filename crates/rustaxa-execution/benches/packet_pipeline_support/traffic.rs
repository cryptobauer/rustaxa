use anyhow::Result;
use bytes::Bytes;
use ethereum_types::H256;
use rustaxa_network::packet::PacketType;
use rustaxa_types::keccak256;

use crate::fixtures::{DagFixture, Fixture, VoteFixture, transaction_packet};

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

pub(super) struct Traffic {
    pub(super) warmup: Vec<Input>,
    pub(super) measured: Vec<Input>,
    pub(super) transactions: Vec<Vec<u8>>,
    pub(super) dag_transactions: Vec<Vec<u8>>,
    pub(super) vote: VoteFixture,
    pub(super) dag: DagFixture,
    pub(super) digest: H256,
    pub(super) backing_bytes: usize,
}

impl Traffic {
    pub(super) fn prepare(fixture: &Fixture, options: &Options) -> Result<Self> {
        let transactions = (0..options.unique_groups * BATCH_SIZE)
            .map(|nonce| fixture.transaction(nonce as u64))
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
                let batch = if warmup { 0 } else { group % batches.len() };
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
                            input(TRANSACTION, batch, &batches[batch])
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
            dag_transactions,
            vote,
            dag,
            digest: keccak256(&fixture_bytes),
            backing_bytes,
        })
    }
}
