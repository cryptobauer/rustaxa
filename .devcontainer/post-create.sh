#!/bin/sh
set -eu

git config core.untrackedCache true
git config core.hooksPath .githooks
