# VRF compatibility and release checks

## Protocol compatibility

PBFT and DAG sortition require ECVRF-ED25519-SHA512-Elligator2 draft-03
behavior. Adopting RFC 9381 or changing accepted encodings requires a
separate consensus decision. Use the [pinned C implementation](https://github.com/cryptobauer/taraxa-vrf/tree/a05d2152a9e9273c696c2d6d8bc06fede0ea4c7b)
to check cases outside the saved vectors.

The [Rust implementation](../crates/rustaxa-vdf/src/vrf/draft03.rs) uses
Dalek and crypto-bigint to reproduce the legacy map. It masks the digest
sign bit and fixes the Edwards x sign to zero. Test both values of the
digest sign bit. Ordinary signing vectors alone can miss differences in
point decoding and scalar reduction.

Preserve these acceptance rules during refactors:

- Strict verification reduces the response scalar modulo the prime subgroup
  order. A canonical-scalar check would reject proofs the C verifier accepts.
- Point decoding checks the y-coordinate range separately from the historical sign
  bit behavior when x is zero. Key admission rejects small-order points and can
  admit points with a torsion component. Subtract points after multiplication.
  Reducing a negative challenge modulo the subgroup order before multiplying a
  mixed-order point can change the result.
- Proof-to-hash checks gamma and ignores the challenge and response. Wallet
  validation derives the key from the seed and checks the stored public suffix.
  The raw proof API uses the stored suffix for compatibility.
  [Public API](../crates/rustaxa-vdf/src/vrf.rs)

The [saved compatibility tests](../crates/rustaxa-vdf/tests/vrf-draft03.rs)
include signing vectors, legacy scalar aliases, point-encoding cases and
mixed-order key admission. The successful strict-verification cases use
prime-subgroup keys and gamma points.

## Release checks

Run the [draft-03 vectors](BUILDING.md#development-checks) after changes to
the signer, build, compiler or target. Inspect both secret hash paths in the
linked release binary.

- Keep seed expansion (32 bytes) and nonce derivation (a 32-byte secret
  prefix and a 32-byte encoded public point) in the [fixed-length SHA-512
  helper](../crates/rustaxa-vdf/src/vrf/draft03/short_sha512.rs). Padding in
  the schedule avoids a separate copy of the secret input. Public transcripts
  use general-purpose SHA-512.
- Follow every normal return. Verify that the wipe covers all 80 schedule
  words and all eight working words. Check for skipped stores and branches
  that bypass the wipe.
- On x86-64 Linux, verify that register cleanup follows the compression
  state stores and survives compilation. Inspect the return to the signer
  for both hash modes.

The previous x86-64 Linux comparison found no complete working or digest
words in the measured general-purpose and XMM registers after cleanup.
That observation covers only the two normal hash returns in the tested
build. Caller key storage, dependency-owned scalar scratch, compiler spills,
other targets and the rest of the signer require separate evidence.
