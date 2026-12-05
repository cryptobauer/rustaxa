"""Load and validate versioned scenario definitions without a container engine."""

from __future__ import annotations

import hashlib
import json
import re
from dataclasses import dataclass, field, replace
from fractions import Fraction
from pathlib import Path
from typing import Any, NoReturn

CATEGORIES = ("demo", "load", "stress", "recovery")
NAME = re.compile(r"[a-z][a-z0-9]*(?:-[a-z0-9]+)*")
PROFILES = {
    "demo": "demo",
    "payment-inclusion": "demo",
    "rpc-restart": "integration",
    "validator-restart": "integration",
    "signed-transfers": "integration",
    "mixed-rpc": "integration",
    "restart-under-load": "integration",
}
MAX_RATE = 10_000
MAX_SECONDS = 86_400
MAX_COUNT = 2**63 - 1


class CatalogError(ValueError):
    """A scenario definition or override has an invalid value."""


@dataclass(frozen=True)
class Scenario:
    id: str
    category: str
    purpose: str
    profile: str
    driver: str
    parameters: dict[str, Any]
    expect: dict[str, Any]
    digest: str
    overrides: dict[str, Any] = field(default_factory=dict)


def _object_pairs(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise CatalogError(f"duplicate field {key!r}")
        result[key] = value
    return result


def _invalid_constant(value: str) -> NoReturn:
    raise CatalogError(f"invalid JSON number {value}")


def _json(raw: str | bytes) -> Any:
    return json.loads(
        raw, object_pairs_hook=_object_pairs, parse_constant=_invalid_constant
    )


def _object(value: Any, name: str) -> dict[str, Any]:
    if not isinstance(value, dict):
        raise CatalogError(f"{name} must be an object")
    return value


def _fields(
    values: dict[str, Any], name: str, required: set[str], optional: set[str]
) -> None:
    unknown = values.keys() - required - optional
    if unknown:
        raise CatalogError(f"unknown {name} fields: {', '.join(sorted(unknown))}")
    missing = required - values.keys()
    if missing:
        raise CatalogError(f"missing {name} fields: {', '.join(sorted(missing))}")


def _integer(value: Any, name: str, minimum: int, maximum: int = MAX_COUNT) -> None:
    if type(value) is not int or not minimum <= value <= maximum:
        raise CatalogError(f"{name} must be an integer from {minimum} to {maximum}")


def _number(
    value: Any,
    name: str,
    maximum: float,
    *,
    positive: bool = False,
) -> None:
    if (
        type(value) not in (int, float)
        or not 0 <= value <= maximum
        or (positive and value == 0)
    ):
        minimum = "greater than 0" if positive else "at least 0"
        raise CatalogError(
            f"{name} must be a finite number {minimum} and at most {maximum}"
        )


def _validate_restart(parameters: dict[str, Any]) -> None:
    node = parameters.setdefault("node", "consensus-node-0")
    if not isinstance(node, str) or not re.fullmatch(r"consensus-node-[0-4]", node):
        raise CatalogError(
            "node must name a validator from consensus-node-0 to consensus-node-4"
        )
    _number(
        parameters["offline_seconds"], "offline_seconds", MAX_SECONDS, positive=True
    )


def _validate_rates(parameters: dict[str, Any], shape: str) -> None:
    rates = parameters["rates_tps"]
    if not isinstance(rates, list) or not 1 <= len(rates) <= 64:
        raise CatalogError("rates_tps must be an array of 1 to 64 rates")
    for rate in rates:
        _integer(rate, "rates_tps entry", 1, MAX_RATE)
    if shape == "staircase":
        if len(rates) < 2 or rates != sorted(set(rates)):
            raise CatalogError(
                "staircase rates_tps must contain at least two increasing rates"
            )
    elif shape in {"burst", "repeated-burst"}:
        if len(rates) != 3 or not rates[0] == rates[2] < rates[1]:
            raise CatalogError(
                "burst rates_tps must contain a baseline, a higher rate, and the baseline again"
            )
    elif len(rates) != 1:
        raise CatalogError(f"{shape} requires one rates_tps entry")


def _validate_adaptive(parameters: dict[str, Any], expect: dict[str, Any]) -> None:
    start = parameters["start_rate_tps"]
    _integer(start, "start_rate_tps", 1, MAX_RATE)
    _integer(parameters["max_rate_tps"], "max_rate_tps", start, MAX_RATE)
    _number(parameters["rate_factor"], "rate_factor", MAX_RATE)
    if parameters["rate_factor"] <= 1:
        raise CatalogError("rate_factor must be greater than 1")
    _integer(parameters["max_rates"], "max_rates", 1, 64)
    _number(
        parameters["offering_timeout_seconds"],
        "offering_timeout_seconds",
        MAX_SECONDS,
        positive=True,
    )
    if parameters["measure_seconds"] < 1 / start:
        raise CatalogError("measure_seconds must cover a full slot at start_rate_tps")
    for key in (
        "min_generator_coverage",
        "min_finalized_fraction",
        "backlog_growth_fraction",
    ):
        _number(expect[key], key, 1, positive=True)
    _integer(expect["min_backlog_growth"], "min_backlog_growth", 1, 65_536)
    _number(
        expect["max_poll_delay_seconds"],
        "max_poll_delay_seconds",
        MAX_SECONDS,
        positive=True,
    )


def _validate_transfers(
    parameters: dict[str, Any], expect: dict[str, Any], driver: str
) -> None:
    required = {
        "rates_tps",
        "warmup_seconds",
        "measure_seconds",
        "drain_timeout_seconds",
        "seed",
        "workers",
        "max_pending",
    }
    optional = {"senders"}
    required_expect = {"min_finalized_ratio", "max_rejected", "outstanding_after_drain"}
    optional_expect = {"min_finalized_tps", "max_p95_seconds"}
    shape = "steady"
    if driver == "signed-transfers":
        optional.add("shape")
        shape = parameters.setdefault("shape", "steady")
        if not isinstance(shape, str) or shape not in (
            "steady",
            "staircase",
            "burst",
            "repeated-burst",
            "soak",
            "adaptive",
        ):
            raise CatalogError(
                "shape must be steady, staircase, burst, repeated-burst, soak, or adaptive"
            )
    if shape == "adaptive":
        required.remove("rates_tps")
        required.update(
            (
                "start_rate_tps",
                "max_rate_tps",
                "rate_factor",
                "max_rates",
                "offering_timeout_seconds",
            )
        )
        required_expect = {
            "min_generator_coverage",
            "min_finalized_fraction",
            "backlog_growth_fraction",
            "min_backlog_growth",
            "max_poll_delay_seconds",
        }
        optional_expect = set()
    elif shape == "staircase":
        optional_expect.add("expect_threshold_crossing")
    elif shape in {"burst", "repeated-burst"}:
        required.add("recovery_seconds")
        required_expect.update(("recovery_timeout_seconds", "max_recovery_p95_ratio"))
        if shape == "repeated-burst":
            required.add("cycles")
            required_expect.add("recovery_observation_seconds")
        else:
            optional_expect.add("recovery_observation_seconds")
    elif shape == "soak":
        required.add("window_seconds")
        required_expect.update(
            ("max_p95_drift_seconds", "max_node_rss_kib", "max_disk_growth_kib")
        )
    if driver == "mixed-rpc":
        required.update(("read_rate_tps", "read_workers"))
        required_expect.update(("max_read_errors", "min_read_success_ratio"))
    elif driver == "restart-under-load":
        required.add("offline_seconds")
        optional.add("node")
    _fields(parameters, "parameter", required, optional)
    _fields(expect, "expectation", required_expect, optional_expect)

    _number(parameters["warmup_seconds"], "warmup_seconds", MAX_SECONDS)
    for name in ("measure_seconds", "drain_timeout_seconds"):
        _number(parameters[name], name, MAX_SECONDS, positive=True)
    _integer(parameters["seed"], "seed", -(2**63))
    _integer(parameters["workers"], "workers", 1, 128)
    _integer(parameters["max_pending"], "max_pending", 1, 65_536)
    _integer(parameters.setdefault("senders", 8), "senders", 2, 64)

    if shape == "adaptive":
        _validate_adaptive(parameters, expect)
        return
    _validate_rates(parameters, shape)
    _number(expect["min_finalized_ratio"], "min_finalized_ratio", 1)
    _integer(expect["max_rejected"], "max_rejected", 0)
    _integer(expect["outstanding_after_drain"], "outstanding_after_drain", 0)
    if "min_finalized_tps" in expect:
        _number(expect["min_finalized_tps"], "min_finalized_tps", MAX_RATE)
    if "max_p95_seconds" in expect:
        _number(expect["max_p95_seconds"], "max_p95_seconds", MAX_SECONDS)
    if (
        "expect_threshold_crossing" in expect
        and type(expect["expect_threshold_crossing"]) is not bool
    ):
        raise CatalogError("expect_threshold_crossing must be a boolean")

    if shape in {"burst", "repeated-burst"}:
        _number(
            parameters["recovery_seconds"],
            "recovery_seconds",
            MAX_SECONDS,
            positive=True,
        )
        _number(
            expect["recovery_timeout_seconds"],
            "recovery_timeout_seconds",
            MAX_SECONDS,
            positive=True,
        )
        if expect["recovery_timeout_seconds"] > parameters["recovery_seconds"]:
            raise CatalogError(
                "recovery_timeout_seconds must be within recovery_seconds"
            )
        if "recovery_observation_seconds" in expect:
            _number(
                expect["recovery_observation_seconds"],
                "recovery_observation_seconds",
                parameters["recovery_seconds"] + parameters["drain_timeout_seconds"],
                positive=True,
            )
        if shape == "repeated-burst":
            _integer(parameters["cycles"], "cycles", 2, 8)
            if expect["recovery_observation_seconds"] < parameters["recovery_seconds"]:
                raise CatalogError(
                    "recovery_observation_seconds must cover the recovery submission window"
                )
            cutoff = Fraction(str(expect["recovery_observation_seconds"]))
            drain_deadline = Fraction(str(parameters["recovery_seconds"])) + Fraction(
                str(parameters["drain_timeout_seconds"])
            )
            if cutoff >= drain_deadline:
                raise CatalogError(
                    "recovery_observation_seconds must precede the final drain deadline"
                )
        _number(
            expect["max_recovery_p95_ratio"],
            "max_recovery_p95_ratio",
            100,
            positive=True,
        )
    elif shape == "soak":
        _number(
            parameters["window_seconds"], "window_seconds", MAX_SECONDS, positive=True
        )
        measure = Fraction(str(parameters["measure_seconds"]))
        window = Fraction(str(parameters["window_seconds"]))
        windows = measure / window
        if windows.denominator != 1 or not 2 <= windows <= 256:
            raise CatalogError(
                "measure_seconds must contain 2 to 256 complete soak windows"
            )
        _number(expect["max_p95_drift_seconds"], "max_p95_drift_seconds", MAX_SECONDS)
        _integer(expect["max_node_rss_kib"], "max_node_rss_kib", 1)
        _integer(expect["max_disk_growth_kib"], "max_disk_growth_kib", 0)
    if driver == "mixed-rpc":
        _integer(parameters["read_rate_tps"], "read_rate_tps", 1, MAX_RATE)
        _integer(parameters["read_workers"], "read_workers", 1, 128)
        _integer(expect["max_read_errors"], "max_read_errors", 0)
        _number(expect["min_read_success_ratio"], "min_read_success_ratio", 1)
    elif driver == "restart-under-load":
        _validate_restart(parameters)
        if parameters["offline_seconds"] >= parameters["measure_seconds"]:
            raise CatalogError("offline_seconds must be shorter than measure_seconds")


def _validate(scenario: Scenario) -> Scenario:
    parameters = dict(scenario.parameters)
    expect = dict(scenario.expect)
    if scenario.driver in {"demo", "payment-inclusion", "rpc-restart"}:
        _fields(parameters, "parameter", set(), set())
        _fields(expect, "expectation", set(), set())
    elif scenario.driver == "validator-restart":
        _fields(parameters, "parameter", {"offline_seconds"}, {"node"})
        _fields(expect, "expectation", set(), set())
        _validate_restart(parameters)
    else:
        _validate_transfers(parameters, expect, scenario.driver)
    return replace(scenario, parameters=parameters, expect=expect)


def _load_scenario(path: Path, relative: Path) -> Scenario:
    if (
        len(relative.parts) != 2
        or relative.parts[0] not in CATEGORIES
        or not NAME.fullmatch(relative.stem)
    ):
        raise CatalogError(
            "scenario path must be <category>/<lowercase-hyphenated-name>.json"
        )
    raw = path.read_bytes()
    document = _object(_json(raw), "scenario")
    _fields(
        document,
        "scenario",
        {"schema_version", "purpose", "profile", "driver", "parameters", "expect"},
        set(),
    )
    _integer(document["schema_version"], "schema_version", 1, 1)
    purpose = document["purpose"]
    if not isinstance(purpose, str) or not purpose.strip():
        raise CatalogError("purpose must be a nonempty string")
    driver = document["driver"]
    if not isinstance(driver, str) or driver not in PROFILES:
        raise CatalogError(f"unknown driver {driver!r}")
    profile = document["profile"]
    if profile not in ("demo", "integration"):
        raise CatalogError(f"unknown profile {profile!r}")
    if profile != PROFILES[driver]:
        raise CatalogError(f"{driver} requires the {PROFILES[driver]} profile")
    return _validate(
        Scenario(
            id=relative.with_suffix("").as_posix(),
            category=relative.parts[0],
            purpose=purpose,
            profile=profile,
            driver=driver,
            parameters=_object(document["parameters"], "parameters"),
            expect=_object(document["expect"], "expect"),
            digest=hashlib.sha256(raw).hexdigest(),
        )
    )


def load_catalog(path: Path) -> list[Scenario]:
    """Read the catalog in scenario ID order and validate every definition."""
    scenarios: list[Scenario] = []
    for file in sorted(
        path.rglob("*.json"), key=lambda file: file.with_suffix("").as_posix()
    ):
        relative = file.relative_to(path)
        try:
            scenarios.append(_load_scenario(file, relative))
        except (OSError, ValueError) as error:
            raise CatalogError(f"{file}: {error}") from error
    if not scenarios:
        raise CatalogError(f"{path}: no scenario definitions found")
    return scenarios


def parse_overrides(settings: list[str]) -> dict[str, Any]:
    """Parse repeated NAME=JSON settings for parameters or expect.NAME thresholds."""
    overrides: dict[str, Any] = {}
    for setting in settings:
        name, separator, raw = setting.partition("=")
        if not separator or not re.fullmatch(r"(?:expect\.)?[a-z][a-z0-9_]*", name):
            raise CatalogError(
                f"expected NAME=JSON for --simulation-set, got {setting!r}"
            )
        if name in overrides:
            raise CatalogError(f"duplicate --simulation-set for {name}")
        try:
            overrides[name] = _json(raw)
        except ValueError as error:
            raise CatalogError(
                f"invalid JSON for --simulation-set {name}: {error}"
            ) from error
    return overrides


def apply_overrides(scenario: Scenario, overrides: dict[str, Any]) -> Scenario:
    """Validate overrides with the same rules as manifest values."""
    parameters = dict(scenario.parameters)
    expect = dict(scenario.expect)
    for name, value in overrides.items():
        if name.startswith("expect."):
            expect[name.removeprefix("expect.")] = value
        else:
            parameters[name] = value
    try:
        return _validate(
            replace(scenario, parameters=parameters, expect=expect, overrides=overrides)
        )
    except CatalogError as error:
        raise CatalogError(f"{scenario.id}: {error}") from error
