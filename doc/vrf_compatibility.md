# Taraxa VRF compatibility and signer decisions

## Protocol compatibility

Taraxa PBFT and DAG sortition use the ECVRF-ED25519-SHA512-Elligator2 draft-03
behavior of the pinned C implementation. The backend replacement preserves that
protocol. Adopting RFC 9381 or changing accepted encodings requires a separate
consensus decision. Use the pinned C revision when checking a case beyond the
recorded vectors. [C oracle at a05d2152](https://github.com/cryptobauer/taraxa-vrf/tree/a05d2152a9e9273c696c2d6d8bc06fede0ea4c7b)

Taraxa owns the draft-03 layer over upstream Dalek and crypto-bigint. Other
draft-03 implementations matched the ordinary signing vectors but differed on
point decoding or response-scalar reduction. Dalek's public Montgomery lift and
the field arithmetic crate let Taraxa reproduce the legacy map without a fork.
The recorded PBFT comparison covered both values of the digest sign bit. The
legacy map masks that bit and fixes the Edwards x sign to zero.
[Implementation](../rust/crates/rustaxa-vdf/src/vrf/draft03.rs)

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
  [Public API](../rust/crates/rustaxa-vdf/src/vrf.rs)

The [saved compatibility tests](../rust/crates/rustaxa-vdf/tests/vrf_draft03.rs)
include signing vectors, legacy scalar aliases, point-encoding cases and
mixed-order key admission. The successful strict-verification cases use
prime-subgroup keys and gamma points.

## Secret hashing and release review

Keep the two secret SHA-512 operations in the fixed-length helper. Seed expansion
hashes 32 bytes. Nonce derivation hashes the 32-byte secret prefix followed by
the 32-byte encoded public point. Each fits in one padded SHA-512 block. The
general-purpose SHA-512 implementation in the reviewed dependency graph cleared
its owned context but left a separate padded-block copy. The fixed-length helper
puts the padding in its owned schedule and wipes the full 640-byte schedule and
64-byte working state after writing the digest. General-purpose SHA-512 serves
the public transcripts. [Fixed-length helper](../rust/crates/rustaxa-vdf/src/vrf/draft03/short_sha512.rs)

Keep the scoped x86-64 Linux register cleanup after the compression state stores.
Before that cleanup, the reviewed Rust build returned four complete working
words in caller-saved registers at the secret hash boundary. The pinned C build
returned one and retained other input-dependent register values. After cleanup,
the release comparison found zero complete working or digest words in the
measured general-purpose and XMM lanes at either Rust hash return. Both backends
retain dependency-owned scalar scratch, including the radix-16 recoding. The
release comparison covers the two hash functions on normal return. Caller key
storage, other targets, compiler spills, and the rest of the signer have
separate lifetimes and require separate evidence.

After a signer, build, compiler or target change, run the saved vectors and
inspect the linked release code for both hash modes. Check that every normal
return reaches the full wipe, that the loop covers all 80 schedule words, and
that the register cleanup survives code generation at the return to the signer.
Checking that zeroing instructions appear somewhere in the listing can pass even
when a branch skips the stores. The original audit used controls that bypassed
the state wipe, shortened the schedule loop, and skipped one store per iteration.
