"""Check relay exit status with real local TCP listeners."""

import os
import signal
import socket
import subprocess
import sys
import time
from pathlib import Path

import pytest

RELAY = """
import asyncio
import sys
from pathlib import Path
from simulations.framework import compose_dashboard as app
app.STORAGE = Path(sys.argv[1])
app.POLL_SECONDS = 0.025
app.UPSTREAM_GRACE_SECONDS = 0.4
original = app.serve_relay
async def serve(stop, timeout, upstream, port, started_ns=None):
    await original(stop, timeout, int(sys.argv[2]), int(sys.argv[3]), started_ns)
app.serve_relay = serve
raise SystemExit(app.main(['relay']))
"""


def listener(port: int = 0) -> socket.socket:
    sock = socket.socket()
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind(("127.0.0.1", port))
    sock.listen()
    sock.settimeout(5)
    return sock


@pytest.mark.parametrize("stop", ["unexpected", "signal", "marker", "recover"])
def test_relay_process_distinguishes_upstream_loss(tmp_path: Path, stop: str) -> None:
    with listener() as unused:
        relay_port = unused.getsockname()[1]
    with listener() as upstream:
        port = upstream.getsockname()[1]
        with subprocess.Popen(
            [sys.executable, "-c", RELAY, str(tmp_path), str(port), str(relay_port)],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=os.environ | {"RUSTAXA_TIMEOUT": "4"},
        ) as relay:
            try:
                upstream.accept()[0].close()
                upstream.close()
                time.sleep(0.10)
                if stop == "recover":
                    with listener(port) as recovered:
                        recovered.accept()[0].close()
                        with pytest.raises(subprocess.TimeoutExpired):
                            relay.wait(timeout=0.5)
                        relay.send_signal(signal.SIGTERM)
                elif stop == "signal":
                    relay.send_signal(signal.SIGINT)
                elif stop == "marker":
                    (tmp_path / ".dashboard-stop").touch()
                _, stderr = relay.communicate(timeout=4)
                assert relay.returncode == (1 if stop == "unexpected" else 0), stderr
                if stop == "unexpected":
                    assert "Validator dashboard became unavailable" in stderr
                    assert not (tmp_path / ".dashboard-stop").exists()
                else:
                    assert not stderr
            finally:
                if relay.poll() is None:
                    relay.kill()
