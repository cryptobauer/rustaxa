#!/usr/bin/env python3
"""Check genesis startup, restart and store qualification through the release HTTP listener."""

import argparse
import fcntl
import hashlib
import http.client
import json
import os
from pathlib import Path
import pwd
import re
import shutil
import signal
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import time

RECIPIENT = "0x" + "11" * 20
HEIGHT = "0x4"
BALANCE = "0x10"
CHAIN_ID = "0x34b"
PORTS = {"p2p": 10002, "http": 7777, "ws": 8777, "graphql": 9777, "graphql_ws": 6777, "metrics": 8888}
STORE_PATHS = (Path("data/db/db"), Path("data/db/state_db"))
TOML = Path(__file__).parent / "fixtures/node_configuration/qualified_devnet.toml"
GENESIS = TOML.with_name("qualified_devnet_genesis.json")
WORD = re.compile(r"0x[0-9a-f]{64}")


def dump(path, value):
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n")


def load(path):
    return json.loads(path.read_text())


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def configure_namespace(work):
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as control:
        flags = fcntl.ioctl(control, 0x8913, struct.pack("16sH22x", b"lo", 0))
        fcntl.ioctl(control, 0x8914, struct.pack("16sH22x", b"lo", struct.unpack_from("H", flags, 16)[0] | 1))
    home = work / "home"
    (home / ".taraxa/data").mkdir(parents=True)
    uid = os.getuid()
    passwd = work / "passwd"
    rows = [row.split(":") for row in Path("/etc/passwd").read_text().splitlines()]
    for row in rows:
        if row[2] == str(uid):
            row[5] = str(home)
    passwd.write_text("".join(":".join(row) + "\n" for row in rows))
    subprocess.run(["mount", "--bind", passwd, "/etc/passwd"], check=True)
    if Path(pwd.getpwuid(uid).pw_dir) != home:
        raise RuntimeError("Private passwd home was not selected")


def copy_seed(seed, node, input_format):
    for path in seed.rglob("*"):
        mode = path.lstat().st_mode
        if not (stat.S_ISDIR(mode) or stat.S_ISREG(mode)):
            raise RuntimeError(f"Unexpected seed file type: {path.relative_to(seed)}")
    for name in ("config.json", "genesis.json", "wallet.json", "data/db"):
        source = seed / name
        target = node / name
        target.parent.mkdir(parents=True, exist_ok=True)
        if source.is_dir():
            shutil.copytree(source, target)
        else:
            shutil.copyfile(source, target)
    for path in node.rglob("*"):
        if path.is_file() and path.stat().st_nlink != 1:
            raise RuntimeError(f"Copied file has multiple links: {path.relative_to(node)}")
    wallet_path = node / "wallet.json"
    wallet = load(wallet_path)
    secrets = [wallet[key] for key in ("node_secret", "vrf_secret")]
    # Scenario 11 loads a synthetic node override and keeps its generated VRF key.
    wallet["node_secret"] = "5" * 64
    wallet.pop("node_address", None)
    wallet.pop("node_public", None)
    dump(wallet_path, wallet)
    wallet_path.chmod(0o600)
    secrets.append(wallet["node_secret"])
    if input_format == "toml":
        (node / "config.json").unlink()
        shutil.copyfile(TOML, node / "config.toml")
    else:
        config_path = node / "config.json"
        config = load(config_path)
        config["data_path"] = "unused-data"
        logging = config.get("logging", {})
        paths = [logging.get("log_path", "logs")]
        paths.extend(
            sink["file_name"]
            for profile in logging.get("configurations", [])
            for sink in profile.get("outputs", [])
            if sink["type"] == "file"
        )
        if any(Path(path).is_absolute() or ".." in Path(path).parts for path in paths):
            raise RuntimeError("Logging path leaves its operator copy")
        dump(config_path, config)
    return secrets


def rpc(method, *params):
    connection = http.client.HTTPConnection("127.0.0.1", PORTS["http"], timeout=1)
    try:
        connection.request(
            "POST",
            "/",
            json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}),
            {"Content-Type": "application/json"},
        )
        reply = connection.getresponse()
        if reply.status != 200:
            raise RuntimeError(f"{method} HTTP status {reply.status}")
        value = json.load(reply)
    finally:
        connection.close()
    if value.get("id") != 1 or "error" in value or value.get("result") is None:
        raise RuntimeError(f"{method} returned a JSON-RPC error or null result")
    return value["result"]


def wait_for_rpc(process):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline and process.poll() is None:
        try:
            return rpc("eth_blockNumber")
        except (OSError, http.client.HTTPException):
            time.sleep(0.1)
    raise RuntimeError("Daemon did not serve HTTP JSON-RPC")


def observe(height, *, genesis=False):
    expected_height, expected_balance, count = ("0x0", "0xa", 0) if genesis else (HEIGHT, BALANCE, 3)
    if height != expected_height or rpc("eth_chainId") != CHAIN_ID:
        raise RuntimeError("Wrong finalized height or chain ID")
    result = {"chain_id": CHAIN_ID, "height": height, "coinbase": rpc("eth_coinbase"), "blocks": {}}
    for tag in ("latest", height):
        block = rpc("eth_getBlockByNumber", tag, False)
        balance = rpc("eth_getBalance", RECIPIENT, tag)
        transactions = block["transactions"]
        if (
            block["number"] != expected_height
            or balance != expected_balance
            or len(transactions) != count
            or any(not WORD.fullmatch(word) for word in [block["hash"], block["stateRoot"], *transactions])
        ):
            raise RuntimeError(f"Wrong finalized block or balance at {tag}")
        if genesis and block["hash"] != "0x3148d326cd411389616088eafdfff6189eb31d7e8c2940592dcbdcbe4330d7ac":
            raise RuntimeError("Genesis block differs from the pure C++ reference")
        result["blocks"][tag] = {
            "hash": block["hash"],
            "state_root": block["stateRoot"],
            "transactions": transactions,
            "recipient": RECIPIENT,
            "balance": balance,
        }
    if result["blocks"]["latest"] != result["blocks"][height]:
        raise RuntimeError("Latest and explicit height returned different finalized results")
    return result


def observe_paths(process, node, work, seed, data="data"):
    paths = [Path(data) / path.relative_to("data") for path in STORE_PATHS]
    descriptors = Path(f"/proc/{process.pid}/fd")
    stores = {str(path): [] for path in paths}
    for fd in descriptors.iterdir():
        if fd.name in {"0", "1", "2"}:
            continue
        try:
            target = Path(os.readlink(fd))
        except FileNotFoundError:
            continue
        if target.is_relative_to(seed) or (target.is_relative_to(work) and not target.is_relative_to(node)):
            raise RuntimeError(f"Daemon opened a file outside its operator copy: {target}")
        for path in paths:
            store = node / path
            if target.is_relative_to(store):
                stores[str(path)].append(str(target.relative_to(store)))
    if not all(stores.values()):
        raise RuntimeError("Daemon must have open files in both stores")
    return {path: sorted(set(files)) for path, files in stores.items()}


def observe_listeners():
    for name, port in PORTS.items():
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=1):
                pass
        except OSError as error:
            raise RuntimeError(f"{name} is not listening on {port}") from error
    return PORTS


def redact(output, secrets):
    text = output.decode(errors="replace")
    for secret in secrets:
        if secret:
            text = re.sub(re.escape(secret), "[REDACTED]", text, flags=re.IGNORECASE)
    return text


def observe_wallets(diagnostic):
    names = {"node_public_key": "Node public keys", "address": "Node addresses", "vrf_public_key": "Node VRF public keys"}
    keys = {}
    for name, label in names.items():
        match = re.search(rf"{label}:\s+(?:\x1b\[[\d;]+m)*\[([\da-f ]+)\]", diagnostic)
        if match is None:
            raise RuntimeError(f"Daemon did not report {label}")
        keys[name] = match[1].split()
    return [dict(zip(names, wallet, strict=True)) for wallet in zip(*keys.values(), strict=True)]


def compare_public_host(args, node, secrets):
    command = [str(args.fixture), "--describe-selected-toml-host"]
    report = subprocess.run(command, cwd=node, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=30)
    diagnostic = redact(report.stdout, secrets)
    (args.out / "public-host.log").write_text(diagnostic)
    dump(args.out / "public-host-command.json", {"command": command, "exit": report.returncode})
    report.check_returncode()
    lines = [line for line in diagnostic.splitlines() if line.startswith("{")]
    if len(lines) != 1:
        raise RuntimeError("Expected one public host description")
    host = json.loads(lines[0])
    dump(args.out / "public-host.json", host)
    if host != load(args.public_reference)["host"]:
        raise RuntimeError("App's public host settings differ from the reference")


def run_case(args, node, name, secrets, *, data="data", genesis=False, reject=None, wallets=("wallet.json",), overrides=()):
    config = f"config.{args.format}"
    inputs = [config, "genesis.json", *wallets]
    before = {name: digest(node / name) for name in inputs}
    command = [str(args.daemon), "--config", config, "--wallet", *wallets, "--genesis", "genesis.json",
               "--data-dir", data, *overrides]
    if args.chain_selector:
        command.extend(("--chain", args.chain_selector))
    record = {"command": [redact(value.encode(), secrets) for value in command]}
    try:
        with tempfile.TemporaryFile(dir=args.work) as output:
            process = subprocess.Popen(command, cwd=node, stdout=output, stderr=subprocess.STDOUT)
            try:
                if reject is None:
                    record["rpc"] = observe(wait_for_rpc(process), genesis=genesis)
                    record["store_files"] = observe_paths(process, node, args.work, args.seed, data)
                    record["listeners"] = observe_listeners()
                    if overrides:
                        cmdline = Path(f"/proc/{process.pid}/cmdline").read_bytes()
                        if any(secret and secret.encode() in cmdline for secret in secrets):
                            raise RuntimeError("A wallet secret remained in the process arguments")
                        record["secret_arguments_cleared"] = True
                else:
                    try:
                        process.wait(timeout=30)
                    except subprocess.TimeoutExpired:
                        raise RuntimeError("Daemon did not exit after invalid input") from None
            finally:
                alive = process.poll() is None
                if alive:
                    process.terminate()
                try:
                    record["exit"] = process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    record["exit"] = process.wait()
                    raise RuntimeError("Daemon did not stop within ten seconds") from None
                finally:
                    output.seek(0)
                    diagnostic = redact(output.read(), secrets)
                    (args.out / f"{name}.log").write_text(diagnostic)
        if reject is None:
            if not alive or record["exit"] not in (0, -signal.SIGTERM):
                raise RuntimeError("Unexpected release process exit")
            record["wallets"] = observe_wallets(diagnostic)
            if "0x" + record["wallets"][0]["address"] != record["rpc"]["coinbase"]:
                raise RuntimeError("Primary wallet and RPC coinbase differ")
        elif alive or record["exit"] == 0 or not re.search(reject, diagnostic, re.IGNORECASE):
            raise RuntimeError("Daemon did not reject the selected store for the expected reason")
    finally:
        record["changed_inputs"] = [name for name in inputs if before[name] != digest(node / name)]
        dump(args.out / f"{name}.json", record)
    return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("daemon", "seed", "out", "work"):
        parser.add_argument(f"--{option}", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--format", required=True, choices=("json", "toml"))
    parser.add_argument("--reference", type=Path)
    parser.add_argument("--chain-selector", choices=("mainnet", "testnet", "devnet"))
    parser.add_argument("--fixture", type=lambda value: Path(value).resolve())
    parser.add_argument("--public-reference", type=Path)
    parser.add_argument("--isolated", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if bool(args.fixture) != bool(args.public_reference):
        parser.error("--fixture and --public-reference must be used together")
    if not args.isolated:
        os.execvp("unshare", ["unshare", "--user", "--map-root-user", "--net", "--mount", "--fork",
                            sys.executable, str(Path(__file__).resolve()), *sys.argv[1:], "--isolated"])
    os.umask(0o077)
    if (args.work.is_relative_to(args.out) or args.out.is_relative_to(args.work)
            or args.seed.is_relative_to(args.out)):
        raise RuntimeError("Private runtime files must be outside the evidence directory")
    args.out.mkdir(parents=True)
    args.work.mkdir(parents=True)
    configure_namespace(args.work)
    node = args.work / "operator"
    secrets = copy_seed(args.seed, node, args.format)
    first = run_case(args, node, "start", secrets)
    second = run_case(args, node, "restart", secrets)
    manifest = {
        "daemon_sha256": digest(args.daemon),
        "format": args.format,
        "rpc": first["rpc"],
        "listeners": first["listeners"],
        "stores": sorted(first["store_files"]),
        "wallets": first["wallets"],
    }
    for field in ("rpc", "listeners", "wallets"):
        if first[field] != second[field]:
            raise RuntimeError(f"{field} changed after restart")
    if args.reference:
        reference = load(args.reference)
        for field in ("rpc", "listeners", "stores", "wallets"):
            if manifest[field] != reference[field]:
                raise RuntimeError(f"{field} differs from the reference")
    if args.fixture:
        compare_public_host(args, node, secrets)
    fresh = args.work / "fresh"
    fresh_secrets = copy_seed(args.seed, fresh, args.format)
    shutil.copyfile(GENESIS, fresh / "genesis.json")
    (fresh / "new-data").mkdir()
    genesis = run_case(args, fresh, "first-start", fresh_secrets, data="new-data", genesis=True)
    restart = run_case(args, fresh, "genesis-restart", fresh_secrets, data="new-data", genesis=True)
    if genesis["rpc"] != restart["rpc"] or genesis["changed_inputs"] or restart["changed_inputs"]:
        raise RuntimeError("Genesis RPC results or operator inputs changed")
    primary = fresh / "new-data/db/db"
    primary.rename(fresh / "detached-primary")
    run_case(args, fresh, "missing-primary", fresh_secrets, data="new-data", reject="PRODUCTION_PRIMARY_PATH_MISSING")
    if primary.exists():
        raise RuntimeError("Startup replaced the missing primary store")
    (fresh / "detached-primary").rename(primary)
    concrete = fresh / "new-data/db/state_db"
    concrete.rename(fresh / "genesis-state")
    run_case(args, fresh, "second-genesis-pair", fresh_secrets, data="other-data", genesis=True)
    (fresh / "other-data/db/state_db").rename(concrete)
    run_case(args, fresh, "mismatched-pair", fresh_secrets, data="new-data", reject="PRODUCTION_CONCRETE_PAIRING_MISMATCH")
    concrete.rename(fresh / "other-data/db/state_db")
    (fresh / "genesis-state").rename(concrete)
    restored = run_case(args, fresh, "restored-pair", fresh_secrets, data="new-data", genesis=True)
    if restored["rpc"] != genesis["rpc"]:
        raise RuntimeError("Rejected startup changed the original genesis pair")
    missing = args.work / "missing-store"
    missing_secrets = copy_seed(args.seed, missing, args.format)
    (missing / STORE_PATHS[1]).rename(missing / "detached-state")
    run_case(args, missing, "missing-concrete", missing_secrets, reject="PRODUCTION_CONCRETE_PATH_MISSING")
    foreign = args.work / "foreign-genesis"
    foreign_secrets = copy_seed(args.seed, foreign, args.format)
    genesis_path = foreign / "genesis.json"
    genesis = load(genesis_path)
    balances = genesis["initial_balances"]
    recipient_key = next(address for address in balances if address.removeprefix("0x") == RECIPIENT[2:])
    balances[recipient_key] = "0x11"
    dump(genesis_path, genesis)
    run_case(args, foreign, "foreign-genesis", foreign_secrets, reject="concrete lifecycle chain identity mismatch")
    invalid = args.work / "invalid-signature"
    invalid_secrets = copy_seed(args.seed, invalid, args.format)
    genesis_path = invalid / "genesis.json"
    genesis = load(genesis_path)
    genesis["dag_genesis_block"]["sig"] = "00" * 65
    dump(genesis_path, genesis)
    run_case(args, invalid, "invalid-signature", invalid_secrets, reject="PRODUCTION_SELECTED_GENESIS_SIGNATURE_INVALID")
    dump(args.out / "manifest.json", manifest)
    print(f"Restart verified at {HEIGHT} with recipient balance {BALANCE}. Evidence saved in {args.out}.")


if __name__ == "__main__":
    main()
