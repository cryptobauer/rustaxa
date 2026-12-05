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
        "--simulation-state-dir",
        type=Path,
        default=Path(os.environ.get("XDG_STATE_HOME", Path.home() / ".local/state"))
        / "rustaxa/simulation",
        help="Directory for simulation state.",
    )
    options.addoption(
        "--simulation-artifacts",
        type=Path,
        default=Path.home() / "artifacts/rustaxa",
        help="Directory for simulation reports and logs.",
    )
    options.addoption(
        "--simulation-timeout",
        type=_positive_integer,
        default=90,
        help="Lifecycle timeout in seconds (default: 90). Compose startup has a 120-second minimum.",
    )
    options.addoption(
        "--simulation-validator-image",
        default="localhost/rustaxa-compose-validator:dev",
        help="Validator image tag.",
    )
    options.addoption(
        "--simulation-tools-image",
        default="localhost/rustaxa-compose-tools:dev",
        help="Simulation tools image tag.",
    )
    options.addoption(
        "--simulation-set",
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
    overrides = config.getoption("--simulation-set")
    try:
        settings = parse_overrides(overrides)
        for item in items:
            if not isinstance(item, pytest.Function) or not hasattr(item, "callspec"):
                continue
            scenario = item.callspec.params.get("scenario")
            if isinstance(scenario, Scenario):
                item.stash[RESOLVED_SCENARIO] = apply_overrides(scenario, settings)
    except CatalogError as error:
        raise pytest.UsageError(str(error)) from error


@pytest.fixture
def scenario_report(request: pytest.FixtureRequest) -> dict[str, Any]:
    from simulations.framework.scenario_run import run_scenario

    resolved = request.node.stash[RESOLVED_SCENARIO]
    return run_scenario(
        resolved,
        state_dir=request.config.getoption("--simulation-state-dir"),
        artifacts=request.config.getoption("--simulation-artifacts"),
        timeout=request.config.getoption("--simulation-timeout"),
        validator_image=request.config.getoption("--simulation-validator-image"),
        tools_image=request.config.getoption("--simulation-tools-image"),
    )
