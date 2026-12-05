"""Check adaptive rate decisions with scripted window measurements."""

from dataclasses import replace

import pytest

from simulations.workloads.adaptive_controller import (
    Controller,
    Decision,
    WindowSnapshot,
)


def controller(
    *,
    start: int = 2,
    factor: float = 2,
    ceiling: int = 8,
    rates: int = 6,
    finalization: float = 0.9,
    growth: float = 0.1,
) -> Controller:
    return Controller(start, factor, ceiling, rates, 0.95, finalization, growth, 2)


def snapshot(
    rate: int,
    *,
    finalized: int = 100,
    starting_backlog: int = 5,
    duration: float = 20,
) -> WindowSnapshot:
    return WindowSnapshot(
        rate_tps=rate,
        complete=True,
        scheduled=100,
        attempted=100,
        accepted=100,
        successful_finalized=finalized,
        backlog_start=starting_backlog,
        backlog_end=starting_backlog + 100 - finalized,
        duration_seconds=duration,
    )


def test_ramp_reaches_ceiling_once_and_reports_measured_tps() -> None:
    search = controller(ceiling=7)
    assert search.rate_tps == 2
    assert search.observe(snapshot(2)) == Decision("increase", "healthy", 4)
    assert search.observe(snapshot(4)) == Decision("increase", "healthy", 7)
    assert search.observe(snapshot(7, duration=25)) == Decision(
        "stop", "ceiling_reached", 7
    )
    assert search.report()["last_healthy_rate_tps"] == 7
    assert search.report()["last_healthy_finalized_tps"] == 4
    assert search.report()["first_congested_rate_tps"] is None
    assert search.report()["passed"] is True


@pytest.mark.parametrize(("factor", "rate"), [(1.1, 110), (1.111, 112)])
def test_rate_increase_rounds_up_the_configured_product(
    factor: float, rate: int
) -> None:
    search = controller(start=100, factor=factor, ceiling=150)
    assert search.observe(snapshot(100)) == Decision("increase", "healthy", rate)


def test_healthy_confirmation_clears_transient_congestion_and_counts_late_receipts() -> (
    None
):
    search = controller()
    assert search.observe(snapshot(2, finalized=80)) == Decision(
        "hold", "congestion_candidate", 2
    )
    assert search.report()["congestion_pending"] is True
    assert search.observe(snapshot(2, finalized=110, starting_backlog=25)) == Decision(
        "increase", "healthy", 4
    )
    assert search.report()["congestion_pending"] is False
    assert search.report()["last_healthy_finalized_tps"] == 5.5
    assert search.observe(snapshot(4, finalized=110, starting_backlog=15)) == Decision(
        "increase", "healthy", 8
    )


def test_confirmed_crossing_reports_first_window_and_confirmation() -> None:
    search = controller()
    search.observe(snapshot(2, duration=25))
    assert search.observe(snapshot(4, finalized=80)) == Decision(
        "hold", "congestion_candidate", 4
    )
    assert search.observe(snapshot(4, finalized=60, starting_backlog=25)) == Decision(
        "stop", "congestion_found", 4
    )
    assert search.report() == {
        "stop_reason": "congestion_found",
        "stop_detail": None,
        "last_healthy_rate_tps": 2,
        "first_congested_rate_tps": 4,
        "last_healthy_finalized_tps": 4,
        "first_congested_finalized_tps": 4,
        "confirming_finalized_tps": 3,
        "congestion_pending": False,
        "passed": True,
    }
    assert search.finish_time_limit() == Decision("stop", "congestion_found", 4)


def test_first_rate_crossing_has_no_healthy_bound() -> None:
    search = controller(rates=1)
    search.observe(snapshot(2, finalized=80))
    assert search.observe(snapshot(2, finalized=80, starting_backlog=25)) == Decision(
        "stop", "congestion_found", 2
    )
    assert search.report()["last_healthy_rate_tps"] is None
    assert search.report()["first_congested_rate_tps"] == 2
    assert search.report()["passed"] is True


def test_finalization_equality_is_healthy_and_backlog_equality_can_be_congested() -> (
    None
):
    assert controller().observe(snapshot(2, finalized=90)) == Decision(
        "increase", "healthy", 4
    )
    assert controller(finalization=0.95).observe(snapshot(2, finalized=90)) == Decision(
        "hold", "congestion_candidate", 2
    )


def test_absolute_backlog_threshold_is_inclusive() -> None:
    window = replace(snapshot(2), accepted=5, successful_finalized=4, backlog_end=6)
    assert controller().observe(window) == Decision("increase", "healthy", 4)
    assert controller().observe(
        replace(window, successful_finalized=3, backlog_end=7)
    ) == Decision("hold", "congestion_candidate", 2)


def test_stage_limit_does_not_require_reaching_the_ceiling() -> None:
    search = controller(rates=2)
    search.observe(snapshot(2))
    assert search.observe(snapshot(4)) == Decision("stop", "stage_limit", 4)
    assert search.report()["last_healthy_rate_tps"] == 4
    assert search.report()["passed"] is True


@pytest.mark.parametrize("partial", [True, False])
def test_time_limit_during_confirmation_keeps_signal_without_a_bound(
    partial: bool,
) -> None:
    search = controller()
    search.observe(snapshot(2))
    search.observe(snapshot(4, finalized=80))
    decision = (
        search.observe(replace(snapshot(4, finalized=80), complete=False))
        if partial
        else search.finish_time_limit()
    )
    assert decision == Decision("stop", "time_limit", 4)
    assert search.report()["congestion_pending"] is True
    assert search.report()["last_healthy_rate_tps"] == 2
    assert search.report()["first_congested_rate_tps"] is None
    assert search.report()["passed"] is False


@pytest.mark.parametrize("measurement_issues", [(), ("chain sample unavailable",)])
def test_time_limit_passes_only_if_a_complete_healthy_window_exists(
    measurement_issues: tuple[str, ...],
) -> None:
    search = controller()
    assert search.finish_time_limit() == Decision("stop", "time_limit", 2)
    assert search.report()["passed"] is False
    search = controller()
    search.observe(snapshot(2))
    assert search.observe(
        replace(snapshot(4), complete=False, measurement_issues=measurement_issues)
    ) == Decision("stop", "time_limit", 4)
    assert search.report()["last_healthy_rate_tps"] == 2
    assert search.report()["passed"] is True


@pytest.mark.parametrize(
    ("complete", "generator_limits", "measurement_issues"),
    [
        (True, (), ()),
        (False, (), ()),
        (False, ("pending cap",), ("chain sample unavailable",)),
    ],
)
def test_receipt_poll_errors_prevent_a_successful_verdict(
    complete: bool,
    generator_limits: tuple[str, ...],
    measurement_issues: tuple[str, ...],
) -> None:
    search = controller()
    assert search.observe(snapshot(2)) == Decision("increase", "healthy", 4)
    window = replace(
        snapshot(4, finalized=80),
        complete=complete,
        receipt_poll_errors=1,
        generator_limits=generator_limits,
        measurement_issues=measurement_issues,
    )
    assert search.observe(window) == Decision(
        "stop", "measurement_inconclusive", 4, "receipt_poll_errors"
    )
    assert search.report()["last_healthy_rate_tps"] == 2
    assert search.report()["first_congested_rate_tps"] is None
    assert search.report()["passed"] is False


@pytest.mark.parametrize(
    ("window", "decision"),
    [
        (
            replace(snapshot(2, finalized=80), generator_limits=("pending cap",)),
            Decision("stop", "generator_limited", 2, "pending cap"),
        ),
        (
            replace(
                snapshot(2, finalized=70), attempted=94, accepted=94, backlog_end=29
            ),
            Decision("stop", "generator_limited", 2, "submission_coverage"),
        ),
        (
            replace(
                snapshot(2, finalized=70), attempted=95, accepted=95, backlog_end=30
            ),
            Decision("hold", "congestion_candidate", 2),
        ),
        (
            replace(snapshot(2), accepted=0, successful_finalized=0, backlog_end=5),
            Decision("stop", "measurement_inconclusive", 2, "no_accepted_transfers"),
        ),
        (
            replace(
                snapshot(2, finalized=80),
                measurement_issues=("chain sample late",),
                receipt_poll_errors=1,
            ),
            Decision("stop", "measurement_inconclusive", 2, "chain sample late"),
        ),
        (
            replace(snapshot(2, finalized=80), backlog_end=23),
            Decision(
                "stop", "measurement_inconclusive", 2, "window_counts_do_not_reconcile"
            ),
        ),
        (
            replace(snapshot(2), duration_seconds=0),
            Decision(
                "stop", "measurement_inconclusive", 2, "window_counts_do_not_reconcile"
            ),
        ),
        (
            snapshot(4),
            Decision(
                "stop", "measurement_inconclusive", 2, "window_counts_do_not_reconcile"
            ),
        ),
        (
            replace(
                snapshot(2),
                complete=False,
                execution_errors=("failed receipt",),
                generator_limits=("pending cap",),
                measurement_issues=("chain sample late",),
                receipt_poll_errors=1,
            ),
            Decision("stop", "execution_error", 2, "failed receipt"),
        ),
    ],
)
def test_only_valid_generator_windows_can_signal_congestion(
    window: WindowSnapshot, decision: Decision
) -> None:
    search = controller()
    assert search.observe(window) == decision
    assert search.report()["passed"] is False
    assert search.report()["first_congested_rate_tps"] is None


@pytest.mark.parametrize(
    ("growth", "finalized_pending", "decision"),
    [
        (
            0.05,
            10,
            Decision(
                "stop",
                "measurement_inconclusive",
                2,
                "chain_and_receipts_disagree_on_congestion",
            ),
        ),
        (
            0.20,
            1,
            Decision(
                "stop",
                "measurement_inconclusive",
                2,
                "chain_and_receipts_disagree_on_congestion",
            ),
        ),
        (0.10, 1, Decision("hold", "congestion_candidate", 2)),
    ],
)
def test_chain_observation_checks_if_pending_receipts_explain_the_signal(
    growth: float, finalized_pending: int, decision: Decision
) -> None:
    search = controller(growth=growth)
    assert (
        search.observe(
            replace(snapshot(2, finalized=80), finalized_pending=finalized_pending)
        )
        == decision
    )
    assert search.report()["first_congested_rate_tps"] is None


def test_small_sample_cannot_establish_a_healthy_bound() -> None:
    search = controller()
    window = replace(snapshot(2), accepted=1, successful_finalized=0, backlog_end=6)
    assert search.observe(window) == Decision(
        "stop", "measurement_inconclusive", 2, "insufficient_accepted_transfers"
    )
    assert search.report()["last_healthy_rate_tps"] is None
