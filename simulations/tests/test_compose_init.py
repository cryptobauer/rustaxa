"""Check run initialization and legacy adoption without starting containers."""

import hashlib
import json
import os
import shutil
import sys
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from pathlib import Path
from threading import Event
from typing import Any

import pytest
import tomlkit

from simulations.framework import compose_init as init
from simulations.framework.compose_node import read_success_marker

CHAIN_ID = 641
SECRET = "private-key-value"


def write_json(path: Path, value: object) -> None:
    path.write_text(json.dumps(value))


def generate_inputs(
    binary: str,
    root: Path,
    validators: int,
    observers: int,
    *,
    container: bool,
    sender_count: int,
) -> None:
    assert Path(binary).is_file()
    assert container
    names = init.node_names(validators, observers)
    (root / "inputs").mkdir()
    write_json(
        root / "inputs/senders.json",
        {
            "chain_id": CHAIN_ID,
            "senders": [
                {"address": f"address-{index}", "private_key": f"{SECRET}-{index}"}
                for index in range(sender_count)
            ],
        },
    )
    write_json(
        root / "faucet-wallet.json",
        {
            "chain_id": CHAIN_ID,
            "faucet_public_address": "address-0",
            "faucet_private_key": f"{SECRET}-0",
        },
    )
    peers = [{"id": name, "ip": name, "port": 10002} for name in names[:validators]]
    for name in names:
        config, wallet, genesis = init.node_paths(root, name, container)
        config.parent.mkdir()
        config.write_text(
            tomlkit.dumps(
                {
                    "data_path": "/node/data",
                    "network": {
                        "listen_ip": "0.0.0.0",
                        "listen_port": 10002,
                        "boot_nodes": peers,
                        "rpc": {"http_port": 7777},
                    },
                }
            )
        )
        write_json(wallet, {"node_secret": f"{SECRET}-{name}", "vrf_secret": SECRET})
        write_json(genesis, {"chain_id": CHAIN_ID})


@pytest.fixture
def sandbox(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> tuple[Path, Path, Path, init.Settings]:
    storage = tmp_path / "storage"
    evidence = tmp_path / "evidence"
    binary = tmp_path / "rustaxad"
    storage.mkdir()
    evidence.mkdir()
    binary.write_text("test validator")
    binary.chmod(0o755)
    user = (os.geteuid(), os.getegid())
    monkeypatch.setenv("RUSTAXA_USER", f"{user[0]}:{user[1]}")
    monkeypatch.setenv("RUSTAXA_PROFILE", "demo")
    monkeypatch.setenv("RUSTAXA_SENDERS", "2")
    monkeypatch.setenv("RUSTAXA_DASHBOARD", "0")
    monkeypatch.setenv("RUSTAXA_ADOPT_LEGACY", "0")
    monkeypatch.delenv("RUSTAXA_LEGACY_VALIDATOR_SHA256", raising=False)
    monkeypatch.setattr(init, "prepare", generate_inputs)
    monkeypatch.setattr(
        sys,
        "argv",
        [
            "compose_init",
            "--storage",
            str(storage),
            "--evidence",
            str(evidence),
            "--binary",
            str(binary),
        ],
    )
    return storage, evidence, binary, init.Settings.from_environment()


def file_bytes(root: Path) -> dict[Path, bytes]:
    return {
        path.relative_to(root): path.read_bytes()
        for path in root.rglob("*")
        if path.is_file()
    }


def test_fresh_run_and_resume(
    sandbox: tuple[Path, Path, Path, init.Settings], monkeypatch: pytest.MonkeyPatch
) -> None:
    storage, evidence, binary, _ = sandbox
    monkeypatch.setenv("RUSTAXA_PROFILE", "integration")
    monkeypatch.setenv("RUSTAXA_DASHBOARD", "1")
    assert init.main() == 0
    marker_path = storage / init.INIT_SUCCESS_FILE
    first_success = read_success_marker(marker_path)
    assert first_success is not None

    run = storage / "run"
    manifest = json.loads((run / "run.json").read_bytes())
    assert manifest["nodes"] == [
        *(f"consensus-node-{i}" for i in range(5)),
        "rpc-node-0",
    ]
    assert manifest["profile"] == "integration"
    assert manifest["chain_id"] == CHAIN_ID
    assert manifest["sender_count"] == 2
    assert (
        manifest["validator_sha256"] == hashlib.sha256(binary.read_bytes()).hexdigest()
    )
    assert set(manifest["config_hashes"]) == set(manifest["nodes"])
    assert set(manifest["wallet_hashes"]) == set(manifest["nodes"])
    base_config = tomlkit.parse(
        (run / "consensus-node-0/config.toml").read_text()
    ).unwrap()
    dashboard = tomlkit.parse((run / init.DASHBOARD_CONFIG).read_text()).unwrap()
    assert dashboard["network"]["dashboard"] == {"enabled": True, "port": 8080}
    assert "dashboard" not in base_config["network"]
    assert (run / "consensus-node-4/data").is_dir()
    assert (run / "rpc-node-0/data").is_dir()

    (run / "rpc-node-0/data/CURRENT").write_text("existing database")
    (evidence / init.ERROR_REPORT).write_text("old error")
    ready = storage / init.READY_SUCCESS_FILE
    ready.write_bytes(first_success)
    before = file_bytes(run)

    def unexpected_prepare(*args: Any, **options: Any) -> None:
        pytest.fail("Resume must preserve prepared inputs")

    monkeypatch.setattr(init, "prepare", unexpected_prepare)
    assert init.main() == 0
    assert file_bytes(run) == before
    assert not (evidence / init.ERROR_REPORT).exists()
    resumed_success = read_success_marker(marker_path)
    assert resumed_success is not None
    assert resumed_success != first_success
    assert not ready.exists()


def test_dashboard_launch_records_only_validated_initialization(
    sandbox: tuple[Path, Path, Path, init.Settings], monkeypatch: pytest.MonkeyPatch
) -> None:
    storage, _, binary, _ = sandbox
    launch = "b675480c-0c46-4aa6-8cd2-018e88bf5232"
    expected = (launch.replace("-", "") + "\n").encode("ascii")
    monkeypatch.setenv("RUSTAXA_DASHBOARD_LAUNCH", launch)
    assert init.main() == 0
    success = storage / init.INIT_SUCCESS_FILE
    ready = storage / init.READY_SUCCESS_FILE
    assert success.read_bytes() == expected
    ready.write_bytes(expected)
    assert init.main() == 0
    assert ready.read_bytes() == expected
    binary.write_text("changed")
    assert init.main() == 1
    assert not success.exists()
    assert not ready.exists()


@pytest.mark.parametrize(
    "change",
    [
        "profile",
        "invalid environment",
        "sender count",
        "binary",
        "genesis",
        "node wallet",
        "config",
        "sender set",
        "faucet",
        "missing data",
        "dashboard",
        "dashboard mode",
    ],
)
def test_reject_changed_state(
    sandbox: tuple[Path, Path, Path, init.Settings],
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    change: str,
) -> None:
    storage, evidence, binary, _ = sandbox
    monkeypatch.setenv("RUSTAXA_DASHBOARD", "1")
    assert init.main() == 0
    run = storage / "run"
    if change == "binary":
        binary.write_text(SECRET)
    elif change == "profile":
        monkeypatch.setenv("RUSTAXA_PROFILE", "integration")
    elif change == "invalid environment":
        monkeypatch.setenv("RUSTAXA_SENDERS", SECRET)
    elif change == "sender count":
        monkeypatch.setenv("RUSTAXA_SENDERS", "3")
    elif change == "missing data":
        (run / "rpc-node-0/data").rmdir()
    elif change == "dashboard mode":
        monkeypatch.setenv("RUSTAXA_DASHBOARD", "0")
    else:
        changed = {
            "genesis": "consensus-node-0/genesis.json",
            "node wallet": "consensus-node-0/wallet.json",
            "config": "rpc-node-0/config.toml",
            "sender set": "inputs/senders.json",
            "faucet": "faucet-wallet.json",
            "dashboard": str(init.DASHBOARD_CONFIG),
        }[change]
        (run / changed).write_text(SECRET)
    before = file_bytes(run)
    ready = storage / init.READY_SUCCESS_FILE
    ready.write_bytes((storage / init.INIT_SUCCESS_FILE).read_bytes())
    assert init.main() == 1
    assert not (storage / init.INIT_SUCCESS_FILE).exists()
    assert not ready.exists()
    assert file_bytes(run) == before
    error = capsys.readouterr().err
    assert error == (evidence / init.ERROR_REPORT).read_text()
    assert SECRET not in error


def test_reject_unfinished_run(
    sandbox: tuple[Path, Path, Path, init.Settings],
) -> None:
    storage, evidence, _, _ = sandbox
    run = storage / "run"
    run.mkdir()
    (run / "wallet.json").write_text(SECRET)
    assert init.main() == 1
    assert "run manifest" in (evidence / init.ERROR_REPORT).read_text()
    assert file_bytes(run) == {Path("wallet.json"): SECRET.encode()}


def test_publish_only_complete_fresh_run(
    sandbox: tuple[Path, Path, Path, init.Settings], monkeypatch: pytest.MonkeyPatch
) -> None:
    storage, evidence, _, _ = sandbox

    def fail_prepare(binary: str, stage: Path, *args: Any, **options: Any) -> None:
        (stage / "wallet.json").write_text(SECRET)
        raise ValueError(SECRET)

    monkeypatch.setattr(init, "prepare", fail_prepare)
    assert init.main() == 1
    assert list(storage.iterdir()) == []
    assert SECRET not in (evidence / init.ERROR_REPORT).read_text()
    monkeypatch.setattr(init, "prepare", generate_inputs)
    assert init.main() == 0


def test_concurrent_initializers_generate_one_run(
    sandbox: tuple[Path, Path, Path, init.Settings], monkeypatch: pytest.MonkeyPatch
) -> None:
    storage, evidence, binary, settings = sandbox
    first_preparing = Event()
    second_locking = Event()
    flock = init.fcntl.flock
    lock_count = 0
    prepare_count = 0

    def observe_lock(descriptor: int, flag: int) -> None:
        nonlocal lock_count
        lock_count += 1
        if lock_count == 2:
            second_locking.set()
        flock(descriptor, flag)

    def hold_prepare(*args: Any, **options: Any) -> None:
        nonlocal prepare_count
        prepare_count += 1
        first_preparing.set()
        assert second_locking.wait(5)
        assert not (storage / "run").exists()
        assert not (storage / init.INIT_SUCCESS_FILE).exists()
        generate_inputs(*args, **options)

    monkeypatch.setattr(init.fcntl, "flock", observe_lock)
    monkeypatch.setattr(init, "prepare", hold_prepare)
    with ThreadPoolExecutor(max_workers=2) as executor:
        first = executor.submit(
            init.initialize, storage, evidence, str(binary), settings
        )
        assert first_preparing.wait(5)
        second = executor.submit(
            init.initialize, storage, evidence, str(binary), settings
        )
        first.result(timeout=5)
        second.result(timeout=5)
    assert prepare_count == 1
    assert (storage / "run/run.json").is_file()
    assert (storage / init.INIT_SUCCESS_FILE).is_file()


def legacy_fixture(
    root: Path, binary: Path, settings: init.Settings
) -> dict[Path, bytes]:
    root.mkdir()
    generate_inputs(str(binary), root, 1, 1, container=True, sender_count=2)
    for name in settings.nodes:
        data = root / name / "data"
        data.mkdir()
        (data / "CURRENT").write_text(f"old data for {name}")
    manifest = init.measure_inputs(root, settings)
    del manifest["config_hashes"]
    del manifest["faucet_sha256"]
    manifest["engine"] = "docker"
    write_json(root / "run.json", manifest)
    (root / "compose.json").write_text("{}")
    return file_bytes(root)


def test_adopt_legacy_copy_and_resume(
    sandbox: tuple[Path, Path, Path, init.Settings], monkeypatch: pytest.MonkeyPatch
) -> None:
    storage, evidence, binary, settings = sandbox
    source = storage.parent / "legacy"
    run = storage / "run"
    original = legacy_fixture(source, binary, settings)
    shutil.copytree(source, run)
    assert init.main() == 1
    assert file_bytes(run) == original
    assert "RUSTAXA_ADOPT_LEGACY=1" in (evidence / init.ERROR_REPORT).read_text()

    monkeypatch.setenv("RUSTAXA_ADOPT_LEGACY", "1")
    monkeypatch.setenv("RUSTAXA_LEGACY_VALIDATOR_SHA256", init.digest(binary))
    monkeypatch.setenv("RUSTAXA_DASHBOARD", "1")
    assert init.main() == 0
    adopted = file_bytes(run)
    assert file_bytes(source) == original
    old_manifest = json.loads(original.pop(Path("run.json")))
    new_manifest = json.loads(adopted.pop(Path("run.json")))
    dashboard = adopted.pop(init.DASHBOARD_CONFIG)
    assert adopted == original
    assert all(
        new_manifest[name] == value
        for name, value in old_manifest.items()
        if name != "engine"
    )
    assert new_manifest["dashboard_sha256"] == hashlib.sha256(dashboard).hexdigest()

    monkeypatch.delenv("RUSTAXA_ADOPT_LEGACY")
    monkeypatch.delenv("RUSTAXA_LEGACY_VALIDATOR_SHA256")
    assert init.main() == 0


@pytest.mark.parametrize("mismatch", ["hash", "hard link", "symlink", "settings"])
def test_reject_legacy_copy_mismatch(
    sandbox: tuple[Path, Path, Path, init.Settings],
    mismatch: str,
) -> None:
    storage, evidence, binary, settings = sandbox
    run = storage / "run"
    legacy_fixture(run, binary, settings)
    if mismatch == "hash":
        with (run / "rpc-node-0/wallet.json").open("a") as wallet:
            wallet.write("\n")
    elif mismatch == "hard link":
        (storage / "external").hardlink_to(run / "rpc-node-0/data/CURRENT")
    elif mismatch == "symlink":
        (run / "legacy-link").symlink_to(run / "rpc-node-0/data/CURRENT")
    else:
        path = run / "rpc-node-0/config.toml"
        path.write_text(path.read_text().replace("7777", "7778"))
    before = file_bytes(run)
    with pytest.raises(init.InitializationError):
        init.initialize(
            storage,
            evidence,
            str(binary),
            replace(
                settings, adopt_legacy=True, legacy_validator_sha256=init.digest(binary)
            ),
        )
    assert file_bytes(run) == before


@pytest.mark.parametrize("old_hash", [None, SECRET, "f" * 64])
def test_reject_legacy_adoption_without_matching_binary(
    sandbox: tuple[Path, Path, Path, init.Settings],
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    old_hash: str | None,
) -> None:
    storage, evidence, binary, settings = sandbox
    run = storage / "run"
    original = legacy_fixture(run, binary, settings)
    monkeypatch.setenv("RUSTAXA_ADOPT_LEGACY", "1")
    if old_hash is not None:
        monkeypatch.setenv("RUSTAXA_LEGACY_VALIDATOR_SHA256", old_hash)
    assert init.main() == 1
    assert file_bytes(run) == original
    report = (evidence / init.ERROR_REPORT).read_text()
    assert capsys.readouterr().err == report
    if old_hash is None or old_hash == SECRET:
        assert "Set RUSTAXA_LEGACY_VALIDATOR_SHA256" in report
    else:
        assert "Validator binary differs" in report
        assert old_hash not in report
    assert SECRET not in report
    assert init.digest(binary) not in report


def test_root_resume_sets_owner_on_evidence_root_only(
    sandbox: tuple[Path, Path, Path, init.Settings], monkeypatch: pytest.MonkeyPatch
) -> None:
    storage, evidence, binary, settings = sandbox
    assert init.main() == 0
    existing = evidence / "readiness.json"
    existing.write_text("previous report")
    changed_paths = []

    def observe_chown(path: Path, uid: int, gid: int, *, follow_symlinks: bool) -> None:
        assert (uid, gid) == settings.user
        assert not follow_symlinks
        changed_paths.append(path)

    def ignore_fchown(descriptor: int, uid: int, gid: int) -> None:
        assert (uid, gid) == settings.user

    monkeypatch.setattr(os, "geteuid", lambda: 0)
    monkeypatch.setattr(os, "chown", observe_chown)
    monkeypatch.setattr(os, "fchown", ignore_fchown)
    init.initialize(storage, evidence, str(binary), settings)
    assert changed_paths == [evidence]
    assert existing.read_text() == "previous report"
