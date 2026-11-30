#!/usr/bin/env python3
"""Check operator file generation, updates and restart through the release daemon."""

import argparse
import os
from pathlib import Path
import pwd
import shutil
import stat
import subprocess
import sys
import tomllib

from node_configuration_restart import TOML, configure_namespace, copy_seed, digest, dump, load, run_case


PRESETS = Path(__file__).resolve().parents[2] / "libraries/cli/include/cli/config_jsons"
INPUTS = ("config.toml", "genesis.json", "wallet.json")


def invoke(args, root, label, options=(), *, config=True, paths=INPUTS, success=True, diagnostic=None):
    root.mkdir(parents=True, exist_ok=True)
    command = [args.daemon]
    if config:
        command.extend(("--command", "config"))
    if paths:
        node, genesis, *wallets = paths
        command.extend(("--config", node, "--genesis", genesis, "--wallet", *wallets, "--data-dir", "data"))
    command.extend(options)
    # Failure output can include a generated key. Keep it in the private work tree.
    log = root / (label + ".private.log")
    with log.open("wb") as output:
        completed = subprocess.run(command, cwd=root, stdout=output, stderr=subprocess.STDOUT, timeout=30)
    dump(args.out / (label + ".json"), {"exit": completed.returncode})
    if (completed.returncode == 0) != success:
        raise RuntimeError(f"Unexpected exit {completed.returncode} in {label}. See {log}")
    if diagnostic and diagnostic not in log.read_text(errors="replace"):
        raise RuntimeError(f"Missing diagnostic {diagnostic!r} in {label}. See {log}")


def check_wallet(path):
    wallet = load(path)
    node = bytes.fromhex(wallet["node_secret"].removeprefix("0x"))
    vrf = bytes.fromhex(wallet["vrf_secret"].removeprefix("0x"))
    assert len(node) == 32 and len(vrf) == 64 and node != vrf[:32]
    assert vrf[32:] == bytes.fromhex(wallet["vrf_public"].removeprefix("0x"))
    assert stat.S_IMODE(path.stat().st_mode) == 0o600
    return node, vrf


def check_generation(args):
    home = Path(pwd.getpwuid(os.getuid()).pw_dir) / ".taraxa"
    invoke(args, args.work, "passwd-home", paths=())
    assert all((home / name).is_file() for name in INPUTS)
    assert load(home / "genesis.json")["chain_id"] == 841
    assert not (home / "data/db").exists()

    assert tomllib.loads((home / "config.toml").read_text())["network"]["listen_port"] > 0

    root = args.work / "generated"
    paths = ("node/config.toml", "chain/genesis.json", "first/wallet.json", "second/wallet.json")
    options = ("--chain-id", "7777")
    # Test the creation mode even when the caller permits group and other access.
    old_mask = os.umask(0o022)
    try:
        invoke(args, root, "custom", options, paths=paths)
    finally:
        os.umask(old_mask)
    config, genesis, first, second = [root / name for name in paths]
    assert load(genesis)["chain_id"] == 7777
    assert tomllib.loads(config.read_text())["network"]["listen_port"] > 0
    a, b = check_wallet(first), check_wallet(second)
    assert a[0] != b[0] and a[1] != b[1]
    for index, path in enumerate((config, genesis, first, second)):
        path.unlink()
        invoke(args, root, f"missing-{index}", options, paths=paths)
        assert path.is_file() and load(genesis)["chain_id"] == 7777
        if path != first:
            assert a == check_wallet(first)
        else:
            new = check_wallet(first)
            assert a[0] != new[0] and a[1] != new[1]
            a = new
        if path != second:
            assert b == check_wallet(second)
        else:
            new = check_wallet(second)
            assert b[0] != new[0] and b[1] != new[1]
    assert not (root / "data/db").exists()

    genesis.unlink()
    first.unlink()
    (root / "data/db/state_db").mkdir(parents=True)
    transient = "4" * 64
    invoke(args, root, "node-missing-genesis-and-wallet",
           ("--chain-id", "7777", "--node-secret", transient), config=False,
           paths=paths, success=False, diagnostic="PRODUCTION_PRIMARY_PATH_MISSING")
    assert load(genesis)["chain_id"] == 7777
    assert check_wallet(first)[0].hex() != transient
    assert not (root / "data/db/db").exists() and not any((root / "data/db/state_db").iterdir())


def check_existing(args):
    root = args.work / "qualified"
    secrets = copy_seed(args.seed, root, "toml")
    config, genesis, wallet = [root / name for name in INPUTS]
    config.write_text(config.read_text().replace("final_chain_cache_in_blocks = 5\n", ""))
    original = load(genesis)
    dump(genesis, {**original, "hardforks": {"stale_operator_setting": 1}})
    changes = ("--node-secret", "4" * 64)
    secrets.append(changes[1])
    for label, overrides in (("transient", changes), ("restart", ())):
        state = run_case(args, root, label, secrets, overrides=overrides)
        assert not state["changed_inputs"]
        if overrides:
            transient_identity = state["wallets"]
        else:
            assert state["wallets"] != transient_identity

    wallet.chmod(0o400)
    invoke(args, root, "explicit-update", ("--chain", "mainnet", *changes))
    assert tomllib.loads(config.read_text())["data_path"] == "data"
    expected = load(PRESETS / "devnet/devnet_genesis.json")["hardforks"]
    assert load(genesis)["hardforks"] == expected
    assert load(genesis)["initial_balances"] == original["initial_balances"]
    assert load(wallet)["node_secret"].removeprefix("0x") == changes[1]
    assert stat.S_IMODE(wallet.stat().st_mode) == 0o400
    state = run_case(args, root, "updated-restart", secrets)
    assert state["wallets"] == transient_identity and not state["changed_inputs"]

    # An explicit overwrite on node startup persists wallet zero for the next start.
    restore_key = ("--node-secret", "5" * 64)
    state = run_case(args, root, "overwrite-start", secrets, overrides=("--overwrite-config", *restore_key))
    assert load(wallet)["node_secret"].removeprefix("0x") == restore_key[1]
    assert stat.S_IMODE(wallet.stat().st_mode) == 0o400
    restart = run_case(args, root, "overwrite-restart", secrets)
    assert restart["wallets"] == state["wallets"] and not restart["changed_inputs"]

    config.unlink()
    before = [digest(path) for path in (genesis, wallet)]
    invoke(args, root, "missing-operator-toml", config=False, success=False, diagnostic="config.toml")
    assert not config.exists() and before == [digest(path) for path in (genesis, wallet)]


def check_failures(args):
    root = args.work / "failures"
    root.mkdir()
    config, genesis, wallet = [root / name for name in INPUTS]
    config.write_text("[network\n")
    shutil.copyfile(args.seed / "genesis.json", genesis)
    before = [digest(path) for path in (config, genesis)]
    invoke(args, root, "invalid-toml", success=False)
    assert not wallet.exists() and before == [digest(path) for path in (config, genesis)]
    genesis_data = load(genesis)
    dump(genesis, {**genesis_data, "hardforks": {"stale": 1}})
    config.write_text(TOML.read_text().replace('file_name = "Taraxa_N1_%m%d%Y_%H%M%S_%5N.log"', 'file_name = ""'))
    before = [digest(path) for path in (config, genesis)]
    invoke(args, root, "invalid-log-sink", success=False)
    assert not wallet.exists() and before == [digest(path) for path in (config, genesis)]
    config.unlink()
    invalid_preset = args.work / "invalid-preset"
    invoke(args, invalid_preset, "invalid-testnet", ("--chain", "testnet"), success=False)
    assert all(not (invalid_preset / name).exists() for name in INPUTS)
    assert not (invalid_preset / "data/db").exists()
    locked = root / "read-only"
    locked.mkdir()
    subprocess.run(["mount", "--bind", locked, locked], check=True)
    try:
        subprocess.run(["mount", "-o", "remount,bind,ro", locked], check=True)
        invoke(args, root, "failed-write", paths=("config.toml", "genesis.json", "read-only/key.json"), success=False)
        assert not config.exists() and not (locked / "key.json").exists()
        assert digest(genesis) == before[1]
    finally:
        subprocess.run(["umount", locked], check=True)
    assert not (root / "data/db").exists()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("daemon", "seed", "work", "out"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--isolated", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if not args.isolated:
        os.execvp("unshare", ["unshare", "--user", "--map-root-user", "--net", "--mount", "--fork",
                             sys.executable, str(Path(__file__).resolve()), *sys.argv[1:], "--isolated"])
    os.umask(0o077)
    if any(a.is_relative_to(b) for a in (args.work, args.seed, args.out)
           for b in (args.work, args.seed, args.out) if a != b) or len({args.work, args.seed, args.out}) != 3:
        parser.error("Use separate directories for private work, seed and evidence")
    args.work.mkdir(parents=True)
    args.out.mkdir(parents=True)
    configure_namespace(args.work)
    args.chain_selector = None
    args.format = "toml"
    daemon_hash = digest(args.daemon)
    check_generation(args)
    check_existing(args)
    check_failures(args)
    if digest(args.daemon) != daemon_hash:
        raise RuntimeError("Daemon executable changed during the file tests")
    dump(args.out / "manifest.json", {
        "daemon_sha256": daemon_hash,
        "cases": {report.stem: load(report)["exit"] for report in sorted(args.out.glob("*.json"))},
    })
    print("Verified file generation, preservation, explicit updates and restart.")


if __name__ == "__main__":
    main()
