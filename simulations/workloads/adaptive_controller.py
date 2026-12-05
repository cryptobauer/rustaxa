"""Find the first rate with two consecutive congested windows."""

import math
from dataclasses import dataclass
from fractions import Fraction
from typing import Literal


@dataclass(frozen=True)
class WindowSnapshot:
    rate_tps: int
    complete: bool
    scheduled: int
    attempted: int
    accepted: int
    successful_finalized: int
    backlog_start: int
    backlog_end: int
    duration_seconds: float
    generator_limits: tuple[str, ...] = ()
    execution_errors: tuple[str, ...] = ()
    measurement_issues: tuple[str, ...] = ()
    finalized_pending: int = 0
    finalized_pending_start: int = 0
    receipt_poll_errors: int = 0

    @property
    def finalized_tps(self) -> float:
        return self.successful_finalized / self.duration_seconds


@dataclass(frozen=True)
class Decision:
    action: str
    reason: str
    rate_tps: int
    detail: str | None = None


class Controller:
    """Classify windows using validated scenario settings."""

    def __init__(
        self,
        start_rate_tps: int,
        rate_factor: float,
        max_rate_tps: int,
        max_rates: int,
        min_generator_coverage: float,
        min_finalized_fraction: float,
        backlog_growth_fraction: float,
        min_backlog_growth: int,
    ) -> None:
        self._rate_tps = start_rate_tps
        self._rate_factor = Fraction(str(rate_factor))
        self._max_rate_tps = max_rate_tps
        self._max_rates = max_rates
        self._min_generator_coverage = min_generator_coverage
        self._min_finalized_fraction = min_finalized_fraction
        self._backlog_growth_fraction = backlog_growth_fraction
        self._min_backlog_growth = min_backlog_growth
        self._rates_started = 1
        self._last_healthy: WindowSnapshot | None = None
        self._candidate: WindowSnapshot | None = None
        self._first_congested: WindowSnapshot | None = None
        self._confirmation: WindowSnapshot | None = None
        self._terminal_decision: Decision | None = None

    @property
    def rate_tps(self) -> int:
        return self._rate_tps

    def observe(self, window: WindowSnapshot) -> Decision:
        if self._terminal_decision is not None:
            return self._terminal_decision
        if window.execution_errors:
            return self._stop("execution_error", window.execution_errors[0])
        if window.complete and window.measurement_issues:
            return self._stop("measurement_inconclusive", window.measurement_issues[0])
        if window.receipt_poll_errors > 0:
            return self._stop("measurement_inconclusive", "receipt_poll_errors")
        if not window.complete:
            if window.generator_limits:
                return self._stop("generator_limited", window.generator_limits[0])
            return self.finish_time_limit()
        if not self._valid_counts(window):
            return self._stop(
                "measurement_inconclusive", "window_counts_do_not_reconcile"
            )
        if window.generator_limits or (
            window.scheduled > 0
            and window.attempted / window.scheduled < self._min_generator_coverage
        ):
            detail = next(iter(window.generator_limits), "submission_coverage")
            return self._stop("generator_limited", detail)
        if window.accepted == 0:
            return self._stop("measurement_inconclusive", "no_accepted_transfers")
        if window.accepted < self._min_backlog_growth:
            return self._stop(
                "measurement_inconclusive", "insufficient_accepted_transfers"
            )

        growth = window.backlog_end - window.backlog_start
        congested = self._shows_congestion(
            window.accepted, window.successful_finalized, growth
        )
        unobserved_delta = window.finalized_pending - window.finalized_pending_start
        if congested != self._shows_congestion(
            window.accepted,
            window.successful_finalized + unobserved_delta,
            growth - unobserved_delta,
        ):
            return self._stop(
                "measurement_inconclusive", "chain_and_receipts_disagree_on_congestion"
            )
        if congested:
            if self._candidate is None:
                self._candidate = window
                return Decision("hold", "congestion_candidate", self.rate_tps)
            self._first_congested = self._candidate
            self._confirmation = window
            self._candidate = None
            return self._stop("congestion_found")

        self._candidate = None
        self._last_healthy = window
        if self.rate_tps == self._max_rate_tps:
            return self._stop("ceiling_reached")
        if self._rates_started == self._max_rates:
            return self._stop("stage_limit")
        self._rate_tps = min(
            self._max_rate_tps, math.ceil(self.rate_tps * self._rate_factor)
        )
        self._rates_started += 1
        return Decision("increase", "healthy", self.rate_tps)

    def finish_time_limit(self) -> Decision:
        if self._terminal_decision is not None:
            return self._terminal_decision
        return self._stop("time_limit")

    def stop_invalid(
        self,
        reason: Literal[
            "execution_error", "generator_limited", "measurement_inconclusive"
        ],
        detail: str,
    ) -> Decision:
        return self._terminal_decision or self._stop(reason, detail)

    def report(self) -> dict[str, bool | int | float | str | None]:
        healthy = self._last_healthy
        congested = self._first_congested
        reason = self._terminal_decision.reason if self._terminal_decision else None
        return {
            "stop_reason": reason,
            "stop_detail": self._terminal_decision.detail
            if self._terminal_decision
            else None,
            "last_healthy_rate_tps": healthy.rate_tps if healthy else None,
            "first_congested_rate_tps": congested.rate_tps if congested else None,
            "last_healthy_finalized_tps": healthy.finalized_tps if healthy else None,
            "first_congested_finalized_tps": congested.finalized_tps
            if congested
            else None,
            "confirming_finalized_tps": self._confirmation.finalized_tps
            if self._confirmation
            else None,
            "congestion_pending": self._candidate is not None,
            "passed": reason == "congestion_found"
            or (
                reason in {"ceiling_reached", "stage_limit", "time_limit"}
                and healthy is not None
                and self._candidate is None
            ),
        }

    def _valid_counts(self, window: WindowSnapshot) -> bool:
        return (
            window.rate_tps == self.rate_tps
            and math.isfinite(window.duration_seconds)
            and window.duration_seconds > 0
            and 0 <= window.accepted <= window.attempted <= window.scheduled
            and window.successful_finalized >= 0
            and window.backlog_start >= 0
            and 0 <= window.finalized_pending_start <= window.backlog_start
            and 0 <= window.finalized_pending <= window.backlog_end
            and window.successful_finalized + window.finalized_pending
            >= window.finalized_pending_start
            and window.backlog_end
            == window.backlog_start + window.accepted - window.successful_finalized
        )

    def _shows_congestion(self, accepted: int, finalized: int, growth: int) -> bool:
        return (
            finalized / accepted < self._min_finalized_fraction
            and growth >= self._min_backlog_growth
            and growth / accepted >= self._backlog_growth_fraction
        )

    def _stop(self, reason: str, detail: str | None = None) -> Decision:
        self._terminal_decision = Decision("stop", reason, self.rate_tps, detail)
        return self._terminal_decision
