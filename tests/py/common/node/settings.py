"""Read node settings for the managed process and its RPC clients."""

import tomllib
from pathlib import Path


def read_node_settings(path: Path) -> dict:
    with path.open("rb") as source:
        return tomllib.load(source)
