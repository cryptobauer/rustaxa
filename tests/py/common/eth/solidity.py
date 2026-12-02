import hashlib
import json
import os
import platform
import shutil
import tempfile
from pathlib import Path
from urllib.request import urlopen

import solcx

from common.eth.w3 import ContractFactory


SOLC_VERSION = "0.6.12"


def _compiler_path() -> Path:
    """Return the pinned Linux x86-64 compiler for the Solidity RPC fixture."""
    if (platform.system(), platform.machine()) != ("Linux", "x86_64"):
        raise RuntimeError("The Solidity RPC fixture requires Linux x86-64 to run its pinned compiler")

    directory = Path(os.environ.get("SOLCX_BINARY_PATH", Path.home() / ".solcx"))
    directory.mkdir(parents=True, exist_ok=True)
    binary = directory / f"solc-v{SOLC_VERSION}"
    digest = "f6cb519b01dabc61cab4c184a3db11aa591d18151e362fcae850e42cffdfb09a"

    def verified(path: Path) -> bool:
        with path.open("rb") as source:
            return hashlib.file_digest(source, "sha256").hexdigest() == digest

    if binary.is_file() and os.access(binary, os.X_OK) and verified(binary):
        return binary
    url = f"https://github.com/ethereum/solidity/releases/download/v{SOLC_VERSION}/solc-static-linux"
    with tempfile.TemporaryDirectory(dir=directory) as staging:
        download = Path(staging) / binary.name
        with urlopen(url, timeout=60) as response, download.open("wb") as output:
            shutil.copyfileobj(response, output)
        if not verified(download):
            raise RuntimeError(f"Incorrect SHA-256 for solc {SOLC_VERSION}")
        download.chmod(0o755)
        download.replace(binary)
    return binary


def compile_single(src: str):
    solc_result = solcx.compile_standard({
        "language": "Solidity",
        "sources": {
            "arbitrary_string": {
                "content": src
            }
        },
        "settings":
            {
                "evmVersion": "byzantium",
                "outputSelection": {
                    "*": {
                        "*": [
                            "metadata",
                            "evm.bytecode",
                            "evm.bytecode.sourceMap"
                        ]
                    }
                }
            }
    }, solc_binary=_compiler_path())
    contract_bin = next(iter(solc_result["contracts"]["arbitrary_string"].values()))
    contract_metadata = json.loads(contract_bin["metadata"])
    return ContractFactory(bytecode=contract_bin["evm"]["bytecode"]["object"], abi=contract_metadata["output"]["abi"])
