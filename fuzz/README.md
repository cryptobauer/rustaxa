# PBFT parser fuzzing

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
