#!/bin/sh
set -eu

git config core.untrackedCache true
ln -sf /build/compile_commands.json compile_commands.json
