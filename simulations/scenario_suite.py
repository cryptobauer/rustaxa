"""Run catalog scenarios through the explicit pytest entry point."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from simulations.framework.catalog import Scenario, load_catalog

CATALOG = Path(__file__).resolve().parent / "scenarios"


@pytest.mark.parametrize(
    "scenario",
    [
        pytest.param(
            scenario, id=scenario.id, marks=getattr(pytest.mark, scenario.category)
        )
        for scenario in load_catalog(CATALOG)
    ],
)
def test_scenario(scenario: Scenario, scenario_report: dict[str, Any]) -> None:
    report = scenario_report
    if not report["passed"]:
        details = [str(report[key]) for key in ("failure", "error") if report.get(key)]
        details.extend(map(str, report.get("failures", [])))
        if first_cycle := report.get("first_failed_cycle"):
            details.append(
                f"Cycle {first_cycle['cycle']} failed the {first_cycle['criterion']} criterion"
            )
        if report.get("collection_failure"):
            details.append(
                f"Evidence collection failed: {report['collection_failure']}"
            )
        if report.get("teardown_failure"):
            details.append(f"Teardown failed: {report['teardown_failure']}")
        if not details:
            details.append("Scenario failed")
        message = [
            f"{scenario.id}: {', '.join(details)}",
            f"Report: {report['report_path']}",
        ]
        if report.get("state_retained") and report.get("resume_command"):
            message.append(f"Resume: {report['resume_command']}")
        pytest.fail("\n".join(message), pytrace=False)
