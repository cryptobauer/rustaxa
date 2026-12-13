# PBFT block fuzz fixtures

These RLP files were generated from [the fixture generator](../../fixture-generator/src/main.rs).
The generator uses `rlp`, `k256`, and `tiny-keccak` directly. It does not call
the production PBFT decoders. From the repository root, regenerate the five
files in a new directory and compare them with the checked-in bytes.

```sh
(
    set -e
    out=$(mktemp -d)
    cargo run --locked --manifest-path tests/fuzz/fixture-generator/Cargo.toml -- "$out"
    for fixture in tests/fuzz/fixtures/pbft_block/*.rlp; do
        cmp "$fixture" "$out/$(basename "$fixture")"
    done
)
```

The eight-field block uses private key byte `0x09` repeated 32 times, period 7,
and timestamp 11. The nine-field block uses private key byte `0x07` repeated
32 times, period 42, timestamp 12345, and extra data `c2 01 02`. Both use
previous hash 10, pivot DAG hash 11, and two other hash fields 12 and 13,
encoded as 32-byte big-endian values. The generator signs the Keccak-256 hash
of the unsigned RLP list and appends the 65-byte recoverable signature.

`ten-fields.rlp` adds two empty fields to the eight-field block.
`trailing-byte.rlp` adds one RLP empty-data byte after that block.
`short-signature.rlp` has the eight-field layout with a 64-byte zero signature.
The [fixture tests](../../tests/pbft_fixtures.rs) check the decoded fields
and conversion results. Run them with `just fuzz-pbft-fixtures`.
