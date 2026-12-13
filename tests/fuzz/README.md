# Parser fuzzing

## PBFT blocks

Run `just fuzz-pbft-fixtures` for the fixed examples. Run `just fuzz-pbft` for
one local campaign. The campaign runs for 600 seconds with one worker, a
4096-byte input limit, and a 2048 MiB RSS limit. Set `PBFT_FUZZ_SECONDS` to a
positive number to change the run time.

Install `nightly-2026-11-28` and `cargo-fuzz 0.13.2` before a campaign. Keep
`cargo` and `cargo-fuzz` in `PATH`. The recipe keeps the nightly build outside
the stable `just check` command.

Each run gets a new directory under
`/home/devbox/artifacts/rustaxa-cleanup/pbft-fuzz-runs/`. Set
`PBFT_FUZZ_ARTIFACT_ROOT` to use another persistent directory. The recipe
copies the five fixed fixtures into a read-only seed corpus and a separate
working corpus. Set `PBFT_FUZZ_INPUT_CORPUS` to a prior run's `working`
directory to continue from its inputs. The recipe still copies that corpus
into a new run directory. It saves the revision, settings, input hashes,
fixture and build logs, campaign log, times, exit codes, and any crash input.
It also records the actual tool versions. A failed command leaves these files
in place for review.

The target passes each input to both public PBFT conversions. A decode error
is an accepted outcome. If both conversions succeed, their periods must
match. [Fixture construction](fixtures/pbft_block/README.md) describes the
known input bytes and their generator.

## Finalized DAG bundles

Run the deterministic seed checks first.

```sh
cargo test --manifest-path tests/fuzz/Cargo.toml --test finalized_dag_fixtures
```

The [C++ reference bundle](../../crates/rustaxa-types/src/codec/rlp/fixtures/dag_bundle_cpp/README.md)
reconstructs three standalone blocks in order. The other seeds are an outer
bundle with mismatched counts and a copy of the reference bundle with the
second block's first index changed from 1 to 3. The latter still reconstructs
the first and third blocks.

Run a campaign on demand with the same dated nightly and cargo-fuzz version as
the PBFT target. Run these commands from the repository root.

```sh
mkdir -p "$HOME/artifacts/rustaxa"
run=$(mktemp -d "$HOME/artifacts/rustaxa/dag-fuzz-XXXXXXXX")
mkdir "$run/seed" "$run/working" "$run/crashes"
cp crates/rustaxa-types/src/codec/rlp/fixtures/dag_bundle_cpp/bundle.rlp "$run/seed/reference.rlp"
cp tests/fuzz/fixtures/finalized_dag_bundle/*.rlp "$run/seed/"
sha256sum "$run"/seed/* > "$run/seed.sha256"
chmod 444 "$run"/seed/*
chmod 555 "$run/seed"
cp "$run"/seed/* "$run/working/"
cargo +nightly-2026-11-28 fuzz run --fuzz-dir tests/fuzz --target-dir "$run/target" \
    finalized_dag_bundle "$run/working" -- \
    -max_total_time=600 -max_len=4096 -rss_limit_mb=2048 -jobs=0 -workers=1 \
    "-artifact_prefix=$run/crashes/"
```

The target traverses lazy block results from each bounded input. Decode errors
are accepted. Every reconstructed block must pass standalone decoding.
