"""Check repeated burst submissions and recovery with a deterministic clock."""

import math
from pathlib import Path
from typing import Any

import pytest

from simulations.tests import test_transfer_scenarios
from simulations.tests.test_transfer_scenarios import FakeRpc, run_scenario
from simulations.workloads.transfer_scenarios import ReceiptObserver

repeated_network = test_transfer_scenarios.fake_network


def run_repeated_burst(
    network: tuple[FakeRpc, Path, Path],
    *,
    parameters: dict[str, Any] | None = None,
    expect: dict[str, Any] | None = None,
    on_receipt: ReceiptObserver | None = None,
) -> dict[str, Any]:
    return run_scenario(
        network,
        parameters={
            "shape": "repeated-burst",
            "cycles": 3,
            "rates_tps": [2, 4, 2],
            "warmup_seconds": 1,
            "recovery_seconds": 2,
            **(parameters or {}),
        },
        expect={
            "recovery_timeout_seconds": 0.75,
            "recovery_observation_seconds": 2.5,
            "max_recovery_p95_ratio": 2,
            **(expect or {}),
        },
        on_receipt=on_receipt,
    )


def middle_cycle_report(network: tuple[FakeRpc, Path, Path]) -> dict[str, Any]:
    network[0].delay = lambda submitted: {
        110.5: 1.25,
        114.5: 0.5,
    }.get(submitted, 0.20)
    return run_repeated_burst(network)


def test_middle_cycle_failure_survives_last_cycle_and_drain(
    repeated_network: tuple[FakeRpc, Path, Path],
) -> None:
    report = middle_cycle_report(repeated_network)
    (stage,) = report["stages"]
    assert report["failures"] == ["max_recovery_p95_ratio"]
    assert not report["passed"]
    assert report["first_failed_cycle"] == {
        "cycle": 2,
        "criterion": "max_recovery_p95_ratio",
    }
    assert stage["first_failed_cycle"] == report["first_failed_cycle"]
    assert stage["pending_cleared"]
    assert stage["drain"]["outstanding_after_drain"] == 0
    assert stage["drain"]["successful_finalized"] == 1
    assert stage["warmup"]["submitted"] == 2
    assert stage["phases"]["baseline"]["submitted"] == 4
    assert stage["measurement"]["submitted"] == 40
    cycles = stage["cycles"]
    assert [cycle["cycle"] for cycle in cycles] == [1, 2, 3]
    assert [cycle["passed"] for cycle in cycles] == [True, False, True]
    assert [cycle["burst_start_offset_seconds"] for cycle in cycles] == [3, 7, 11]
    assert [cycle["recovery_start_offset_seconds"] for cycle in cycles] == [5, 9, 13]
    assert [cycle["recovery_end_offset_seconds"] for cycle in cycles] == [7, 11, 15]
    assert [cycle["backlog_deadline_offset_seconds"] for cycle in cycles] == [
        5.75,
        9.75,
        13.75,
    ]
    assert [cycle["observation_cutoff_offset_seconds"] for cycle in cycles] == [
        7.5,
        11.5,
        15.5,
    ]
    assert [cycle["baseline_p95_seconds"] for cycle in cycles] == [0.25] * 3
    assert [cycle["burst"]["submitted"] for cycle in cycles] == [8] * 3
    assert [cycle["recovery"]["successful_finalized"] for cycle in cycles] == [4] * 3
    assert [cycle["recovery_cohort_size"] for cycle in cycles] == [4, 4, 4]
    assert [cycle["recovery_receipts_by_deadline"] for cycle in cycles] == [4, 3, 4]
    assert cycles[1]["recovery_p95_lower_bound_seconds"] == 1
    assert cycles[1]["recovery_latency_verdict"] == "threshold_exceeded"
    assert cycles[2]["recovery_p95_seconds"] == 0.5


def test_later_windows_keep_receipts_in_their_submission_cycle(
    repeated_network: tuple[FakeRpc, Path, Path],
) -> None:
    repeated_network[0].delay = lambda submitted: {
        104.75: 3.25,
        106.5: 0.75,
    }.get(submitted, 0.20)
    report = run_repeated_burst(
        repeated_network,
        parameters={"cycles": 2},
        expect={"max_recovery_p95_ratio": 3},
    )
    (stage,) = report["stages"]
    first, second = stage["cycles"]
    assert report["first_failed_cycle"] == {
        "cycle": 1,
        "criterion": "recovery_timeout_seconds",
    }
    assert report["failures"] == ["recovery_timeout_seconds"]
    assert first["burst_outstanding_at_recovery_start"] == 1
    assert first["burst_backlog_clear_seconds"] == 3
    assert first["burst"]["successful_finalized"] == 8
    assert first["recovery"]["successful_finalized"] == 4
    assert first["recovery_receipts_by_deadline"] == 4
    assert first["recovery_p95_seconds"] == 0.75
    assert first["recovery_latency_verdict"] == "passed"
    assert second["burst"]["finalized_during_window"] == 9
    assert second["burst"]["successful_finalized"] == 8
    assert second["burst_backlog_clear_seconds"] == 0
    assert second["recovery_receipts_by_deadline"] == 4
    assert second["recovery_p95_seconds"] == 0.25
    assert second["passed"]


@pytest.mark.parametrize(("batch_delay", "passes"), [(0.2, True), (0.21, False)])
def test_fractional_backlog_deadline_includes_receipt_at_deadline(
    repeated_network: tuple[FakeRpc, Path, Path], batch_delay: float, passes: bool
) -> None:
    repeated_network[0].receipt_batch_delay = lambda observed: (
        batch_delay if observed == 105 else 0
    )
    report = run_repeated_burst(
        repeated_network,
        parameters={"cycles": 2},
        expect={"recovery_timeout_seconds": 0.2},
    )
    (stage,) = report["stages"]
    first, second = stage["cycles"]
    assert first["burst_backlog_clear_seconds"] == pytest.approx(batch_delay)
    assert first["backlog_deadline_offset_seconds"] == pytest.approx(5.2)
    assert first["passed"] is passes
    assert second["passed"]
    assert report["passed"] is passes
    assert report["first_failed_cycle"] == (
        None if passes else {"cycle": 1, "criterion": "recovery_timeout_seconds"}
    )


def test_recovery_cutoff_precedes_the_exclusive_drain_deadline(
    repeated_network: tuple[FakeRpc, Path, Path],
) -> None:
    repeated_network[0].delay = lambda submitted: 100 if submitted == 110.5 else 0.20
    duration = math.nextafter(5.0, 0.0)
    report = run_repeated_burst(
        repeated_network,
        parameters={"cycles": 2},
        expect={"recovery_observation_seconds": duration},
    )
    (stage,) = report["stages"]
    first, last = stage["cycles"]
    assert first["observation_cutoff_offset_seconds"] == 10
    assert last["observation_deadline_seconds"] == duration
    assert stage["drain"]["duration_seconds"] == 3
    assert stage["drain"]["outstanding_after_drain"] == 1
    drain_deadline = 114.0
    cutoff = math.nextafter(drain_deadline, -math.inf)
    assert last["observation_cutoff_offset_seconds"] == cutoff - 100
    assert last["recovery_p95_lower_bound_seconds"] == cutoff - 110.5


@pytest.mark.parametrize(
    ("p95_limit", "verdict"),
    [(0.5, "threshold_exceeded"), (2.0, "insufficient_observations")],
)
def test_unresolved_recovery_receipt_keeps_its_cutoff_age(
    repeated_network: tuple[FakeRpc, Path, Path], p95_limit: float, verdict: str
) -> None:
    repeated_network[0].delay = lambda submitted: 100 if submitted == 106.5 else 0.20
    report = run_repeated_burst(
        repeated_network,
        parameters={"cycles": 2},
        expect={"max_recovery_p95_ratio": p95_limit / 0.25},
    )
    (stage,) = report["stages"]
    first, second = stage["cycles"]
    assert stage["drain"]["outstanding_after_drain"] == 1
    assert stage["drain"]["duration_seconds"] == 3
    assert report["first_failed_cycle"] == {
        "cycle": 1,
        "criterion": "max_recovery_p95_ratio",
    }
    assert first["recovery"]["outstanding_after_drain"] == 1
    assert first["recovery_cohort_size"] == 4
    assert first["recovery_receipts_by_deadline"] == 3
    assert first["recovery_p95_required_receipts"] == 4
    assert first["recovery_p95_seconds"] is None
    assert first["recovery_p95_lower_bound_seconds"] == 1
    assert first["recovery_p95_limit_seconds"] == p95_limit
    assert first["recovery_latency_verdict"] == verdict
    assert second["passed"]


def test_recovery_rank_allows_one_late_receipt_without_double_counting(
    repeated_network: tuple[FakeRpc, Path, Path],
) -> None:
    repeated_network[0].delay = lambda submitted: {
        107.375: 2,
    }.get(submitted, 0.05)
    hashes: list[str] = []
    report = run_repeated_burst(
        repeated_network,
        parameters={"cycles": 2, "rates_tps": [8, 16, 8], "recovery_seconds": 2.5},
        expect={"recovery_observation_seconds": 3, "max_recovery_p95_ratio": 1},
        on_receipt=lambda receipt, _: hashes.append(receipt["transactionHash"]),
    )
    (stage,) = report["stages"]
    first, second = stage["cycles"]
    assert report["passed"], report["failures"]
    assert report["first_failed_cycle"] is None
    assert stage["first_failed_cycle"] is None
    assert first["recovery_cohort_size"] == second["recovery_cohort_size"] == 20
    assert first["recovery_p95_required_receipts"] == 19
    assert first["recovery_receipts_by_deadline"] == 19
    assert second["recovery_receipts_by_deadline"] == 20
    assert first["recovery_p95_seconds"] == second["recovery_p95_seconds"] == 0.25
    assert len(hashes) == len(set(hashes)) == 128


@pytest.mark.parametrize(
    ("first_delay", "second_delay", "limit", "outstanding", "first_cycle_failed"),
    [
        pytest.param(100, 0.05, 0, 1, True, id="cycle-backlog"),
        pytest.param(5, 0.05, 0, 0, False, id="receipt-during-drain"),
        pytest.param(100, 100, 1, 2, False, id="aggregate-only"),
    ],
)
def test_repeated_burst_attributes_final_drain_backlog(
    repeated_network: tuple[FakeRpc, Path, Path],
    first_delay: float,
    second_delay: float,
    limit: int,
    outstanding: int,
    first_cycle_failed: bool,
) -> None:
    repeated_network[0].delay = lambda submitted: {
        107.375: first_delay,
        111.875: second_delay,
    }.get(submitted, 0.05)
    observed_receipts: dict[str, float] = {}
    report = run_repeated_burst(
        repeated_network,
        parameters={"cycles": 2, "rates_tps": [8, 16, 8], "recovery_seconds": 2.5},
        expect={
            "recovery_observation_seconds": 3,
            "max_recovery_p95_ratio": 1,
            "outstanding_after_drain": limit,
            "min_finalized_ratio": 0.98,
        },
        on_receipt=lambda receipt, observed_at: observed_receipts.update(
            {receipt["transactionHash"]: observed_at}
        ),
    )
    (stage,) = report["stages"]
    first, second = stage["cycles"]
    assert first["recovery_cohort_size"] == second["recovery_cohort_size"] == 20
    assert first["recovery_p95_required_receipts"] == 19
    assert first["recovery_receipts_by_deadline"] == 19
    assert (
        first["recovery_latency_verdict"]
        == second["recovery_latency_verdict"]
        == "passed"
    )
    assert first["recovery_p95_seconds"] == second["recovery_p95_seconds"] == 0.25
    assert stage["drain"]["outstanding_after_drain"] == outstanding
    if first_delay == 5:
        assert stage["drain"]["successful_finalized"] >= 1
        assert first["recovery"]["successful_finalized"] == 20
        (late_hash,) = [
            tx_hash
            for tx_hash, (available, _) in repeated_network[0].accepted.items()
            if available == 112.375
        ]
        assert observed_receipts[late_hash] >= 112
    assert report["passed"] is (outstanding == 0)
    assert first["passed"] is not first_cycle_failed
    assert second["passed"]
    assert report["first_failed_cycle"] == (
        {"cycle": 1, "criterion": "outstanding_after_drain"}
        if first_cycle_failed
        else None
    )
    assert first["failures"] == (
        ["outstanding_after_drain"] if first_cycle_failed else []
    )
    assert report["failures"] == (["outstanding_after_drain"] if outstanding else [])
    assert (
        first["outstanding_after_drain"]
        == first["recovery"]["outstanding_after_drain"]
        == int(first_delay == 100)
    )
    assert (
        second["outstanding_after_drain"]
        == second["recovery"]["outstanding_after_drain"]
        == int(second_delay == 100)
    )


@pytest.mark.parametrize(
    ("status", "priority"),
    [("0x1", "generator_saturated"), ("0x0", "failed_receipts")],
)
def test_first_cycle_failure_prioritizes_execution_and_generator_limits(
    repeated_network: tuple[FakeRpc, Path, Path], status: str, priority: str
) -> None:
    repeated_network[0].status = status
    repeated_network[0].delay = lambda submitted: 3.25 if submitted == 103 else 0.20
    report = run_repeated_burst(
        repeated_network,
        parameters={"cycles": 2, "max_pending": 1},
    )
    (stage,) = report["stages"]
    first, second = stage["cycles"]
    assert report["inconclusive"]
    assert report["first_failed_cycle"] == {"cycle": 1, "criterion": priority}
    assert stage["first_failed_cycle"] == report["first_failed_cycle"]
    assert first["generator_limits"] == ["skipped_pending_limit"]
    assert first["burst"]["submitted"] == 1
    assert "recovery_timeout_seconds" in first["failures"]
    assert "generator_saturated" in first["failures"]
    assert first["failures"][0] == priority
    assert second["generator_limits"] == []
    assert second["passed"] is (status == "0x1")


@pytest.mark.parametrize("max_rejected", [0, 1])
def test_first_rejection_failure_identifies_cycle_when_attributable(
    repeated_network: tuple[FakeRpc, Path, Path], max_rejected: int
) -> None:
    repeated_network[0].reject = lambda submitted: submitted in {103, 107}
    report = run_repeated_burst(
        repeated_network,
        parameters={"cycles": 2},
        expect={"max_rejected": max_rejected, "min_finalized_ratio": 0.9},
    )
    (stage,) = report["stages"]
    first, second = stage["cycles"]
    assert first["burst"]["rejected"] == second["burst"]["rejected"] == 1
    assert report["failures"] == ["max_rejected"]
    assert not report["passed"]
    assert stage["first_failed_cycle"] == report["first_failed_cycle"]
    if max_rejected == 0:
        assert first["failures"] == second["failures"] == ["max_rejected"]
        assert report["first_failed_cycle"] == {
            "cycle": 1,
            "criterion": "max_rejected",
        }
    else:
        assert first["passed"] and second["passed"]
        assert report["first_failed_cycle"] is None
