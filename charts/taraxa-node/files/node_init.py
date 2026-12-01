"""Prepare only missing chart inputs. Validate private copies before publishing them."""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib

import tomli_w


def public_key(command, key, field):
    result = subprocess.run(["rustaxad", "--command", command, key], capture_output=True, text=True)
    if result.returncode:
        raise ValueError(f"cannot derive {field}")
    match = re.search(rf'"{field}"\s*:\s*"([0-9a-f]+)"', result.stdout)
    if not match:
        raise ValueError(f"{command} did not return {field}")
    return "0x" + match[1]


def wallet_inputs(role, multi):
    pod = os.environ["HOSTNAME"].rsplit("-", 1)[-1]
    prefix = {"node": "TARAXA_NODE", "consensusnode": "CONSENSUS_NODE",
              "consensusnodeLight": "CONSENSUS_NODE_LIGHT"}[role]

    def keys(suffix):
        return tuple(os.environ.get(f"{prefix}_{kind}_{suffix}", "") for kind in ("KEY", "VRF"))

    if not multi:
        return [("wallet_taraxa.json", *keys(pod))]
    wallets = []
    index = 1
    while True:
        key, vrf = keys(f"{pod}_{index}")
        if not key and not vrf:
            break
        if not key or not vrf:
            raise ValueError(f"missing consensus wallet key at index {index}")
        wallets.append((f"wallet_taraxa_{index}.json", key, vrf))
        index += 1
    if not wallets:
        raise ValueError("multiwallets requires at least one configured key pair")
    return wallets


def set_fields(settings, overrides):
    for key, value in overrides.items():
        if isinstance(value, dict) and isinstance(settings.get(key), dict):
            set_fields(settings[key], value)
        else:
            settings[key] = value


def custom_genesis(path, indices, explorer):
    genesis = json.loads(path.read_bytes())
    delegations = genesis["dpos"]["initial_validators"][0]["delegations"]
    validators = []
    for index in indices:
        key = os.environ[f"CONSENSUS_NODE_KEY_{index}"]
        vrf = os.environ[f"CONSENSUS_NODE_VRF_{index}"]
        address = public_key("account", key, "node_address")
        validators.append({
            "address": address, "commission": "0x0", "delegations": delegations,
            "description": "Taraxa validator", "endpoint": "", "owner": address,
            "vrf_key": public_key("vrf", vrf, "vrf_public"),
        })
    genesis["dpos"]["initial_validators"] = validators
    if explorer:
        faucet = public_key("account", os.environ["EXPLORER_FAUCET_PRIVATE_KEY"], "node_address")
        genesis["initial_balances"][faucet] = "0x1027e72f1f12813088000000"
    path.write_text(json.dumps(genesis) + "\n")


def initialize(options):
    os.umask(0o077)
    data = Path.home() / ".taraxa"
    data.mkdir(exist_ok=True)
    config = "config.toml"
    genesis = "genesis_taraxa.json"
    wallets = wallet_inputs(options["role"], options["multiwallets"])
    inputs = [config, genesis, *(name for name, _, _ in wallets)]
    missing = [name for name in inputs if not (data / name).exists()]
    if config in missing and (data / "db").exists():
        raise ValueError(f"missing node settings at {data / config} for existing chain data")
    with tempfile.TemporaryDirectory(dir=data) as scratch:
        stage = Path(scratch)
        if missing:
            for name in inputs:
                if name not in missing:
                    shutil.copyfile(data / name, stage / name)

            command = ["rustaxad", "--command", "config", "--config", config, "--genesis", genesis]
            flags = ["--chain-id", options["network"], "--data-dir", str(data)]
            if options["peers"]:
                flags += ["--boot-nodes", *options["peers"]]
            for name, key, vrf in wallets:
                overrides = []
                if name in missing:
                    if key:
                        overrides.extend(["--node-secret", key])
                    if vrf:
                        overrides.extend(["--vrf-secret", vrf])
                # CalledProcessError includes the command arguments, which can contain private keys.
                args = command + flags + options["extraArgs"] + overrides + ["--wallet", name]
                if subprocess.run(args, cwd=stage).returncode:
                    raise ValueError(f"cannot prepare settings for {name}")

            if config in missing and options["settings"]:
                settings = tomllib.loads((stage / config).read_text())
                set_fields(settings, tomllib.loads(options["settings"]))
                (stage / config).write_text(tomli_w.dumps(settings))
            custom = options["network"] not in ("841", "842", "843")
            if genesis in missing and custom:
                custom_genesis(stage / genesis, options["validators"], options["explorer"])
            for name in inputs:
                if name not in missing:
                    shutil.copyfile(data / name, stage / name)
            names = [name for name, _, _ in wallets]
            subprocess.run(command + ["--wallet", *names], cwd=stage, check=True)

            if options["explorer"] and options["role"] != "node":
                for name, key, _ in wallets:
                    if name not in missing:
                        continue
                    identity = json.loads((stage / name).read_bytes())["node_address"].removeprefix("0x")
                    if not key:
                        signed = subprocess.run(
                            ["taraxa-sign", "sign", "--key", "0x" + os.environ["EXPLORER_DELEGATION_PRIVATE_KEY"],
                             "0x" + identity], capture_output=True, text=True)
                        if signed.returncode:
                            raise ValueError("cannot sign explorer delegation")
                        signature = signed.stdout.strip()
                        subprocess.run(["curl", "--silent", options["explorer"] + "/delegate/0x" + identity
                                        + "?sig=" + signature], check=True)
                    if custom:
                        subprocess.run(["curl", "--silent", options["explorer"] + "/faucet/0x" + identity], check=True)
            for name in missing:
                os.link(stage / name, data / name)
        if options["multiwallets"]:
            manifest = stage / "wallet-paths"
            manifest.write_text("".join(f"{data / name}\n" for name, _, _ in wallets))
            manifest.replace(data / "wallet-paths")


if __name__ == "__main__":
    initialize(json.load(sys.stdin))
