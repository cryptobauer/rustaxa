#!/usr/bin/env python3
"""Verify ordered wallet identities and private key handoff through the daemon."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

from node_configuration_restart import configure_namespace, copy_seed, dump, redact, run_case

PUBLIC_KEYS = (
    "8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c",
    "8139770ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b394",
    "ed4928c628d1c2c6eae90338905995612959273a5c63f93636c14614ac8737d1",
)


def wallet(node_byte, index):
    return {
        "node_secret": bytes([node_byte] * 32).hex(),
        "vrf_secret": bytes([index + 1] * 32).hex() + PUBLIC_KEYS[index],
        "vrf_public": PUBLIC_KEYS[index],
    }


def prepare(args, name, a, b):
    node = args.work / name
    copy_seed(args.seed, node, args.format)
    (node / "wallet.json").unlink()
    for filename, keys in (("a.json", a), ("b.json", b)):
        dump(node / filename, keys)
    keys = [value for wallet in (a, b) for field, value in wallet.items() if field.endswith("_secret")]
    return node, keys


def observe_host(args, node, names, overrides, secrets, case):
    command = [str(args.fixture), "--describe-toml-wallets", "--config", "config.toml",
               "--genesis", "genesis.json", "--wallet", *names, "--data-dir", "data", *overrides]
    try:
        completed = subprocess.run(command, cwd=node, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=30)
    except subprocess.TimeoutExpired as error:
        (args.out / f"{case}-host.log").write_text(redact(error.stdout or b"", secrets))
        dump(args.out / f"{case}-host-command.json", {
            "timeout": True,
            "command": [redact(value.encode(), secrets) for value in command],
        })
        raise RuntimeError(f"App wallet observation timed out for {case}") from None
    diagnostic = redact(completed.stdout, secrets)
    (args.out / f"{case}-host.log").write_text(diagnostic)
    dump(args.out / f"{case}-host-command.json", {
        "exit": completed.returncode,
        "command": [redact(value.encode(), secrets) for value in command],
    })
    if completed.returncode:
        raise RuntimeError(f"App wallet observation failed for {case}")
    lines = [line for line in diagnostic.splitlines() if line.startswith("{")]
    if len(lines) != 1:
        raise RuntimeError("Expected one wallet identity report")
    observed = json.loads(lines[0])
    dump(args.out / f"{case}-host.json", observed)
    assert observed["rejects_out_of_range_index"]
    assert observed["peer_id"] == observed["wallets"][0]["node_public_key"]
    for index, identity in enumerate(observed["wallets"]):
        assert identity["index"] == index
        assert identity["recovered_key"] == identity["node_public_key"]
    return observed


def check(args):
    a, b, c = wallet(0x55, 0), wallet(0x44, 1), wallet(0x88, 2)
    first, second = ("a.json", "b.json"), ("b.json", "a.json")
    options = [
        ("a-b", first, ()),
        ("b-a", second, ()),
        ("separate-node", first, ("--node-secret", c["node_secret"], "--vrf-secret=" + c["vrf_secret"])),
        ("attached-node", first, ("--node-secret=" + c["node_secret"], "--vrf-secret", c["vrf_secret"])),
    ]
    reports = {}
    for name, order, overrides in options:
        node, secrets = prepare(args, name, a, b)
        secrets.extend((c["node_secret"], c["vrf_secret"]))
        release = run_case(args, node, name, secrets, wallets=order, overrides=overrides)
        host = observe_host(args, node, order, overrides, secrets, name)
        assert [
            {key: value for key, value in identity.items() if key in ("address", "node_public_key", "vrf_public_key")}
            for identity in host["wallets"]
        ] == release["wallets"]
        assert not release["changed_inputs"]
        reports[name] = host

    def signed_ids(name):
        return [(wallet["node_public_key"], wallet["vrf_public_key"], wallet["signature"])
                for wallet in reports[name]["wallets"]]

    assert signed_ids("a-b") == list(reversed(signed_ids("b-a")))
    assert reports["a-b"]["peer_id"] != reports["b-a"]["peer_id"]
    assert signed_ids("separate-node") == signed_ids("attached-node")
    assert signed_ids("a-b")[1] == signed_ids("separate-node")[1]
    assert signed_ids("a-b")[0][0] != signed_ids("separate-node")[0][0]
    assert signed_ids("separate-node")[0][1] == PUBLIC_KEYS[2]
    for name, valid, bad, diagnostic in [
        ("duplicate-node", a, wallet(0x55, 1), "duplicate node key"),
        ("duplicate-vrf", a, wallet(0x44, 0), "duplicate VRF key"),
        ("empty-node", {**a, "node_secret": ""}, b, "invalid node_secret"),
        ("malformed-vrf", {**a, "vrf_secret": "invalid-wallet-key-value"}, b, "invalid vrf_secret"),
        ("wrong-vrf-half", {**a, "vrf_secret": a["vrf_secret"][:64] + PUBLIC_KEYS[2]}, b, "VRF_WALLET_SEED_MISMATCH"),
        ("wrong-node-public", {**a, "node_public": "00" * 64}, b, "node_public does not match"),
        ("wrong-address", {**a, "node_address": "00" * 20}, b, "node_address does not match"),
        ("wrong-vrf-public", {**a, "vrf_public": PUBLIC_KEYS[2]}, b, "vrf_public does not match"),
    ]:
        node, secrets = prepare(args, name, valid, bad)
        run_case(args, node, name, secrets, wallets=first, reject=diagnostic)
    if any(report["settings_hold_keys"] for report in reports.values()):
        raise RuntimeError("The C++ App's public settings still retain node keys")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("daemon", "fixture", "seed", "work", "out"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument("--isolated", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if not args.isolated:
        os.execvp("unshare", ["unshare", "--user", "--map-root-user", "--net", "--mount", "--fork",
                            sys.executable, str(Path(__file__).resolve()), *sys.argv[1:], "--isolated"])
    os.umask(0o077)
    if args.work.is_relative_to(args.out) or args.out.is_relative_to(args.work) or args.seed.is_relative_to(args.out):
        parser.error("Private files must be outside the evidence directory")
    args.work.mkdir(parents=True)
    args.out.mkdir(parents=True)
    configure_namespace(args.work)
    args.format = "toml"
    args.chain_selector = None
    check(args)
    print("Verified wallet order, peer IDs, indexed signatures, overrides and refusal cases.")


if __name__ == "__main__":
    main()
