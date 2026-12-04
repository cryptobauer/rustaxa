import json
import os
import subprocess
import time
from pathlib import Path
from random import choice
from typing import TypedDict

import click
import tomlkit
from tomlkit.items import InlineTable, Table


class Faucet(TypedDict):
    chain_id: int
    faucet_private_key: str
    faucet_public_address: str


Wallet = tuple[str, str, str, str, str]


def node_paths(root: Path, name: str, container: bool) -> tuple[Path, Path, Path]:
    if container:
        node = root / name
        return node / "config.toml", node / "wallet.json", node / "genesis.json"
    return (
        root / f"conf-{name}.toml",
        root / f"wallet-{name}.json",
        root / f"genesis-{name}.json",
    )


def node_names(consensus_nodes: int, rpc_nodes: int) -> list[str]:
    return [
        f"{role}-node-{index}"
        for role, count in (("consensus", consensus_nodes), ("rpc", rpc_nodes))
        for index in range(count)
    ]


def private_json(path: Path, value: object) -> None:
    with os.fdopen(
        os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w"
    ) as output:
        json.dump(value, output, indent=2)


def load_faucet(binary: str, root: Path) -> Faucet:
    path = root / "faucet-wallet.json"
    if path.exists():
        saved = json.loads(path.read_text())
        if not isinstance(saved, dict):
            raise click.ClickException("Invalid faucet wallet")
        chain_id = saved.get("chain_id")
        key = saved.get("faucet_private_key")
        address = saved.get("faucet_public_address")
        if (
            type(chain_id) is not int
            or not isinstance(key, str)
            or not isinstance(address, str)
        ):
            raise click.ClickException("Invalid faucet wallet")
        return {
            "chain_id": chain_id,
            "faucet_private_key": key,
            "faucet_public_address": address,
        }
    account = key_fields(binary, "account")
    wallet: Faucet = {
        "chain_id": choice([n for n in range(500, 1001) if n not in (841, 842, 843)]),
        "faucet_private_key": account["node_secret"],
        "faucet_public_address": account["node_address"],
    }
    private_json(path, wallet)
    return wallet


def prepare(
    binary: str,
    root: Path,
    consensus_nodes: int,
    rpc_nodes: int,
    container: bool = False,
    sender_count: int = 1,
) -> tuple[Faucet, dict[str, tuple[str, str]]]:
    names = node_names(consensus_nodes, rpc_nodes)
    validators = {}
    peers = []
    for index, name in enumerate(names[:consensus_nodes]):
        _, wallet, _ = node_paths(root, name, container)
        fields = generate_node_wallet(binary, wallet)
        validators[name] = fields
        host = f"{name}:10002" if container else f"127.0.0.1:10{index + 1}02"
        peers.append(f"{host}/{fields[1]}")
    faucet = load_faucet(binary, root)
    senders = [
        {
            "address": faucet["faucet_public_address"],
            "private_key": faucet["faucet_private_key"],
        }
    ]
    if container:
        for _ in range(sender_count - 1):
            account = key_fields(binary, "account")
            senders.append(
                {
                    "address": account["node_address"],
                    "private_key": account["node_secret"],
                }
            )
        (root / "inputs").mkdir()
        private_json(
            root / "inputs" / "senders.json",
            {"chain_id": faucet["chain_id"], "senders": senders},
        )

    genesis_bytes = None
    for name in names:
        config, wallet, genesis = node_paths(root, name, container)
        if all(path.is_file() for path in (config, wallet, genesis)):
            current = genesis.read_bytes()
            if genesis_bytes is not None and json.loads(current) != json.loads(
                genesis_bytes
            ):
                raise click.ClickException(f"Existing genesis differs for {name}")
            genesis_bytes = current
            continue
        if genesis.exists() and not config.exists():
            raise click.ClickException(f"Missing node settings at {config}")
        if name in validators and genesis_bytes is not None and not container:
            raise click.ClickException(
                "Cannot increase number of consensus nodes without resetting the network"
            )
        config.parent.mkdir(parents=True, exist_ok=True)
        data_path = "/node/data" if container else str(root / f"db-{name}")
        cmd = [
            binary,
            "--command",
            "config",
            "--chain-id",
            str(faucet["chain_id"]),
            "--config",
            str(config),
            "--genesis",
            str(genesis),
            "--wallet",
            str(wallet),
            "--data-dir",
            data_path,
        ]
        if peers:
            cmd.extend(["--boot-nodes", *peers])
        if name in validators:
            secret, _, _, vrf_secret, _ = validators[name]
            if container:
                private_json(wallet, {"node_secret": secret, "vrf_secret": vrf_secret})
            else:
                cmd.extend(["--node-secret", secret, "--vrf-secret", vrf_secret])
        if subprocess.run(
            cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        ).returncode:
            raise click.ClickException(f"Could not generate the inputs for {name}")
        settings = tomlkit.parse(config.read_text())
        network = settings["network"]
        if not isinstance(network, (Table, InlineTable)):
            raise click.ClickException(f"Invalid network settings for {name}")
        if container:
            network["listen_ip"] = "0.0.0.0"
            rpc = network["rpc"]
            if not isinstance(rpc, (Table, InlineTable)):
                raise click.ClickException(f"Invalid RPC settings for {name}")
            del rpc["ws_port"]
            del network["graphql"]
            del network["prometheus"]
        else:
            role, _, index_text = name.split("-")
            prefix = "0" if role == "consensus" else "1"
            number = int(index_text) + 1
            network["listen_port"] = int(f"1{prefix}{number}02")
            for service, field, base in (
                ("rpc", "http_port", 7),
                ("rpc", "ws_port", 8),
                ("graphql", "http_port", 2),
                ("graphql", "ws_port", 3),
                ("prometheus", "listen_port", 6),
            ):
                section = network[service]
                if not isinstance(section, (Table, InlineTable)):
                    raise click.ClickException(f"Invalid {service} settings for {name}")
                section[field] = int(f"{base}{prefix}{number}7")
        config.write_text(tomlkit.dumps(settings))
        if genesis_bytes is None:
            model = json.loads(genesis.read_text())
            template = model["dpos"]["initial_validators"][0]
            balances = model["initial_balances"]
            by_address = {
                address.removeprefix("0x").lower(): int(value, 16)
                for address, value in balances.items()
            }
            delegations = {
                address: hex(
                    min(
                        int(amount, 16),
                        by_address[address.removeprefix("0x").lower()]
                        // len(validators),
                    )
                )
                for address, amount in template["delegations"].items()
            }
            model["dpos"]["initial_validators"] = [
                dict(
                    template,
                    address=fields[2],
                    owner=fields[2],
                    vrf_key=fields[4],
                    delegations=delegations,
                )
                for fields in validators.values()
            ]
            funding = balances.pop(next(iter(balances)))
            amount, remainder = divmod(int(funding, 16), len(senders))
            for index, sender in enumerate(senders):
                balances[sender["address"]] = hex(
                    amount + (remainder if index == 0 else 0)
                )
            model["dag_genesis_block"]["timestamp"] = hex(int(time.time()))
            genesis_bytes = json.dumps(model, indent=2).encode()
        genesis.write_bytes(genesis_bytes)
    return faucet, {name: (fields[2], fields[4]) for name, fields in validators.items()}


def generate_node_wallet(binary: str, wallet_path: Path) -> Wallet:
    if not os.path.isfile(wallet_path):
        return generate_wallet(binary)
    with open(wallet_path) as wallet_file:
        wallet = json.load(wallet_file)
    if not all(key in wallet for key in ("node_public", "node_address")):
        wallet.update(key_fields(binary, "account", wallet["node_secret"]))
    if "vrf_public" not in wallet:
        wallet.update(key_fields(binary, "vrf", wallet["vrf_secret"]))
    return (
        wallet["node_secret"],
        wallet["node_public"],
        wallet["node_address"],
        wallet["vrf_secret"],
        wallet["vrf_public"],
    )


def key_fields(binary: str, command: str, *secret: str) -> dict[str, str]:
    result = subprocess.run(
        [binary, "--command", command, *secret], capture_output=True, text=True
    )
    if result.returncode:
        raise click.ClickException(f"Could not obtain the {command} key fields")
    fields = {}
    for line in result.stdout.splitlines():
        if line.lstrip().startswith('"'):
            name, value = line.split(":", 1)
            fields[json.loads(name.strip())] = json.loads(value.strip().rstrip(","))
    return fields


def generate_wallet(binary: str) -> Wallet:
    account = key_fields(binary, "account")
    vrf = key_fields(binary, "vrf")
    return (
        account["node_secret"],
        account["node_public"],
        account["node_address"],
        vrf["vrf_secret"],
        vrf["vrf_public"],
    )


if __name__ == "__main__":
    import argparse

    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("validators", type=int)
    parser.add_argument("senders", type=int)
    args = parser.parse_args()
    prepare(
        "rustaxad",
        args.root,
        args.validators,
        1,
        container=True,
        sender_count=args.senders,
    )
