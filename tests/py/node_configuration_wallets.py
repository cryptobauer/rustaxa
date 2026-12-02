#!/usr/bin/env python3
"""Verify ordered wallet identities and private key handoff through the daemon."""

import argparse
import os
from pathlib import Path
import sys

from node_configuration_restart import configure_namespace, copy_seed, dump, run_case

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
    copy_seed(args.seed, node)
    (node / "wallet.json").unlink()
    for filename, keys in (("a.json", a), ("b.json", b)):
        dump(node / filename, keys)
    keys = [value for wallet in (a, b) for field, value in wallet.items() if field.endswith("_secret")]
    return node, keys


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
        assert not release["changed_inputs"]
        reports[name] = release["wallets"]

    assert reports["a-b"] == list(reversed(reports["b-a"]))
    assert reports["separate-node"] == reports["attached-node"]
    assert reports["a-b"][1] == reports["separate-node"][1]
    assert reports["a-b"][0]["node_public_key"] != reports["separate-node"][0]["node_public_key"]
    assert reports["separate-node"][0]["vrf_public_key"] == PUBLIC_KEYS[2]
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("daemon", "seed", "work", "out"):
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
    print("Verified wallet order, overrides and refusal cases.")


if __name__ == "__main__":
    main()
