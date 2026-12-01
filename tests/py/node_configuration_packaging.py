#!/usr/bin/env python3
"""Check the shipped entrypoint, command dispatch and scoped maintenance on private operator copies."""

import argparse
import json
import os
from pathlib import Path
import pwd
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import tomllib
from types import SimpleNamespace

from node_configuration_restart import (
    GENESIS, configure_namespace, copy_seed, digest, dump, load, observe, observe_paths, redact, run_case, wait_for_rpc,
)

REPO = Path(__file__).resolve().parents[2]
INPUTS = ("config.toml", "genesis.json", "wallet.json")
MAINTENANCE = {
    "rebuild-db": [], "rebuild-db-period": ["1"], "revert-to-period": ["1"],
    "migrate-only": [], "migrate-receipts-by-period": [],
}


def command(args, name, program, cwd, *, success=True, marker=None, env=None, private=False):
    try:
        run = subprocess.run(program, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=30)
    except subprocess.TimeoutExpired:
        raise RuntimeError(f"{name} did not exit within 30 seconds") from None
    output = run.stdout.decode(errors="replace")
    public_command = [str(value) for value in (program[:3] if private else program)]
    if private and len(program) > 3:
        public_command.append("[redacted key]")
    result = {"exit": run.returncode, "command": public_command}
    if marker:
        result["diagnostic_matched"] = bool(re.search(marker, output, re.IGNORECASE))
    dump(args.out / f"{name}.json", result)
    if run.returncode < 0 or (run.returncode == 0) != success or result.get("diagnostic_matched") is False:
        if not private:
            (cwd / f"{name}.private.log").write_text(output)
        raise RuntimeError(f"{name} failed its exit or diagnostic check")
    return output


def cli(args):
    cwd = args.work / "commands"
    cwd.mkdir()
    command(args, "help", [args.daemon, "--help"], cwd, marker=r"usage")
    output = command(args, "version", [args.daemon, "--version"], cwd)
    version, _ = json.JSONDecoder().raw_decode(output[output.index("{"):])
    manifest = tomllib.loads((REPO / "rust/crates/rustaxad/Cargo.toml").read_text())
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=REPO, text=True).strip()
    if version["version"] != manifest["package"]["version"] or version["git_commit_hash"] != revision:
        raise RuntimeError("The release version differs from the Cargo manifest or checkout")
    dump(args.out / "version-fields.json", version)

    for name, flags, marker in [
        ("unknown-command", ["--command", "unknown"], "command"),
        ("unknown-option", ["--unknown-option"], "option"),
        ("conflicting-selectors", ["--chain", "devnet", "--chain-id", "843"], "chain"),
        ("unknown-plugin", ["--plugins", "absent"], "plugin"),
    ]:
        command(args, name, [args.daemon, *flags], cwd, success=False, marker=marker)

    wallet = load(args.seed / "wallet.json")
    for name, prefix, lengths in [("account", "node", {"node_address": 40, "node_public": 128, "node_secret": 64}),
                                   ("vrf", "vrf", {"vrf_public": 64, "vrf_secret": 128})]:
        def utility(label, *values):
            output = command(args, f"{name}-{label}", [args.daemon, "--command", name, *values], cwd, private=True)
            fields = dict(re.findall(r'"(\w+)"\s*:\s*"([0-9a-f]+)"', output))
            if {k: len(v) for k, v in fields.items()} != lengths:
                raise RuntimeError(f"{name}-{label} returned incompatible key fields")
            dump(args.out / f"{name}-{label}-fields.json", {key: len(value) for key, value in fields.items()})
            return fields

        generated = utility("generate")
        key = prefix + "_secret"
        if generated != utility("derive-generated", generated[key]):
            raise RuntimeError(f"{name} failed to derive the generated identity")
        known = {k: wallet[k].removeprefix("0x") for k in lengths}
        if utility("derive-known", known[key]) != known:
            raise RuntimeError(f"{name} failed to derive the reference identity")
        malformed = "invalid-key-must-remain-private-" + known[key][:15]
        output = command(args, f"{name}-invalid", [args.daemon, "--command", name, malformed],
                         cwd, success=False, private=True)
        if malformed in output or known[key][:15] in output:
            raise RuntimeError(f"{name} printed the invalid secret")
    base = Path(pwd.getpwuid(os.getuid()).pw_dir) / ".taraxa"
    if list(cwd.iterdir()) or any((base / name).exists() for name in INPUTS):
        raise RuntimeError("A utility or invalid command wrote operator inputs")


def removal(args, name, flags, *, success=False, removed=(), marker=None, invalid=False):
    node = args.work / name
    secrets = copy_seed(args.seed, node, "toml")
    markers = {}
    for root in ("selected", "unselected"):
        for parent in ("db", "net"):
            relative = f"{root}/{parent}"
            if name == "destroy-node" and relative == "selected/net":
                continue
            path = node / relative
            path.mkdir(parents=True)
            (path / "sentinel").write_text(relative)
            markers[relative] = path / "sentinel"
    for child in ("db", "net"):
        if f"selected/{child}" not in markers:
            continue
        (node / "selected" / child / "other-root").symlink_to(node / "unselected" / child, target_is_directory=True)
    if invalid:
        (node / "config.toml").write_text("[network\n")
    inputs = ["--config", "config.toml", "--genesis", "genesis.json", "--wallet", "wallet.json", "--data-dir",
              "selected"]
    if name == "destroy-node":
        shutil.copyfile(GENESIS, node / "genesis.json")
        run_case(SimpleNamespace(**vars(args), format="toml", chain_selector=None), node, name,
                 secrets, data="selected", genesis=True, overrides=flags)
    else:
        command(args, name, [args.daemon, *inputs, *flags], node, success=success, marker=marker)
    for relative, path in markers.items():
        if relative in removed:
            if path.exists() or (name != "destroy-node" and path.parent.exists()):
                raise RuntimeError(f"{name} did not remove {relative}")
        elif path.read_text() != relative:
            raise RuntimeError(f"{name} changed {relative}")
    dump(args.out / f"{name}-directories.json", {
        "removed": sorted(removed), "preserved": sorted(markers.keys() - set(removed)),
    })


def maintenance(args):
    for mode, values in MAINTENANCE.items():
        removal(args, mode, ["--" + mode, *values], marker="PRODUCTION_EXISTING_STATE_REQUIRED")
    removal(args, "config-no-removal", ["--command", "config"], success=True)
    for flag, target in [("--destroy-db", "selected/db"), ("--rebuild-network", "selected/net")]:
        name = flag.removeprefix("--")
        removal(args, name + "-config", ["--command", "config", flag], success=True, removed=[target])
        removal(args, name + "-invalid-input", ["--command", "config", flag], invalid=True)
        removal(args, name + "-incompatible", [flag, "--rebuild-db"], marker="PRODUCTION_EXISTING_STATE_REQUIRED")
    removal(args, "destroy-node", ["--destroy-db"], removed=["selected/db"])


def daemon_pid(wrapper, binary):
    pending = [wrapper.pid]
    while pending:
        pid = pending.pop()
        process = Path(f"/proc/{pid}")
        try:
            if (process / "exe").resolve(strict=True) == binary:
                return pid
            children = (process / f"task/{pid}/children").read_text()
        except FileNotFoundError:
            continue
        pending.extend(map(int, children.split()))
    raise RuntimeError("The packaged entrypoint did not run the selected release")


def launch(args, name, mode, env, node, secrets, reference):
    run_dir = args.work / "entrypoint"
    run_dir.mkdir(exist_ok=True)
    with tempfile.TemporaryFile(dir=run_dir) as output:
        command_line = ["bash", args.entrypoint, *mode]
        wrapper = subprocess.Popen(command_line, cwd=run_dir, env=env, stdout=output, stderr=subprocess.STDOUT,
                                   start_new_session=True)
        report = {"command": [str(value) for value in command_line], "config_path": env.get("TARAXA_CONF_PATH")}
        try:
            report["rpc"] = observe(wait_for_rpc(wrapper))
            pid = daemon_pid(wrapper, args.daemon)
            # The restart driver inspects the PID of the daemon with open RocksDB files.
            report["stores"] = observe_paths(SimpleNamespace(pid=pid), node, args.work, args.seed)
            if report["rpc"] != reference:
                raise RuntimeError(f"{name} differs from the qualified restart reference")
        finally:
            try:
                os.killpg(wrapper.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                wrapper.wait(timeout=10)
            except subprocess.TimeoutExpired:
                os.killpg(wrapper.pid, signal.SIGKILL)
                wrapper.wait()
                raise RuntimeError(f"{name} did not stop within ten seconds") from None
            finally:
                report["exit"] = wrapper.returncode
                output.seek(0)
                (args.out / f"{name}.log").write_text(redact(output.read(), secrets))
                dump(args.out / f"{name}.json", report)
    return report


def packaged(args):
    home = Path(pwd.getpwuid(os.getuid()).pw_dir)
    node = home / ".taraxa"
    secrets = copy_seed(args.seed, node, "toml")
    config = node / "config.toml"
    config.write_text(config.read_text().replace('data_path = "unused-data"\n', ""))
    before = [digest(node / f) for f in INPUTS]
    reference = load(args.reference)["rpc"]
    env = {**os.environ, "PATH": str(args.daemon.parent) + os.pathsep + os.environ["PATH"],
           "HOSTNAME": "private-1", "TARAXA_IMAGE_RUSTAXA_ENABLE": "ON", "TARAXA_COPY_COREDUMPS": "false", "TARAXA_SLEEP_DIAGNOSE": "false"}
    for name in ("TARAXA_CONF_PATH", "ADVERTISED_IP_1", "ADVERTISED_PORT_1"):
        env.pop(name, None)
    for name in ("default-start", "default-restart"):
        launch(args, name, ["single"], env, node, secrets, reference)
        if before != [digest(node / f) for f in INPUTS]:
            raise RuntimeError(f"{name} changed an operator input")
    launch(args, "zero-periods", ["rustaxad", "--rebuild-db-period", "0", "--revert-to-period", "0"],
           env, node, secrets, reference)
    custom = node / "custom settings.toml"
    config.rename(custom)
    env["TARAXA_CONF_PATH"] = str(custom)
    launch(args, "explicit-join", ["join", "843"], env, node, secrets, reference)
    if digest(custom) != before[0] or config.exists():
        raise RuntimeError("The explicit settings path was rewritten or ignored")
    custom.write_text("[network\n")
    command(args, "entrypoint-startup-error", ["bash", args.entrypoint, "single"], args.work, success=False,
            marker=r"TOML|node settings", env=env)
    custom.unlink()
    legacy = node / "config.json"
    shutil.copyfile(args.seed / "config.json", legacy)
    preserved = [legacy, node / "wallet.json", node / "genesis.json"]
    original = {path.name: digest(path) for path in preserved}
    for name, selected in (("explicit-json", legacy), ("legacy-directory", None)):
        if selected:
            env["TARAXA_CONF_PATH"] = str(selected)
        else:
            env.pop("TARAXA_CONF_PATH")
        command(args, name, ["bash", args.entrypoint, "single"], args.work, success=False, marker="TOML", env=env)
        if list(node.glob("*.toml")) or original != {path.name: digest(path) for path in preserved}:
            raise RuntimeError(f"{name} changed the legacy operator inputs")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("daemon", "seed", "work", "out", "reference"):
        parser.add_argument(f"--{name}", required=True, type=lambda value: Path(value).resolve())
    parser.add_argument("--entrypoint", default=REPO / "docker-entrypoint.sh", type=lambda value: Path(value).resolve())
    parser.add_argument("--isolated", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if not args.isolated:
        os.execvp("unshare", ["unshare", "--user", "--map-root-user", "--net", "--mount", "--fork",
                             sys.executable, str(Path(__file__).resolve()), *sys.argv[1:], "--isolated"])
    os.umask(0o077)
    for left, right in ((args.work, args.out), (args.work, args.seed), (args.seed, args.out)):
        if left.is_relative_to(right) or right.is_relative_to(left):
            parser.error("Use separate seed, private work and evidence directories")
    args.work.mkdir(parents=True)
    args.out.mkdir(parents=True)
    configure_namespace(args.work)
    cli(args)
    maintenance(args)
    packaged(args)
    dump(args.out / "manifest.json", {"daemon_sha256": digest(args.daemon), "entrypoint_sha256": digest(args.entrypoint),
                                       "reference_sha256": digest(args.reference)})
    print(f"Verified CLI, maintenance and packaged restart. Evidence saved in {args.out}.")


if __name__ == "__main__":
    main()
