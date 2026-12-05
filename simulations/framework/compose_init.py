"""Prepare or validate the state volume before Compose starts the nodes."""

import argparse
import fcntl
import json
import os
import secrets
import shutil
import stat
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import click
import tomlkit
from tomlkit.exceptions import TOMLKitError
from tomlkit.items import InlineTable, Table

from .compose_node import (
    INIT_SUCCESS_FILE,
    MANIFEST_VERSION,
    READY_SUCCESS_FILE,
    digest,
    is_sha256,
    read_success_marker,
    requested_launch_marker,
)
from .net_inputs import node_names, node_paths, prepare

PROFILES = {"demo": 1, "integration": 5}
ERROR_REPORT = "initialization-error.txt"
DASHBOARD_CONFIG = Path("consensus-node-0/dashboard.toml")


class InitializationError(Exception):
    """An error message that is safe to include in evidence."""


@dataclass(frozen=True)
class Settings:
    profile: str
    sender_count: int
    user: tuple[int, int]
    dashboard: bool
    adopt_legacy: bool
    legacy_validator_sha256: str | None

    @property
    def nodes(self) -> list[str]:
        return node_names(PROFILES[self.profile], 1)

    @classmethod
    def from_environment(cls) -> "Settings":
        profile = os.environ.get("RUSTAXA_PROFILE", "demo")
        if profile not in PROFILES:
            raise InitializationError("RUSTAXA_PROFILE must be demo or integration")
        try:
            sender_count = int(os.environ.get("RUSTAXA_SENDERS", "8"))
            if not 2 <= sender_count <= 64:
                raise ValueError
        except ValueError:
            raise InitializationError(
                "RUSTAXA_SENDERS must be an integer from 2 to 64"
            ) from None
        try:
            uid, gid = map(
                int, os.environ.get("RUSTAXA_USER", "10001:10001").split(":")
            )
            if not (0 <= uid < 2**32 - 1 and 0 <= gid < 2**32 - 1):
                raise ValueError
        except ValueError:
            raise InitializationError(
                "RUSTAXA_USER must be a numeric UID:GID"
            ) from None
        if os.geteuid() != 0 and (uid, gid) != (os.geteuid(), os.getegid()):
            raise InitializationError("Run init as root or as RUSTAXA_USER")
        return cls(
            profile,
            sender_count,
            (uid, gid),
            env_flag("RUSTAXA_DASHBOARD"),
            env_flag("RUSTAXA_ADOPT_LEGACY"),
            os.environ.get("RUSTAXA_LEGACY_VALIDATOR_SHA256"),
        )


def env_flag(name: str) -> bool:
    value = os.environ.get(name, "0")
    if value not in ("0", "1"):
        raise InitializationError(f"{name} must be 0 or 1")
    return value == "1"


def require_directory(path: Path, label: str) -> None:
    if path.is_symlink() or not path.is_dir():
        raise InitializationError(f"Missing or invalid {label} directory")


def require_file(path: Path, label: str) -> None:
    if path.is_symlink() or not path.is_file():
        raise InitializationError(f"Missing or invalid {label}")


def read_object(path: Path, label: str) -> dict[str, Any]:
    document = json.loads(path.read_bytes())
    if not isinstance(document, dict):
        raise InitializationError(f"Invalid {label}")
    return document


def atomic_write(
    path: Path,
    content: str,
    user: tuple[int, int] | None = None,
    *,
    mode: int = 0o600,
) -> None:
    descriptor, temporary_name = tempfile.mkstemp(
        prefix=f".{path.name}-", dir=path.parent
    )
    temporary = Path(temporary_name)
    try:
        with os.fdopen(descriptor, "w") as output:
            output.write(content)
            os.fchmod(output.fileno(), mode)
            if user is not None and os.geteuid() == 0:
                os.fchown(output.fileno(), *user)
        temporary.replace(path)
    finally:
        temporary.unlink(missing_ok=True)


def measure_inputs(root: Path, settings: Settings) -> dict[str, Any]:
    require_directory(root / "inputs", "inputs")
    sender_path = root / "inputs/senders.json"
    require_file(sender_path, "sender wallet set")
    sender_set = read_object(sender_path, "sender wallet set")
    chain_id = sender_set.get("chain_id")
    senders = sender_set.get("senders")
    if (
        type(chain_id) is not int
        or not isinstance(senders, list)
        or len(senders) != settings.sender_count
        or not all(
            isinstance(sender, dict)
            and isinstance(sender.get("address"), str)
            and isinstance(sender.get("private_key"), str)
            for sender in senders
        )
    ):
        raise InitializationError("Sender wallet set does not match the requested run")

    faucet_path = root / "faucet-wallet.json"
    require_file(faucet_path, "faucet wallet")
    faucet = read_object(faucet_path, "faucet wallet")
    if (
        type(faucet.get("chain_id")) is not int
        or faucet["chain_id"] != chain_id
        or faucet.get("faucet_public_address") != senders[0]["address"]
        or faucet.get("faucet_private_key") != senders[0]["private_key"]
    ):
        raise InitializationError("Faucet wallet does not match the sender wallet set")

    config_hashes = {}
    wallet_hashes = {}
    genesis_sha256 = None
    for name in settings.nodes:
        require_directory(root / name, name)
        require_directory(root / name / "data", f"{name} data")
        config, wallet, genesis = node_paths(root, name, container=True)
        require_file(config, f"{name} settings")
        require_file(wallet, f"{name} wallet")
        require_file(genesis, f"{name} genesis")
        config_hashes[name] = digest(config)
        wallet_hashes[name] = digest(wallet)
        current_genesis = digest(genesis)
        if genesis_sha256 is None:
            genesis_sha256 = current_genesis
            genesis_chain = read_object(genesis, "genesis").get("chain_id")
            if type(genesis_chain) is not int or genesis_chain != chain_id:
                raise InitializationError("Genesis and sender chain IDs differ")
        if genesis_sha256 != current_genesis:
            raise InitializationError(f"Genesis differs for {name}")

    return {
        "profile": settings.profile,
        "nodes": settings.nodes,
        "sender_count": settings.sender_count,
        "chain_id": chain_id,
        "genesis_sha256": genesis_sha256,
        "wallet_hashes": wallet_hashes,
        "senders_sha256": digest(sender_path),
        "config_hashes": config_hashes,
        "faucet_sha256": digest(faucet_path),
    }


def validate_configs(root: Path, settings: Settings) -> None:
    expected_peers = settings.nodes[:-1]
    for name in settings.nodes:
        config, _, _ = node_paths(root, name, container=True)
        network = tomlkit.parse(config.read_text()).unwrap()["network"]
        if (
            network["listen_ip"] != "0.0.0.0"
            or network["listen_port"] != 10002
            or network["rpc"]["http_port"] != 7777
            or [peer["ip"] for peer in network["boot_nodes"]] != expected_peers
            or any(peer["port"] != 10002 for peer in network["boot_nodes"])
        ):
            raise InitializationError(
                f"Settings do not match the Compose topology for {name}"
            )


def render_dashboard(root: Path, settings: Settings) -> str | None:
    if not settings.dashboard:
        return None
    config, _, _ = node_paths(root, settings.nodes[0], container=True)
    document = tomlkit.parse(config.read_text())
    dashboard = tomlkit.table()
    dashboard["enabled"] = True
    dashboard["port"] = 8080
    network = document["network"]
    if not isinstance(network, (Table, InlineTable)):
        raise InitializationError("Invalid validator network settings")
    network["dashboard"] = dashboard
    return tomlkit.dumps(document)


def validate_existing(
    root: Path, settings: Settings, validator_sha256: str
) -> tuple[dict[str, Any], bool]:
    require_directory(root, "run")
    path = root / "run.json"
    require_file(path, "run manifest")
    saved = read_object(path, "run manifest")
    legacy = "version" not in saved and saved.get("engine") == "docker"
    if legacy:
        if not settings.adopt_legacy:
            raise InitializationError(
                "Set RUSTAXA_ADOPT_LEGACY=1 to adopt a copied legacy run"
            )
    elif type(saved.get("version")) is not int or saved["version"] != MANIFEST_VERSION:
        raise InitializationError("Unsupported run manifest version")

    if saved.get("profile") != settings.profile or saved.get("nodes") != settings.nodes:
        raise InitializationError("Run topology differs from the requested profile")
    if (
        type(saved.get("sender_count")) is not int
        or saved["sender_count"] != settings.sender_count
    ):
        raise InitializationError("Run sender count differs from RUSTAXA_SENDERS")
    if legacy:
        expected = settings.legacy_validator_sha256
        if not is_sha256(expected):
            raise InitializationError(
                "Set RUSTAXA_LEGACY_VALIDATOR_SHA256 to the old validator binary SHA-256"
            )
    else:
        expected = saved.get("validator_sha256")
    if expected != validator_sha256:
        raise InitializationError("Validator binary differs from the prepared run")
    current = measure_inputs(root, settings)
    for field, label in (
        ("chain_id", "Chain ID"),
        ("genesis_sha256", "Genesis"),
        ("wallet_hashes", "Node wallets"),
        ("senders_sha256", "Sender wallet set"),
        ("config_hashes", "Node settings"),
        ("faucet_sha256", "Faucet wallet"),
    ):
        if legacy and field in ("config_hashes", "faucet_sha256"):
            continue
        if saved.get(field) != current[field]:
            raise InitializationError(f"{label} differs from the run manifest")
    if type(saved.get("chain_id")) is not int:
        raise InitializationError("Invalid chain ID in the run manifest")

    if not legacy:
        if saved.get("dashboard") is not settings.dashboard:
            raise InitializationError(
                "Run dashboard setting differs from RUSTAXA_DASHBOARD"
            )
        dashboard = root / DASHBOARD_CONFIG
        if settings.dashboard:
            require_file(dashboard, "dashboard settings")
            if saved.get("dashboard_sha256") != digest(dashboard):
                raise InitializationError(
                    "Dashboard settings differ from the run manifest"
                )
    return current, legacy


def copied_paths(root: Path) -> list[Path]:
    """Reject links before changing ownership of a legacy copy."""
    paths = [root]
    for path in root.rglob("*"):
        attributes = path.lstat()
        if (
            stat.S_ISDIR(attributes.st_mode)
            or stat.S_ISREG(attributes.st_mode)
            and attributes.st_nlink == 1
        ):
            paths.append(path)
        else:
            raise InitializationError(
                "Legacy state must be an independent copy without links"
            )
    return paths


def set_owner(paths: list[Path], user: tuple[int, int]) -> None:
    if os.geteuid() == 0:
        for path in paths:
            os.chown(path, *user, follow_symlinks=False)


def check_runtime_access(
    storage: Path,
    evidence: Path,
    run: Path,
    settings: Settings,
    *,
    assign_owner: bool = False,
) -> None:
    uid, gid = settings.user
    if uid == 0:
        return
    search = stat.S_IXOTH
    read = stat.S_IROTH
    modify = read | stat.S_IWOTH | search
    paths = [
        (storage, modify),
        (evidence, modify),
        (run, search),
        (run / "inputs", search),
        (run / "inputs/senders.json", read),
        (run / "run.json", read),
    ]
    for name in settings.nodes:
        config, wallet, genesis = node_paths(run, name, container=True)
        paths.extend(
            [
                (run / name, search),
                (run / name / "data", modify),
                (config, read),
                (wallet, read),
                (genesis, read),
            ]
        )
    dashboard = run / DASHBOARD_CONFIG
    if settings.dashboard and dashboard.exists():
        paths.append((dashboard, read))
    for path, access in paths:
        attributes = path.stat()
        owner_will_change = os.geteuid() == 0 and (assign_owner or path == evidence)
        if owner_will_change or attributes.st_uid == uid:
            shift = 6
        else:
            shift = 3 if attributes.st_gid == gid else 0
        if attributes.st_mode & (access << shift) != (access << shift):
            raise InitializationError(
                "State or evidence is not accessible to RUSTAXA_USER"
            )


def publish_manifest(
    root: Path, settings: Settings, manifest: dict[str, Any], validator_sha256: str
) -> None:
    manifest.update(
        version=MANIFEST_VERSION,
        validator_sha256=validator_sha256,
        dashboard=settings.dashboard,
    )
    dashboard_path = root / DASHBOARD_CONFIG
    dashboard = render_dashboard(root, settings)
    if dashboard is not None:
        atomic_write(dashboard_path, dashboard, settings.user)
        manifest["dashboard_sha256"] = digest(dashboard_path)
    atomic_write(
        root / "run.json", json.dumps(manifest, indent=2) + "\n", settings.user
    )


def prepare_run(storage: Path, evidence: Path, binary: str, settings: Settings) -> None:
    path = shutil.which(binary)
    if path is None:
        raise InitializationError("Validator binary is unavailable")
    validator_sha256 = digest(Path(path))
    run = storage / "run"
    if run.exists() or run.is_symlink():
        manifest, legacy = validate_existing(run, settings, validator_sha256)
        if legacy:
            validate_configs(run, settings)
            paths = copied_paths(run)
            dashboard = render_dashboard(run, settings)
            dashboard_path = run / DASHBOARD_CONFIG
            if dashboard_path.exists() and (
                dashboard is None or dashboard_path.read_text() != dashboard
            ):
                raise InitializationError(
                    "Unexpected dashboard settings in the legacy copy"
                )
            check_runtime_access(storage, evidence, run, settings, assign_owner=True)
            set_owner([storage, evidence, *paths], settings.user)
            publish_manifest(run, settings, manifest, validator_sha256)
        else:
            check_runtime_access(storage, evidence, run, settings)
            set_owner([evidence], settings.user)
    elif settings.adopt_legacy:
        raise InitializationError(
            "Copy the stopped legacy run to /storage/run before adoption"
        )
    else:
        with tempfile.TemporaryDirectory(prefix=".prepare-", dir=storage) as temporary:
            stage = Path(temporary) / "run"
            stage.mkdir(mode=0o700)
            prepare(
                path,
                stage,
                PROFILES[settings.profile],
                1,
                container=True,
                sender_count=settings.sender_count,
            )
            for name in settings.nodes:
                (stage / name / "data").mkdir(mode=0o700)
            manifest = measure_inputs(stage, settings)
            validate_configs(stage, settings)
            publish_manifest(stage, settings, manifest, validator_sha256)
            check_runtime_access(storage, evidence, stage, settings, assign_owner=True)
            set_owner([storage, evidence, stage, *stage.rglob("*")], settings.user)
            stage.rename(run)


def initialize(
    storage: Path, evidence: Path, binary: str, settings: Settings | None = None
) -> None:
    descriptor = os.open(storage, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX)
        success = storage / INIT_SUCCESS_FILE
        ready = storage / READY_SUCCESS_FILE
        previous_init = read_success_marker(success)
        previous_ready = read_success_marker(ready)
        success.unlink(missing_ok=True)
        ready.unlink(missing_ok=True)
        try:
            requested = requested_launch_marker()
        except ValueError as error:
            raise InitializationError(str(error)) from None
        evidence.mkdir(parents=True, exist_ok=True)
        if settings is None:
            settings = Settings.from_environment()
        prepare_run(storage, evidence, binary, settings)
        (evidence / ERROR_REPORT).unlink(missing_ok=True)
        launch = (
            requested.decode("ascii") if requested else secrets.token_hex(16) + "\n"
        )
        # A provider can repeat init after readiness succeeded for this command.
        if requested is not None and previous_init == requested == previous_ready:
            atomic_write(ready, launch, settings.user)
        atomic_write(success, launch, settings.user)
    finally:
        os.close(descriptor)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--storage", type=Path, default=Path("/storage"))
    parser.add_argument("--evidence", type=Path, default=Path("/evidence"))
    parser.add_argument("--binary", default="rustaxad")
    args = parser.parse_args()
    storage = args.storage.resolve()
    evidence = args.evidence.resolve()
    if storage.is_relative_to(evidence) or evidence.is_relative_to(storage):
        print("State and evidence paths must be separate", file=sys.stderr)
        return 1
    try:
        initialize(storage, evidence, args.binary)
        return 0
    except InitializationError as error:
        detail = str(error)
    except (
        OSError,
        ValueError,
        TypeError,
        KeyError,
        TOMLKitError,
        click.ClickException,
    ):
        detail = "Could not prepare or read the simulation state. Check inputs and permissions"
    print(detail, file=sys.stderr)
    try:
        atomic_write(evidence / ERROR_REPORT, detail + "\n", mode=0o644)
    except OSError:
        print("Could not write initialization evidence", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
