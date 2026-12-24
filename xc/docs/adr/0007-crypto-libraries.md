# 0007 — Crypto libraries

Accepted 2026-12-23. Backlog: CR1.2, PQ2.4.

## Context

xc encrypts archives, signs manifests and hashes everything. It should use code that other people
review and maintain, not its own. Three sources cover the post-quantum algorithms: `aws-lc-rs`,
which wraps AWS-LC, `libcrux`, and the RustCrypto crates.

| | ML-KEM-768 | ML-DSA-65 | SLH-DSA | For | Against |
|---|---|---|---|---|---|
| `aws-lc-rs` 1.19 | yes | yes | no | AWS-LC has a FIPS 140-3 validated module; assembly written for constant time | C and assembly; a large build |
| `libcrux` | yes | yes | no | Parts of its ML-KEM are formally verified, its authors say | Not in the workspace; a second ML-KEM beside age's |
| RustCrypto | yes, `ml-kem` 0.3 | yes, `ml-dsa` | yes, `slh-dsa` 0.2 | Pure Rust; what `age` uses | The crates' own READMEs say that nobody has audited them |

## Decision

- **Encrypted archives use the `age` crate, whole.** xc calls no primitive itself: not ML-KEM, not
  X25519, not ChaCha20-Poly1305 and not scrypt. So the library for ML-KEM is the one `age` uses,
  RustCrypto's `ml-kem` through `hpke`. Swapping it for `aws-lc-rs` would mean writing age's
  recipient ourselves, and code of our own that only this project reads is a greater risk than a
  shared implementation without an audit.
- **ML-DSA uses `aws-lc-rs`**, which was in the workspace already.
- **SLH-DSA uses RustCrypto's `slh-dsa`.** The other two don't have it. It is optional, and never
  the only signature: Ed25519 and ML-DSA-65 are always there too, and all of them must verify.
- **Ed25519 uses `minisign`**, for a file that the stock tool verifies.
- **Hashes use `blake3` and `sha2`.**

`age`, `aws-lc-rs`, `minisign` and `slh-dsa` are pinned to exact versions in the root
`Cargo.toml`, and `Cargo.lock` fixes what they bring. `cargo deny` checks the advisories in CI.

## Consequences

- The post-quantum half of a hybrid key rests on unaudited code. The classical half, X25519, does
  not depend on it: an attacker has to break both. That is one reason why xc only offers hybrids.
- The kinds of recipient are one table in `xc-core/src/envelope.rs`. Another kind, or another
  library for one, changes that table. The CLI names no algorithm when it reads or writes.
- Known answers guard the choice. age's test vectors, with its hybrid ones, run with xc-core's
  tests, NIST's vectors check ML-DSA-65, and CI passes files both ways with Go age and `rage`.
- An outside review (CR1.5) is still needed before encryption loses its preview label.

## Alternatives considered

- **`aws-lc-rs` for every algorithm.** It has no SLH-DSA, and age's format would have to be
  written on top of it here.
- **`libcrux` for ML-KEM.** The same, and it would be one more dependency for one algorithm.
- **Running the `age` program.** It would have to be installed, and xc could not seek in an
  archive or keep its keys to itself.
