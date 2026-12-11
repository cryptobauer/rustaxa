"""Check phase accounting and finalized-block observations."""

from collections.abc import Sequence
from typing import Any

import pytest

from simulations.workloads.adaptive_measurements import (
    MAX_SCANNED_BLOCKS,
    AdaptiveMeasurements,
    ChainSampler,
)
from simulations.workloads.simulation_workload import Counts, Rpc, WorkloadError
from simulations.workloads.transfer_measurements import RECEIPT_SAMPLE_LIMIT


def hash_at(number: int) -> str:
    return f"0x{number:064x}"


def receipt(tx_hash: str, height: int, status: str = "0x1") -> dict[str, str]:
    return {
        "transactionHash": tx_hash,
        "blockHash": hash_at(height),
        "blockNumber": hex(height),
        "status": status,
    }


def test_phase_rates_observations_and_cohorts() -> None:
    measurements = AdaptiveMeasurements()
    first, second, third, ambiguous, unresolved = map(hash_at, range(10, 15))
    measurements.begin("warmup", 4, 100.0, 101.0)
    measurements.accept(first, 100.0, 100.125, True)
    measurements.accept(second, 100.25, 100.375, True)
    measurements.accept(ambiguous, 100.5, 100.625, False)
    measurements.accept(unresolved, 100.75, 100.875, False)
    measurements.receipt(first, receipt(first, 1), 100.5, True)
    measurements.record_poll(100.375, 100.5, True, 0.125)
    measurements.record_submission(100.25, 100.375)
    counts = Counts(offered=4, accepted=2, submission_unknown=2)
    warmup = measurements.finish(101.0, [counts])
    assert warmup["scheduled"] == warmup["attempted"] == 4
    assert warmup["offered_tps"] == warmup["attempted_tps"] == 4
    assert warmup["accepted"] == warmup["accepted_tps"] == 2
    assert warmup["successful_finalized"] == warmup["finalized_tps"] == 1
    assert warmup["backlog_start"] == 0
    assert warmup["backlog_peak"] == 2
    assert warmup["backlog_end"] == warmup["backlog_change"] == 1
    assert warmup["ambiguous_end"] == 2
    assert warmup["poll_calls"] == 1
    assert warmup["poll_max_seconds"] == warmup["poll_max_overdue_seconds"] == 0.125
    assert warmup["submission_latency"]["p95_seconds"] == 0.125

    measurements.begin("measurement", 4, 101.0, 102.0)
    measurements.receipt(second, receipt(second, 2), 101.0, True)
    measurements.receipt(ambiguous, receipt(ambiguous, 3), 101.125, True)
    measurements.accept(third, 101.25, 101.375, True)
    measurements.record_poll(101.5, 101.75, False, 0.375)
    counts.accepted += 1
    counts.submission_unknown -= 1
    measurement = measurements.finish(
        102.0,
        [
            Counts(offered=2, accepted=1, skipped_pending_limit=1),
            Counts(offered=2, rejected=1, skipped_schedule=1),
        ],
    )
    assert warmup["accepted"] == 2
    assert measurement["attempted"] == 2
    assert measurement["generator_coverage"] == 0.5
    assert measurement["generator_limits"] == [
        "skipped_schedule",
        "skipped_pending_limit",
    ]
    assert measurement["successful_finalized"] == measurement["finalized_tps"] == 2
    assert measurement["accepted_successful_finalized"] == 1
    assert measurement["backlog_start"] == measurement["backlog_end"] == 1
    assert measurement["backlog_change"] == 0
    assert measurement["ambiguous_start"] == 2
    assert measurement["ambiguous_reconciled"] == measurement["ambiguous_end"] == 1
    assert measurement["poll_errors"] == 1
    assert measurement["poll_max_seconds"] == 0.25
    assert measurement["poll_max_overdue_seconds"] == 0.375
    assert measurements.accepted_pending() == {third}
    assert measurements.outstanding() == 2
    first_sample, ambiguous_sample = measurement["receipt_samples"]
    assert first_sample["observed_at_monotonic"] == 101.0
    assert first_sample["accepted_at_monotonic"] == 100.375
    assert ambiguous_sample["accepted_at_monotonic"] is None

    measurements.begin("drain", 0, 102.0, 103.0)
    measurements.receipt(third, receipt(third, 4, "0x0"), 102.5, False)
    drain = measurements.finish(102.75, [])
    assert drain["backlog_change"] == -1
    assert drain["failed_receipts"] == 1
    assert drain["accepted_terminal_receipts"] == 1
    assert drain["outstanding"] == 1
    assert drain["duration_seconds"] == 0.75
    first_cohort, second_cohort = measurements.report_cohorts(102.75)
    assert first_cohort["sample_count"] == 2
    assert first_cohort["p50_seconds"] == 0.5
    assert first_cohort["p95_seconds"] == first_cohort["p99_seconds"] == 0.75
    assert first_cohort["ambiguous"]["sample_count"] == 1
    assert first_cohort["ambiguous"]["outstanding"] == 1
    assert first_cohort["ambiguous"]["remaining_hashes"] == [unresolved]
    assert second_cohort["sample_count"] == 1
    assert second_cohort["p50_seconds"] == 1.25
    assert second_cohort["observation_cutoff_monotonic"] == 102.75


def test_phase_barrier_and_late_submission_reply() -> None:
    measurements = AdaptiveMeasurements()
    tx_hash = hash_at(100)
    measurements.begin("measurement", 2, 0.0, 1.0)
    with pytest.raises(WorkloadError, match="submission record"):
        measurements.accept(tx_hash, 1.0, 1.25, True)
    measurements.accept(tx_hash, 0.75, 1.25, True)
    with pytest.raises(WorkloadError, match="phase end"):
        measurements.finish(1.25, [])
    report = measurements.finish(1.5, [Counts(offered=2, accepted=1)])
    assert report["accepted"] == 1
    assert report["accepted_tps"] == pytest.approx(2 / 3)
    measurements.begin("confirmation", 2, 1.5, 2.5)
    with pytest.raises(WorkloadError, match="outside its phase"):
        measurements.receipt(tx_hash, receipt(tx_hash, 1), 1.375, True)
    measurements.receipt(tx_hash, receipt(tx_hash, 1), 1.5, True)
    report = measurements.finish(2.5, [])
    assert report["successful_finalized"] == 1
    assert report["backlog_change"] == -1


def test_reconciled_submission_remains_ambiguous_in_phase_counters() -> None:
    measurements = AdaptiveMeasurements()
    tx_hash = hash_at(100)
    measurements.begin("measurement", 1, 100.0, 101.0)
    measurements.accept(tx_hash, 100.0, 100.25, False)
    measurements.receipt(tx_hash, receipt(tx_hash, 1), 100.5, True)
    report = measurements.finish(101.0, [Counts(offered=1, accepted=1, finalized=1)])
    assert report["attempted"] == 1
    assert report["accepted"] == 0
    assert report["accepted_terminal_receipts"] == 0
    assert report["successful_finalized"] == 1
    assert report["ambiguous_submitted"] == report["ambiguous_reconciled"] == 1
    assert report["ambiguous_end"] == report["backlog_peak"] == 0


def test_receipt_samples_stay_bounded() -> None:
    measurements = AdaptiveMeasurements()
    measurements.begin("measurement", 10, 100.0, 101.0)
    for number in range(10):
        tx_hash = hash_at(100 + number)
        submitted_at = 100.0 + number / 10
        measurements.accept(tx_hash, submitted_at, submitted_at, True)
        measurements.receipt(tx_hash, receipt(tx_hash, number), submitted_at, True)
    report = measurements.finish(101.0, [Counts(offered=10, accepted=10)])
    assert len(measurements.receipt_samples) == RECEIPT_SAMPLE_LIMIT
    assert report["receipt_samples"][-1]["observed_at_monotonic"] == 100.9
    assert measurements.report_cohorts(101.0)[0]["sample_count"] == 10


class BlockRpc(Rpc):
    def __init__(self) -> None:
        self.blocks: dict[int, dict[str, Any]] = {}
        self.head = 0
        self.failed = False

    def add_block(
        self,
        height: int,
        transactions: Sequence[str] = (),
        *,
        block_hash: str | None = None,
        parent: str | None = None,
    ) -> None:
        self.blocks[height] = {
            "number": hex(height),
            "hash": block_hash or hash_at(height),
            "parentHash": parent or hash_at(max(height - 1, 0)),
            "transactions": list(transactions),
        }
        self.head = height

    def call(self, method: str, params: Sequence[object], deadline: float) -> Any:
        assert method == "eth_getBlockByNumber"
        assert list(params) == ["finalized", False]
        if self.failed:
            raise WorkloadError("No valid response for eth_getBlockByNumber.")
        return self.blocks[self.head]

    def batch(
        self, method: str, arguments: Sequence[Sequence[object]], deadline: float
    ) -> list[Any]:
        assert method == "eth_getBlockByNumber"
        return [self.blocks.get(int(str(height), 16)) for height, _ in arguments]


def test_chain_progress_and_pending_evidence() -> None:
    rpc = BlockRpc()
    sampler = ChainSampler()
    first, second, other = map(hash_at, range(100, 103))
    rpc.add_block(0)
    anchor = sampler.sample(rpc, set(), float("inf"))
    assert anchor["height"] == 0
    assert anchor["errors"] == anchor["issues"] == []
    no_advance = sampler.sample(rpc, {first}, float("inf"))
    assert no_advance["height_advance"] == no_advance["finalized_pending"] == 0
    assert no_advance["sampled_blocks"] == []

    rpc.add_block(1, [first, other])
    rpc.add_block(2, [second])
    result = sampler.sample(rpc, {first, second}, float("inf"))
    assert result["height_advance"] == result["finalized_pending"] == 2
    assert result["issues"] == []
    assert [block["transaction_count"] for block in result["sampled_blocks"]] == [2, 1]
    assert [block["workload_pending_count"] for block in result["sampled_blocks"]] == [
        1,
        1,
    ]

    retained = sampler.sample(rpc, {second}, float("inf"))
    assert retained["height_advance"] == 0
    assert retained["finalized_pending"] == 1
    assert sampler.sample(rpc, set(), float("inf"))["finalized_pending"] == 0


def test_chain_checks_more_than_one_batch_after_a_long_measurement() -> None:
    fetched: set[int] = set()

    class BoundedBlockRpc(BlockRpc):
        def batch(
            self, method: str, arguments: Sequence[Sequence[object]], deadline: float
        ) -> list[Any]:
            assert len(arguments) <= 64
            heights = {int(str(height), 16) for height, _ in arguments}
            assert not fetched & heights
            fetched.update(heights)
            return super().batch(method, arguments, deadline)

    rpc = BoundedBlockRpc()
    sampler = ChainSampler()
    pending = hash_at(1000)
    finalized = hash_at(1001)
    rpc.add_block(0)
    sampler.sample(rpc, set(), float("inf"))
    for height in range(1, 121):
        transactions = {63: [pending], 74: [finalized]}.get(height, [])
        rpc.add_block(height, transactions)

    report = sampler.sample(
        rpc,
        {pending},
        float("inf"),
        receipt_samples=[receipt(finalized, 74) | {"blockNumber": "0x4A"}],
    )
    assert report["issues"] == report["errors"] == []
    assert report["height_advance"] == 120
    assert report["finalized_pending"] == report["receipt_samples_checked"] == 1
    assert [block["height"] for block in report["sampled_blocks"]] == list(
        range(1, 121)
    )


def test_chain_does_not_report_unverified_pending_matches_after_scan_error() -> None:
    rpc = BlockRpc()
    sampler = ChainSampler()
    tx_hash = hash_at(1000)
    rpc.add_block(0)
    sampler.sample(rpc, set(), float("inf"))
    for height in range(1, 67):
        rpc.add_block(height, [tx_hash] if height == 1 else [])
    rpc.blocks[65]["parentHash"] = hash_at(0)

    report = sampler.sample(rpc, {tx_hash}, float("inf"))
    assert report["errors"] == ["Finalized RPC blocks do not form a continuous chain."]
    assert report["sampled_blocks"] == []
    assert report["finalized_pending"] == 0


@pytest.mark.parametrize(
    "problem", ["head_hash", "parent_hash", "missing", "duplicate"]
)
def test_chain_rejects_conflicting_evidence(problem: str) -> None:
    rpc = BlockRpc()
    sampler = ChainSampler()
    tx_hash = hash_at(100)
    rpc.add_block(0, [tx_hash])
    assert sampler.sample(rpc, {tx_hash}, float("inf"))["finalized_pending"] == 1
    if problem == "head_hash":
        rpc.add_block(0, block_hash=hash_at(99))
    elif problem == "parent_hash":
        rpc.add_block(1, parent=hash_at(99))
    elif problem == "missing":
        rpc.add_block(2)
    else:
        rpc.add_block(1, [tx_hash])
    report = sampler.sample(rpc, {tx_hash}, float("inf"))
    assert report["issues"] == report["errors"]
    assert len(report["errors"]) == 1
    rpc.head = 0
    rpc.add_block(0, [tx_hash])
    assert sampler.sample(rpc, {tx_hash}, float("inf"))["errors"] == []


def test_chain_reports_scan_limit_and_rpc_failure() -> None:
    rpc = BlockRpc()
    sampler = ChainSampler()
    rpc.add_block(0)
    sampler.sample(rpc, set(), float("inf"))
    rpc.add_block(MAX_SCANNED_BLOCKS + 1)
    report = sampler.sample(rpc, set(), float("inf"))
    assert report["issues"]
    assert report["errors"] == []
    assert report["sampled_blocks"] == []
    rpc.failed = True
    report = sampler.sample(rpc, set(), float("inf"))
    assert report["errors"] == ["No valid response for eth_getBlockByNumber."]


def test_chain_checks_receipt_hash_and_transaction_membership() -> None:
    rpc = BlockRpc()
    sampler = ChainSampler()
    old, new, another = map(hash_at, range(100, 103))
    rpc.add_block(0)
    rpc.add_block(1, [old])
    rpc.add_block(2)
    sampler.sample(rpc, set(), float("inf"))
    rpc.add_block(3, [new])

    report = sampler.sample(
        rpc, set(), float("inf"), receipt_samples=[receipt(old, 1), receipt(new, 3)]
    )
    assert report["receipt_samples"] == report["receipt_samples_checked"] == 2
    assert report["errors"] == []
    assert [block["height"] for block in report["sampled_blocks"]] == [3]

    for sample in (receipt(another, 3), receipt(new, 3) | {"blockHash": hash_at(90)}):
        report = sampler.sample(rpc, set(), float("inf"), receipt_samples=[sample])
        assert report["receipt_samples"] == 1
        assert report["receipt_samples_checked"] == 0
        assert report["errors"] == [
            "A sampled receipt disagrees with its finalized RPC block."
        ]
