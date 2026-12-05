from __future__ import annotations

import hashlib
import json
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

from simulations.framework.catalog import (
    CatalogError,
    apply_overrides,
    load_catalog,
    parse_overrides,
)

ROOT = Path(__file__).resolve().parents[2]
CATALOG = ROOT / "simulations" / "scenarios"
SUITE = "simulations/scenario_suite.py"
IDS = [
    "demo/payment-inclusion",
    "demo/transfer-and-resume",
    "load/rpc-reads-during-transfers",
    "load/steady-transfers",
    "load/sustained-transfer-capacity",
    "load/transfer-soak",
    "load/two-sender-transfers",
    "recovery/rpc-node-outage",
    "recovery/validator-restart",
    "recovery/validator-restart-under-load",
    "stress/adaptive-congestion",
    "stress/burst-and-recover",
    "stress/repeated-burst-recovery",
    "stress/transfer-staircase",
]


def test_catalog_derives_ids_and_source_digests() -> None:
    scenarios = load_catalog(CATALOG)
    assert [scenario.id for scenario in scenarios] == IDS
    for scenario in scenarios:
        assert scenario.category == scenario.id.split("/")[0]
        raw = (CATALOG / f"{scenario.id}.json").read_bytes()
        assert scenario.digest == hashlib.sha256(raw).hexdigest()
    steady = next(
        scenario for scenario in scenarios if scenario.id == "load/steady-transfers"
    )
    assert steady.parameters["shape"] == "steady"
    assert steady.parameters["senders"] == 8


@pytest.mark.parametrize(
    ("scenario_id", "section", "field", "value", "message"),
    [
        ("load/steady-transfers", None, "schema_version", True, "schema_version"),
        ("load/steady-transfers", None, "purpose", " ", "purpose"),
        ("load/steady-transfers", None, "profile", "staging", "unknown profile"),
        (
            "load/steady-transfers",
            None,
            "profile",
            "demo",
            "requires the integration profile",
        ),
        ("load/steady-transfers", None, "driver", "transfers", "unknown driver"),
        ("load/steady-transfers", None, "id", "other", "unknown scenario fields"),
        ("load/steady-transfers", None, "parameters", {}, "missing parameter fields"),
        ("load/steady-transfers", None, "expect", [], "expect must be an object"),
        ("load/steady-transfers", "parameters", "typo", 1, "unknown parameter fields"),
        ("load/steady-transfers", "parameters", "rates_tps", [True], "rates_tps entry"),
        (
            "load/steady-transfers",
            "parameters",
            "rates_tps",
            [1, 2],
            "one rates_tps entry",
        ),
        (
            "load/steady-transfers",
            "parameters",
            "measure_seconds",
            0,
            "measure_seconds",
        ),
        ("load/steady-transfers", "parameters", "workers", -2, "workers"),
        ("load/steady-transfers", "parameters", "senders", 65, "senders"),
        (
            "load/steady-transfers",
            "parameters",
            "shape",
            "ramp",
            "shape must be steady",
        ),
        (
            "load/steady-transfers",
            "expect",
            "min_finalized_ratio",
            1.01,
            "min_finalized_ratio",
        ),
        (
            "load/steady-transfers",
            "expect",
            "outstanding_after_drain",
            0.0,
            "outstanding_after_drain",
        ),
        ("load/steady-transfers", "expect", "typo", None, "unknown expectation fields"),
        (
            "stress/transfer-staircase",
            "parameters",
            "rates_tps",
            [2, 2],
            "increasing rates",
        ),
        (
            "stress/transfer-staircase",
            "expect",
            "expect_threshold_crossing",
            "true",
            "must be a boolean",
        ),
        (
            "stress/burst-and-recover",
            "parameters",
            "rates_tps",
            [1, 2, 3],
            "baseline again",
        ),
        (
            "stress/burst-and-recover",
            "parameters",
            "recovery_seconds",
            4,
            "within recovery_seconds",
        ),
        (
            "stress/burst-and-recover",
            "expect",
            "recovery_observation_seconds",
            49,
            "at most 48",
        ),
        (
            "stress/repeated-burst-recovery",
            "parameters",
            "cycles",
            1,
            "cycles must be an integer from 2 to 8",
        ),
        (
            "stress/repeated-burst-recovery",
            "parameters",
            "cycles",
            9,
            "cycles must be an integer from 2 to 8",
        ),
        (
            "stress/repeated-burst-recovery",
            "expect",
            "recovery_observation_seconds",
            17,
            "must cover the recovery submission window",
        ),
        (
            "stress/repeated-burst-recovery",
            "expect",
            "recovery_observation_seconds",
            49,
            "at most 48",
        ),
        (
            "stress/repeated-burst-recovery",
            "expect",
            "recovery_observation_seconds",
            48,
            "must precede the final drain deadline",
        ),
        (
            "load/transfer-soak",
            "parameters",
            "window_seconds",
            45,
            "complete soak windows",
        ),
        (
            "stress/repeated-burst-recovery",
            "parameters",
            "cycles",
            1,
            "cycles must be an integer from 2 to 8",
        ),
        (
            "stress/repeated-burst-recovery",
            "parameters",
            "cycles",
            9,
            "cycles must be an integer from 2 to 8",
        ),
        (
            "stress/repeated-burst-recovery",
            "expect",
            "recovery_observation_seconds",
            17,
            "must cover the recovery submission window",
        ),
        (
            "stress/repeated-burst-recovery",
            "expect",
            "recovery_observation_seconds",
            49,
            "at most 48",
        ),
        (
            "stress/repeated-burst-recovery",
            "expect",
            "recovery_observation_seconds",
            48,
            "must precede the final drain deadline",
        ),
        (
            "load/transfer-soak",
            "parameters",
            "window_seconds",
            1,
            "complete soak windows",
        ),
        (
            "load/rpc-reads-during-transfers",
            "expect",
            "min_read_success_ratio",
            -1,
            "min_read_success_ratio",
        ),
        (
            "recovery/validator-restart",
            "parameters",
            "node",
            "rpc-node-0",
            "must name a validator",
        ),
        (
            "recovery/validator-restart-under-load",
            "parameters",
            "offline_seconds",
            30,
            "shorter than measure_seconds",
        ),
    ],
)
def test_catalog_rejects_invalid_fields(
    tmp_path: Path,
    scenario_id: str,
    section: str | None,
    field: str,
    value: Any,
    message: str,
) -> None:
    relative = f"{scenario_id}.json"
    data = json.loads((CATALOG / relative).read_bytes())
    fields = data if section is None else data[section]
    fields[field] = value
    target = tmp_path / relative
    target.parent.mkdir()
    target.write_text(json.dumps(data))
    with pytest.raises(CatalogError, match=message) as error:
        load_catalog(tmp_path)
    assert str(target) in str(error.value)


@pytest.mark.parametrize(
    "relative",
    ["steady.json", "load/Steady.json", "other/steady.json", "load/sub/steady.json"],
)
def test_catalog_rejects_invalid_paths(tmp_path: Path, relative: str) -> None:
    target = tmp_path / relative
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text("{}")
    with pytest.raises(CatalogError, match="scenario path must be"):
        load_catalog(tmp_path)


@pytest.mark.parametrize(
    ("original", "example", "message"),
    [
        ('"workers": 2', '"workers": 2, "workers": 4', "duplicate field 'workers'"),
        ('"workers": 2', '"workers": NaN', "invalid JSON number NaN"),
        (
            '"max_rejected": 0',
            '"max_rejected": 0, "max_p95_seconds": 1e309',
            "max_p95_seconds",
        ),
        ('"workers": 2', '"workers":', "Expecting value"),
    ],
)
def test_catalog_rejects_invalid_json_fields(
    tmp_path: Path, original: str, example: str, message: str
) -> None:
    relative = "load/steady-transfers.json"
    target = tmp_path / relative
    target.parent.mkdir()
    target.write_text((CATALOG / relative).read_text().replace(original, example))
    with pytest.raises(CatalogError, match=message):
        load_catalog(tmp_path)


def test_catalog_rejects_empty_directory(tmp_path: Path) -> None:
    with pytest.raises(CatalogError, match="no scenario definitions found"):
        load_catalog(tmp_path)


def test_overrides_preserve_catalog_definition() -> None:
    steady = next(
        scenario
        for scenario in load_catalog(CATALOG)
        if scenario.id == "load/steady-transfers"
    )
    overrides = parse_overrides(["rates_tps=[3]", "expect.min_finalized_tps=10"])
    resolved = apply_overrides(steady, overrides)
    assert resolved.parameters["rates_tps"] == [3]
    assert resolved.expect["min_finalized_tps"] == 10
    assert resolved.overrides == overrides
    assert resolved.digest == steady.digest
    assert steady.parameters["rates_tps"] == [2]
    assert "min_finalized_tps" not in steady.expect
    assert steady.overrides == {}


@pytest.mark.parametrize(
    ("settings", "message"),
    [
        (["workers"], "expected NAME=JSON"),
        (["workers=two"], "invalid JSON for --simulation-set workers"),
        (["workers=2", "workers=4"], "duplicate --simulation-set for workers"),
        (["rates_tps=[1, 2]"], "one rates_tps entry"),
        (["expect.max_p95_seconds=1e309"], "max_p95_seconds"),
        (["typo=1"], "unknown parameter fields"),
    ],
)
def test_overrides_reject_invalid_settings(settings: list[str], message: str) -> None:
    steady = next(
        scenario
        for scenario in load_catalog(CATALOG)
        if scenario.id == "load/steady-transfers"
    )
    with pytest.raises(CatalogError, match=message):
        apply_overrides(steady, parse_overrides(settings))


def test_repeated_burst_rejects_fractional_cutoff_equal_to_drain_end() -> None:
    scenario = next(
        case
        for case in load_catalog(CATALOG)
        if case.id == "stress/repeated-burst-recovery"
    )
    settings = parse_overrides(
        [
            "recovery_seconds=0.1",
            "drain_timeout_seconds=0.2",
            "expect.recovery_timeout_seconds=0.1",
            "expect.recovery_observation_seconds=0.3",
        ]
    )
    with pytest.raises(CatalogError, match="must precede the final drain deadline"):
        apply_overrides(scenario, settings)


def collect(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-m", "pytest", "--collect-only", "-q", *args],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    )


@pytest.mark.parametrize(
    ("args", "expected"),
    [
        ([SUITE], IDS),
        (
            [SUITE, "-m", "stress"],
            [
                "stress/adaptive-congestion",
                "stress/burst-and-recover",
                "stress/repeated-burst-recovery",
                "stress/transfer-staircase",
            ],
        ),
        (
            [
                SUITE,
                "-m",
                "load",
                "-k",
                "steady",
                "--simulation-set",
                "measure_seconds=0.5",
            ],
            ["load/steady-transfers"],
        ),
        (
            [f"{SUITE}::test_scenario[recovery/validator-restart]"],
            ["recovery/validator-restart"],
        ),
        (
            [
                f"{SUITE}::test_scenario[stress/adaptive-congestion]",
                "--simulation-set",
                "max_rate_tps=8",
            ],
            ["stress/adaptive-congestion"],
        ),
    ],
)
def test_pytest_selects_stable_ids_offline(
    args: list[str], expected: list[str]
) -> None:
    result = collect(*args)
    assert result.returncode == 0, result.stdout + result.stderr
    nodes = [
        line for line in result.stdout.splitlines() if line.startswith(f"{SUITE}::")
    ]
    assert nodes == [
        f"{SUITE}::test_scenario[{scenario_id}]" for scenario_id in expected
    ]


def test_pytest_ordinary_discovery_omits_scenarios() -> None:
    result = collect("simulations")
    assert result.returncode == 0, result.stdout + result.stderr
    assert f"{SUITE}::" not in result.stdout


def test_pytest_invalid_override_fails_collection() -> None:
    result = collect(SUITE, "-k", "steady", "--simulation-set", "workers=false")
    assert result.returncode == pytest.ExitCode.USAGE_ERROR
    assert "load/steady-transfers: workers must be an integer" in result.stderr


@pytest.mark.parametrize(
    ("key", "value", "message"),
    [
        ("rate_factor", 1, "rate_factor"),
        ("rate_factor", float("inf"), "finite"),
        ("warmup_seconds", float("nan"), "finite"),
        ("max_rate_tps", 1, "max_rate_tps"),
        ("max_rates", 0, "max_rates"),
        ("offering_timeout_seconds", 0, "offering_timeout_seconds"),
        ("measure_seconds", 0.125, "full slot"),
        ("rates_tps", [2], "unknown parameter"),
        ("expect.outstanding_after_drain", 1, "unknown expectation"),
        ("expect.min_generator_coverage", 1.01, "min_generator_coverage"),
        ("expect.max_poll_delay_seconds", 0, "max_poll_delay_seconds"),
    ],
)
def test_adaptive_rejects_invalid_overrides(key: str, value: Any, message: str) -> None:
    scenario = next(
        scenario
        for scenario in load_catalog(CATALOG)
        if scenario.id == "stress/adaptive-congestion"
    )
    with pytest.raises(CatalogError, match=message):
        apply_overrides(scenario, {key: value})
