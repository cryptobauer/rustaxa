"""Register pytest options and validate overlays for selected scenarios."""

from __future__ import annotations

import argparse
import os
from pathlib import Path
from typing import Any

import pytest

from simulations.framework.catalog import (
    CATEGORIES,
    CatalogError,
    Scenario,
    apply_overrides,
    parse_overrides,
)

RESOLVED_SCENARIO = pytest.StashKey[Scenario]()
ENGINES = ("docker", "podman")


def _positive_integer(value: str) -> int:
    try:
        number = int(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("Specify a positive integer") from error
    if number < 1:
        raise argparse.ArgumentTypeError("Specify a positive integer")
    return number


def pytest_addoption(parser: pytest.Parser) -> None:
    options = parser.getgroup("simulation scenarios")
    options.addoption(
        "--sim-engine",
        choices=ENGINES,
        default=os.environ.get("RUSTAXA_SIM_ENGINE", "docker"),
        help="Container engine (default: RUSTAXA_SIM_ENGINE or docker).",
    )
    options.addoption(
        "--sim-state-dir",
        type=Path,
        default=Path(os.environ.get("XDG_STATE_HOME", Path.home() / ".local/state"))
        / "rustaxa/sim",
        help="Directory for simulation state.",
    )
    options.addoption(
        "--sim-artifacts",
        type=Path,
        default=Path.home() / "artifacts/rustaxa",
        help="Directory for simulation reports and logs.",
    )
    options.addoption(
        "--sim-timeout",
        type=_positive_integer,
        default=90,
        help="Lifecycle readiness timeout in seconds (default: 90).",
    )
    options.addoption(
        "--sim-validator-image",
        default="localhost/rustaxa-sim-validator:scenarios",
        help="Validator image tag.",
    )
    options.addoption(
        "--sim-tools-image",
        default="localhost/rustaxa-sim-tools:scenarios",
        help="Simulation tools image tag.",
    )
    options.addoption(
        "--sim-set",
        action="append",
        default=[],
        metavar="NAME=JSON",
        help="Set a scenario parameter or expect.NAME threshold. Can be repeated.",
    )


def pytest_configure(config: pytest.Config) -> None:
    for category in CATEGORIES:
        config.addinivalue_line(
            "markers", f"{category}: {category} simulation scenario"
        )


@pytest.hookimpl(trylast=True)
def pytest_collection_modifyitems(
    config: pytest.Config, items: list[pytest.Item]
) -> None:
    overrides = config.getoption("--sim-set")
    try:
        settings = parse_overrides(overrides)
        for item in items:
            if not isinstance(item, pytest.Function) or not hasattr(item, "callspec"):
                continue
            scenario = item.callspec.params.get("scenario")
            if isinstance(scenario, Scenario):
                if config.getoption("--sim-engine") not in ENGINES:
                    raise pytest.UsageError(
                        "RUSTAXA_SIM_ENGINE must be docker or podman"
                    )
                item.stash[RESOLVED_SCENARIO] = apply_overrides(scenario, settings)
    except CatalogError as error:
        raise pytest.UsageError(str(error)) from error


@pytest.fixture
def scenario_report(request: pytest.FixtureRequest) -> dict[str, Any]:
    from simulations.framework.scenario_run import run_scenario

    resolved = request.node.stash[RESOLVED_SCENARIO]
    return run_scenario(
        resolved,
        engine=request.config.getoption("--sim-engine"),
        state_dir=request.config.getoption("--sim-state-dir"),
        artifacts=request.config.getoption("--sim-artifacts"),
        timeout=request.config.getoption("--sim-timeout"),
        validator_image=request.config.getoption("--sim-validator-image"),
        tools_image=request.config.getoption("--sim-tools-image"),
    )
