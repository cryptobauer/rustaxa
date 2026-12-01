#!/usr/bin/env python3
"""Check release service endpoints, Light activation, network overrides and logging on a qualified store."""

import argparse
from contextlib import contextmanager
import http.client
import json
import os
from pathlib import Path
import re
import signal
import socket
import subprocess
import sys
import time

from node_configuration_restart import (
    HEIGHT, PORTS, configure_namespace, copy_seed, digest, dump, load, observe, redact, rpc, run_case, wait_for_rpc,
)

MIN_HISTORY = (365 * 24 * 60 * 60 * 1000 // (2 * 500 + 400)) // 365
BOOT_ID = ("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
           "483ada7726a3c4655da4fbfc0e1108a8fd17b448a68554199c47d08ffb10d4b8")


def arguments(args, overrides):
    return ["--config", f"config.{args.format}", "--wallet", "wallet.json", "--genesis", "genesis.json",
            "--data-dir", "data", *overrides]


@contextmanager
def daemon(args, node, name, secrets, overrides=()):
    command = [str(args.daemon), *arguments(args, overrides)]
    path = node / f"{name}.stdout"
    with path.open("wb") as output:
        proc = subprocess.Popen(command, cwd=node, stdout=output, stderr=subprocess.STDOUT)
        try:
            deadline = time.monotonic() + 30
            while b"Taraxa node started" not in path.read_bytes():
                if proc.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError(f"{name} did not start")
                time.sleep(0.1)
            yield proc
            if proc.poll() is not None:
                raise RuntimeError(f"{name} exited while serving requests")
        finally:
            proc.terminate()
            try:
                status = proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                raise
            finally:
                (args.out / f"{name}.log").write_text(redact(path.read_bytes(), secrets))
                dump(args.out / f"{name}-command.json", {"command": command, "exit": proc.returncode})
            if status not in ((0,) if args.cargo_validator else (0, -signal.SIGTERM)):
                raise RuntimeError(f"{name} exited with {status}")


def check_socket(port, enabled):
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=1):
            if not enabled:
                raise RuntimeError(f"Unexpected listener on {port}")
    except ConnectionRefusedError:
        if enabled:
            raise RuntimeError(f"Missing listener on {port}") from None


def response(port, method, path, body=None, headers=None):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
    try:
        connection.request(method, path, body=body, headers=headers or {})
        reply = connection.getresponse()
        return reply.status, reply.read()
    finally:
        connection.close()


def services(proc, enabled, p2p=10002):
    for name, port in PORTS.items():
        check_socket(port, name in enabled and (name != "p2p" or p2p == port))
    if p2p != PORTS["p2p"]:
        check_socket(p2p, True)
    result = {"listeners": {name: p2p if name == "p2p" else PORTS[name] for name in sorted(enabled)}}
    if "http" in enabled:
        result["rpc"] = observe(wait_for_rpc(proc))
    if "ws" in enabled:
        status, _ = response(PORTS["ws"], "GET", "/", headers={
            "Connection": "Upgrade", "Upgrade": "websocket", "Sec-WebSocket-Version": "13",
            "Sec-WebSocket-Key": "dGhlIHNhbXBsZSBub25jZQ==",
        })
        if status != 101:
            raise RuntimeError(f"RPC WebSocket upgrade returned {status}")
    if "graphql" in enabled:
        status, body = response(PORTS["graphql"], "POST", "/", json.dumps({"query": "{ __typename }"}),
                                {"Content-Type": "application/json"})
        if status != 200 or not json.loads(body)["data"]["__typename"]:
            raise RuntimeError("GraphQL did not serve its query root")
    if "metrics" in enabled:
        deadline = time.monotonic() + 6
        while True:
            status, body = response(PORTS["metrics"], "GET", "/metrics")
            if status == 200 and b"network_peers_count" in body:
                break
            if time.monotonic() >= deadline:
                raise RuntimeError("Prometheus did not serve the network peer gauge")
            time.sleep(0.1)
    return result


def light_state(args, node, name, secrets, overrides, history):
    command = [str(args.fixture), "--describe-services", *arguments(args, overrides)]
    completed = subprocess.run(command, cwd=node, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=30)
    diagnostic = redact(completed.stdout, secrets)
    (args.out / f"{name}-light.log").write_text(diagnostic)
    dump(args.out / f"{name}-light-command.json", {"command": command, "exit": completed.returncode})
    completed.check_returncode()
    state, = [json.loads(line) for line in diagnostic.splitlines() if line.startswith("{")]
    if (state["light"], state["history"]) != (history > 0, history):
        raise RuntimeError(f"Wrong post-init Light state for {name}: {state}")
    if args.format == "json" and (state["bootstrap_light"], state["gas_pricer_light"], state["bootstrap_history"]) != (
        False, False, 0
    ):
        raise RuntimeError(f"Wrong reference bootstrap state for {name}")
    return state


def optional_endpoints(path):
    if path.suffix == ".json":
        config = load(path)
        network = config["network"]
        del network["rpc"]["ws_port"], network["graphql"], network["prometheus"]
        dump(path, config)
    else:
        text = path.read_text().replace("ws_port = 8777\n", "")
        for table in ("graphql", "prometheus"):
            text, count = re.subn(rf"\[network\.{table}\]\n[^\[]+", "", text)
            if count != 1:
                raise RuntimeError(f"Missing fixture table {table}")
        path.write_text(text)


def change_logging(path, original):
    new_name = "reloaded_%5N.log"
    if path.suffix == ".json":
        config = json.loads(original)
        profile = config["logging"]["configurations"][0]
        profile["channels"] = [{"name": "HTTP", "verbosity": "DEBUG"}]
        next(output for output in profile["outputs"] if output["type"] == "file")["file_name"] = new_name
        content = json.dumps(config, indent=2)
    else:
        content = original.replace('name = "SUMMARY"\nverbosity = "INFO"', 'name = "HTTP"\nverbosity = "DEBUG"')
        content = content.replace("Taraxa_N1_%m%d%Y_%H%M%S_%5N.log", new_name)
    temp = path.with_suffix(".new")
    temp.write_text(content)
    temp.replace(path)


def log_contains(node, pattern, message):
    return any(message in path.read_bytes() for path in (node / "data/logs").glob(pattern))


def debug_record(node, timeout, pattern="reloaded_*.log"):
    marker = b"node-service-reload"
    deadline = time.monotonic() + timeout
    while True:
        response(PORTS["http"], "POST", "/", json.dumps({
            "jsonrpc": "2.0", "id": marker.decode(), "method": "eth_blockNumber", "params": [],
        }), {"Content-Type": "application/json"})
        if log_contains(node, pattern, marker):
            return True
        if time.monotonic() >= deadline:
            return False
        time.sleep(0.2)


def invalid_reload(node, config):
    config.write_text("[logging\n")
    deadline = time.monotonic() + 10
    while b"Logging reload failed" not in (node / "logging.stdout").read_bytes():
        if time.monotonic() >= deadline:
            raise RuntimeError("The daemon did not report the invalid logging update")
        time.sleep(0.1)
    if rpc("eth_blockNumber") != HEIGHT:
        raise RuntimeError("The RPC service did not survive the invalid update")
    record = b"HttpConnection connection read fail"
    pattern = "Taraxa_N1_*.log"

    def count_errors():
        return sum(path.read_bytes().count(record) for path in (node / "data/logs").glob(pattern))

    before = count_errors()
    check_socket(PORTS["http"], True)
    deadline = time.monotonic() + 3
    while count_errors() == before:
        if time.monotonic() >= deadline:
            raise RuntimeError("The previous sink did not receive the HTTP error after the invalid update")
        time.sleep(0.1)


def check(args):
    def prepare(name):
        node = args.work / name
        return node, copy_seed(args.seed, node, args.format)

    results = {}
    all_services = set(PORTS)
    cases = [
        ("default", [], 0, all_services),
        ("switch", ["--light"], MIN_HISTORY, all_services),
        ("named", ["--plugins", "RPC", "light"], MIN_HISTORY, all_services),
        ("light-only", ["--plugins", "light"], MIN_HISTORY, {"p2p", "metrics"}),
        ("history", ["--light", "--light.history", "12345678"], 12345678, all_services),
    ]
    if args.cargo_validator:
        check_unsupported_light(args, prepare)
        cases = [
            ("default", [], 0, all_services),
            ("metrics-only", [], 0, {"p2p", "metrics"}),
        ]
    for name, options, history, enabled in cases:
        node, secrets = prepare(name)
        if name == "metrics-only":
            config = node / "config.toml"
            text = re.sub(r"(?m)^\[network\.(rpc|graphql)\]\n[^\[]+", "", config.read_text())
            config.write_text(text)
        if name == "history" and args.format == "json":
            run_case(args, node, name, secrets, overrides=options, reject="bad_any_cast")
            results[name] = {"rejected": "bad_any_cast"}
            continue
        with daemon(args, node, name, secrets, options) as proc:
            results[name] = services(proc, enabled)
        if not args.cargo_validator:
            results[name]["state"] = light_state(args, node, name, secrets, options, history)

    if args.format == "toml" and not args.cargo_validator:
        node, secrets = prepare("short-history")
        run_case(args, node, "short-history", secrets, overrides=["--light", "--light.history", str(MIN_HISTORY - 1)],
                 reject=f"light.history must be at least {MIN_HISTORY}")
        results["short-history"] = {"minimum": MIN_HISTORY}

    node, secrets = prepare("rpc-options")
    with daemon(args, node, "rpc-options", secrets, ["--rpc.enable-test-rpc", "--rpc.debug", "--rpc.threads", "3"]):
        results["rpc-options"] = {
            "test": rpc("get_peer_count"), "debug": rpc("debug_getPreviousBlockCertVotes", "0x4"),
        }
    if results["rpc-options"]["test"] != {"value": 0}:
        raise RuntimeError("Test RPC did not report the isolated peer count")

    node, secrets = prepare("optional")
    optional_endpoints(node / f"config.{args.format}")
    with daemon(args, node, "optional", secrets) as proc:
        results["optional"] = services(proc, {"http", "p2p"})

    node, secrets = prepare("network")
    options = ["--port", "10012", "--boot-nodes", f"127.0.0.1:10022/{BOOT_ID}", "--log-channels-append", "NETWORK:INFO"]
    config = node / f"config.{args.format}"
    original = digest(config)
    with daemon(args, node, "network", secrets, options) as proc:
        results["network"] = services(proc, all_services, p2p=10012)
    if "Adding boot node:127.0.0.1:10022" not in (args.out / "network.log").read_text():
        raise RuntimeError("Network did not report the selected boot node")
    if args.format == "toml" and original != digest(config):
        raise RuntimeError("The CLI overrides changed the TOML")
    with daemon(args, node, "network-restart", secrets) as proc:
        results["network-restart"] = services(proc, all_services)
        check_socket(10012, False)

    node, secrets = prepare("logging")
    with daemon(args, node, "logging", secrets) as proc:
        wait_for_rpc(proc)
        if not log_contains(node, "Taraxa_N1_*.log", b"Taraxa HttpServer started"):
            raise RuntimeError("The initial file sink did not receive the HTTP startup record")
        if debug_record(node, 0.5, "Taraxa_N1_*.log"):
            raise RuntimeError("The initial HTTP channel emitted a DEBUG record")
        config = node / f"config.{args.format}"
        original = config.read_text()
        if args.format == "toml":
            invalid_reload(node, config)
        change_logging(config, original)
        reloaded = debug_record(node, 10)
        if args.format == "toml" and not reloaded:
            raise RuntimeError("The changed channel did not write a DEBUG request to the new sink")
    # Use a fresh request marker after restart. Rotated files can contain the earlier request.
    for path in (node / "data/logs").glob("reloaded_*.log"):
        path.rename(path.with_suffix(".previous"))
    with daemon(args, node, "logging-restart", secrets) as proc:
        results["logging-restart"] = services(proc, all_services)
        if not debug_record(node, 3):
            raise RuntimeError("The restarted node did not use the changed channel and sink")
    results["logging"] = {"live_reload": reloaded, "restart_reload": True}
    if args.format == "toml":
        results["logging"]["retained_sink_after_invalid_update"] = True
    return results


def check_unsupported_light(args, prepare):
    for name, options, config_light in (
        ("light-flag", ["--light"], False),
        ("light-plugin", ["--plugins", "light"], False),
        ("light-tuning", ["--light", "--light.history", "12345678",
                          "--light.no_state_db_pruning", "--light.no_live_cleanup"], False),
        ("light-config", [], True),
    ):
        node, secrets = prepare(name)
        if config_light:
            config = node / "config.toml"
            config.write_text("is_light_node = true\n" + config.read_text())
        stores = node / "data/db"
        before = {path.relative_to(stores): digest(path) for path in stores.rglob("*") if path.is_file()}
        report = run_case(args, node, name, secrets, overrides=options,
                          reject="Local Light mode is not supported")
        after = {path.relative_to(stores): digest(path) for path in stores.rglob("*") if path.is_file()}
        if before != after or report["changed_inputs"]:
            raise RuntimeError(f"{name} changed operator inputs or stored history")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("daemon", "seed", "work", "out"):
        parser.add_argument(f"--{name}", required=True, type=lambda value: Path(value).resolve())
    parser.add_argument("--fixture", type=lambda value: Path(value).resolve())
    parser.add_argument("--format", required=True, choices=("json", "toml"))
    parser.add_argument("--cargo-validator", action="store_true")
    parser.add_argument("--reference", type=Path)
    parser.add_argument("--isolated", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    args.chain_selector = None
    if args.cargo_validator and args.format != "toml":
        parser.error("--cargo-validator requires TOML")
    if not args.cargo_validator and args.fixture is None:
        parser.error("--fixture is required for the legacy daemon")
    if not args.isolated:
        os.execvp("unshare", ["unshare", "--user", "--map-root-user", "--net", "--mount", "--fork",
                            sys.executable, str(Path(__file__).resolve()), *sys.argv[1:], "--isolated"])
    os.umask(0o077)
    for left, right in ((args.work, args.out), (args.work, args.seed), (args.seed, args.out)):
        if left.is_relative_to(right) or right.is_relative_to(left):
            raise RuntimeError("Use separate seed, evidence and work directories")
    args.out.mkdir(parents=True)
    args.work.mkdir(parents=True)
    configure_namespace(args.work)
    cases = check(args)
    if args.reference:
        baseline = load(args.reference)["cases"]
        if cases["rpc-options"] != baseline["rpc-options"]:
            raise RuntimeError("The enabled RPC modules differ from the reference")
        for name in ("default", "switch", "named", "light-only", "optional", "network", "network-restart",
                     "logging-restart"):
            if args.cargo_validator and name in {"switch", "named", "light-only"}:
                continue
            for key in ("rpc", "listeners"):
                if cases[name].get(key) != baseline[name].get(key):
                    raise RuntimeError(f"{name} differs from the reference for {key}")
    dump(args.out / "manifest.json", {"cases": cases, "daemon_sha256": digest(args.daemon),
                                      "fixture_sha256": digest(args.fixture) if args.fixture else None})
    print(f"Verified release services. Evidence saved in {args.out}.")


if __name__ == "__main__":
    main()
