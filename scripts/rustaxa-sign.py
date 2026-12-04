#!/usr/bin/env python3

import json
from pathlib import Path

import click
from eth_account import Account
from eth_utils.curried import keccak


@click.group()
def cli() -> None:
    """Rustaxa signing utility"""
    pass


@cli.command()
@click.option("--key", default=None, help="Private key (optional)")
@click.option("--wallet", default=None, help="Wallet file path (optional)")
@click.argument("text", required=False)
def sign(key: str | None, wallet: str | None, text: str | None) -> None:
    """Sign text using private key or wallet"""

    if (key is None) == (wallet is None):
        click.echo("Error: Please specify either a key or a wallet path (not both)")
        return

    if key is not None and text is None:
        click.echo("Error: Please specify a text to be signed")
        return

    private_key = key
    if wallet is not None:
        try:
            contents = json.loads(Path(wallet).read_text())
        except FileNotFoundError:
            click.echo("Error: Wallet file not found")
            return
        except (OSError, ValueError):
            raise click.ClickException("Invalid or unreadable wallet file") from None
        if not isinstance(contents, dict):
            raise click.ClickException("Invalid wallet file")

        node_secret = contents.get("node_secret")
        if not isinstance(node_secret, str) or not node_secret:
            click.echo("Error: Private key not found in wallet file")
            return
        private_key = node_secret

        if text is None:
            address = contents.get("node_address")
            if not isinstance(address, str) or not address:
                click.echo("Error: Wallet address not found in wallet file")
                return
            text = address

    assert private_key is not None and text is not None
    try:
        account = Account.from_key(private_key)
        digest = keccak(hexstr=text)
    except (TypeError, ValueError):
        raise click.ClickException("Invalid private key or hexadecimal text") from None
    sign_hash = getattr(account, "unsafe_sign_hash", None)
    # The eth-account version used by the local network predates unsafe_sign_hash.
    signature = (
        Account._sign_hash(digest, account.key)
        if sign_hash is None
        else sign_hash(digest)
    )
    click.echo(signature.signature.hex())


if __name__ == "__main__":
    cli()
