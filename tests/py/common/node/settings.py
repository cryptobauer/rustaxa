"""Read node settings for the managed process and its RPC clients."""

import json
import tomllib
from pathlib import Path


def read_node_settings(path: Path) -> dict:
    with path.open("rb") as source:
        if path.suffix == ".toml":
            return tomllib.load(source)
        if path.suffix == ".json":
            return json.load(source)
    raise ValueError(f"Unknown node settings file format: {path}")
