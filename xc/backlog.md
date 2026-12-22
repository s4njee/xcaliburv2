# xc backlog

This is the list of open work for `xc` (the archiver), `xct` (the GNU tar port) and `xc-core` (the engine under both). Consolidated 2026-12-15 from the [engine backlog](../docs/legacy/xc/backlog.md), the [features backlog](../docs/legacy/xc/backlog-features.md), the [usability backlog](../docs/legacy/xc/backlog-usability.md), the [daily driver backlog](../docs/legacy/xc/backlog-xc.md) and [what xs-rs needs](../docs/legacy/xc/backlog-xs.md). Those files keep the reasoning and the progress logs. Update this file, not those.

Two plans stay where they are, and their open stories are listed here too: [plan.md](plan.md) (the original plan, with xct's epic) and [plan-library.md](plan-library.md) (the library for xxbackup).

## How to read it

- **ID** is the story's original ID. Two or more IDs in one row are the same work from different sources. `XC-N` stories are new; the finished `XC-1` to `XC-6` are from plan.md.
- **P** is P0 (needed first), P1 or P2. All sources use the same scale. The daily driver backlog (DD, PQ, MF, CR) gives phases instead, so its rows show `—` and name the phase under Detail. xct's stories have neither.
- **Size** is S (days), M (one to two weeks) or L (several weeks).
- **Status** is `open`, `partial` (with what is left) or `new`. It was checked on 2026-12-15 by reading the code, tests and CI files, including uncommitted work. Nothing was built or tested. A few rows say they were tried with a build from 13 December.
- A story counts as done when its "Done when" is met, or when all that is left has its own row (often INT-1).

## Next

The daily driver backlog is the newest, so its phases lead. Phase 1 (manifests) and most of phase 5 (signatures) have shipped. Small things that are wrong today, and P0 safety work that its phases leave out, are moved up.

1. **XC-N2**, the stale evidence test. Done 2026-12-15.
2. **EXT-4, TRUST-2, DD6.3**, limits against archive bombs. Done 2026-12-15.
3. **SEL-3, XS-2 and SCR-1**, stored paths, file mode and exit codes. They are small and wrong today. They also change behaviour, so do them before a first release. Done 2026-12-22.
4. **MF1.2 and MF2.2**, the manifest's cost. This is the last open gate of phase 1 besides CR1.1, and it needs a decision on the target first.
5. **CR1.1 and CR1.2**, the threat model and the library choice. CR1.1 done 2026-12-15 ([docs/encryption.md](docs/encryption.md)). CR1.2 is left, and using the `age` crate settles ML-KEM for archives.
6. **PQ1.1 to PQ1.4, PQ1.6 and CR1.3's age vectors**, the encrypted envelope (phase 2). Done 2026-12-15 as a preview, except the age vectors and Go age in CI. Non-tar formats inside age are PQ4.4.
7. **PQ5.1, PQ5.4 and ENC-3**, proof that names, keys and passwords don't leak (phase 2).
8. **PQ2, PQ3.1 to PQ3.3, PQ3.5 and CR1.4**, post-quantum keys by default (phase 3). It is now easier: the pinned `age` crate has the recipient.
9. **XC-N3 and SEC-1**, the lost CI checks and nightly fuzzing. Every reader takes untrusted input, and only the manifest has a fuzz target.
10. **PLT-2 and PKG-1**, static builds and releases. The daily driver puts them in phase 6, but the engine backlog calls the first P0 and the usability backlog the second. Today an install needs Rust, a C toolchain and libarchive's headers.

After that, phase 4 (PQ4, DD2.1, CRT-3) and the rest of phase 6 follow. For a graphical app, the engine backlog's gate is API-6, CRT-1, EXT-2, EXT-3, PLT-1 and INT-1. For xxbackup, start with LIB-8 and LIB-1.

## Open work

### Encrypted archives

Aim: `.tar.zst.age` archives that stock `age` 1.3 opens, post-quantum by default, and as fast and seekable as plain ones. Nothing here exists yet. The only age code today protects signing keys.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| PQ1.1 | Write an encrypted archive when the name ends in `.age`. | `.age` wraps every supported suffix; `--encrypt` with `--format` does the same for stdout; Go age 1.3 piped to `tar` restores it in CI. | — | — | partial, 2026-12-15: a name ending in `.age` wraps every tar suffix, and `--encrypt age` with `--format` does the same for stdout. Go age 1.4 decrypts the output, piped to `tar`, in `tests/age.rs`. Left: other formats inside age (PQ4.4), and running Go age in CI (CR1.4) | [daily driver PQ1.1](../docs/legacy/xc/backlog-xc.md#pq1--encrypted-archives-that-stock-age-opens), phase 2 |
| PQ1.2, LIB-19 | Open an age file whatever its name, and ask for the key. | `list`, `info`, `cat`, `extract` and `test` work; `info` shows the recipient types without the key; a wrong key is `WrongPassword`, never "corrupt"; xxbackup's encrypted parts can be read. | P2 | M | partial, 2026-12-15: `list`, `info`, `cat`, `view`, `extract` and `test` read age files with `--identity`, a passphrase file or the terminal; `info` names the recipient types without a key; a wrong key or passphrase is `WrongPassword`. Left: xxbackup's parts (LIB-19), keys for engine jobs such as xxtract (API-6), and extracting non-tar archives inside age | [daily driver PQ1.2](../docs/legacy/xc/backlog-xc.md#pq1--encrypted-archives-that-stock-age-opens), phase 2 · [library plan LIB-19](plan-library.md#lib-19--read-age-encrypted-parts-in-the-xc-cli--p2--m) · P and size are LIB-19's. LIB-19 planned reading only. |
| PQ1.3 | Encrypt with a passphrase alone. | age's scrypt recipient, alone in the file; the passphrase comes from the terminal, a file or a descriptor; the work factor can be raised; Go age opens it. | — | — | done 2026-12-15: asked twice on the terminal, or from `--password-file` or `--password-fd`; `--work-factor` sets the cost; Go age 1.4 opens it and xc opens Go age's, both on a terminal in `tests/age.rs` | [daily driver PQ1.3](../docs/legacy/xc/backlog-xc.md#pq1--encrypted-archives-that-stock-age-opens), phase 2 |
| PQ1.4 | Encrypt to several recipients. | `-r` repeats and `-R FILE` reads age's format; each recipient decrypts alone; post-quantum and classical recipients never share a file. | — | — | done 2026-12-15: `-r` repeats and `-R FILE` reads age's format; each of two identities opens the archive alone; a mix of post-quantum and X25519 is refused with the reason, before any warning | [daily driver PQ1.4](../docs/legacy/xc/backlog-xc.md#pq1--encrypted-archives-that-stock-age-opens), phase 2 |
| PQ1.5 | Write ASCII armour for mail and paste. | `--armor` output opens with `age -d`; refused above 16 MiB with a hint. | — | — | open | [daily driver PQ1.5](../docs/legacy/xc/backlog-xc.md#pq1--encrypted-archives-that-stock-age-opens), phase 2 |
| PQ1.6 | Never leave plaintext on disk. | Staging holds only ciphertext; the index cache stores no names or sizes; a test scans `TMPDIR` and the cache after each encrypted command. | — | — | done 2026-12-15: the staged file gets only ciphertext; an encrypted archive's index is never cached; a pipe is spooled as ciphertext. `tests/age.rs` scans `TMPDIR`, the cache and the folder for a marker after `create`, `list`, `info`, `cat`, `test` and a piped `list` | [daily driver PQ1.6](../docs/legacy/xc/backlog-xc.md#pq1--encrypted-archives-that-stock-age-opens), phase 2 |
| PQ2.1 | Read and write age's hybrid ML-KEM-768 + X25519 recipient in Rust. | Files pass both ways with Go age 1.3 at many sizes; the specification's test vectors pass. | — | — | open | [daily driver PQ2.1](../docs/legacy/xc/backlog-xc.md#pq2--post-quantum-by-default), phase 3 · The pinned `age` 0.13.0 (`Cargo.toml:163`) already has this recipient as `age::pq` (released 2026-12-01, after the story was written). The story is now mostly wiring and tests. |
| PQ2.2 | Make post-quantum keys by default. | `xc key new` makes a hybrid identity; `--classic` makes X25519 and warns about the risk. | — | — | open | [daily driver PQ2.2](../docs/legacy/xc/backlog-xc.md#pq2--post-quantum-by-default), phase 3 |
| PQ2.3 | Make classical recipients a deliberate choice. | One warning per command, silenced by `--classic-ok`; `[encrypt] require-pq = true` refuses; mixing is refused with the reason. | — | — | partial, 2026-12-15: X25519 recipients warn on each `create`, and a mix is refused with the reason. Left: `--classic-ok` and `require-pq` | [daily driver PQ2.3](../docs/legacy/xc/backlog-xc.md#pq2--post-quantum-by-default), phase 3 |
| PQ2.4 | Keep recipient types behind one trait. | Swapping the ML-KEM library or adding a recipient type touches one module; the CLI hard-codes no algorithm. | — | — | open | [daily driver PQ2.4](../docs/legacy/xc/backlog-xc.md#pq2--post-quantum-by-default), phase 3 |
| PQ4.1 | Seek inside an encrypted archive. | `xc cat` of one member of a 10 GiB `.tar.zst.age` takes under 1 s and reads under 1% of the file; every chunk read is authenticated. | — | — | open | [daily driver PQ4.1](../docs/legacy/xc/backlog-xc.md#pq4--encryption-keeps-xcs-speed-and-seeking), phase 4 |
| PQ4.2 | Encrypt on several threads. | Under 5% added wall time at 1 GB/s on 8 cores; output identical to one thread with the same file key. | — | — | open | [daily driver PQ4.2](../docs/legacy/xc/backlog-xc.md#pq4--encryption-keeps-xcs-speed-and-seeking), phase 4 |
| PQ4.3 | Encrypt and decrypt streams. | `create - --encrypt` and `extract -` work through pipes and SSH with bounded memory. | — | — | open | [daily driver PQ4.3](../docs/legacy/xc/backlog-xc.md#pq4--encryption-keeps-xcs-speed-and-seeking), phase 4 |
| PQ4.4 | Wrap every format. | Listing a 1 GiB `.zip.age` reads under 1% of it; extraction works for every format xc writes. | — | — | open | [daily driver PQ4.4](../docs/legacy/xc/backlog-xc.md#pq4--encryption-keeps-xcs-speed-and-seeking), phase 4 |
| PQ5.1 | Keep names, sizes and times out of the clear. | A test finds none of them outside the age header. | — | — | open | [daily driver PQ5.1](../docs/legacy/xc/backlog-xc.md#pq5--leak-as-little-as-possible), phase 2 |
| PQ5.2 | Pad the size. | `--pad`, on by default for `.age`, uses buckets at most 19% larger; stock `tar` still reads the archive; `--no-pad` turns it off. | — | — | open | [daily driver PQ5.2](../docs/legacy/xc/backlog-xc.md#pq5--leak-as-little-as-possible), phase 4 |
| PQ5.3 | Never cache an index of an encrypted archive. | The index lives in memory for the command or the worker session only. | — | — | done 2026-12-15 with PQ1.6: `ArchiveIndex::build` skips the cache for age files, so the index lives in memory for one command | [daily driver PQ5.3](../docs/legacy/xc/backlog-xc.md#pq5--leak-as-little-as-possible), phase 4 |
| PQ5.4 | Keep secrets out of swap and core files. | File keys and identities are zeroized and `mlock`ed where possible; core dumps are off while a key is held; the ENC-3 leak test covers them. | — | — | open | [daily driver PQ5.4](../docs/legacy/xc/backlog-xc.md#pq5--leak-as-little-as-possible), phase 2 · No `mlock` or `prctl` in the code today. |
| PQ7.1 | Let xxbackup write post-quantum parts through xc-core. | The envelope and the recipient are a `Filter`, read and write; a fixture repository restores with Go age 1.3. | — | — | open | [daily driver PQ7.1](../docs/legacy/xc/backlog-xc.md#pq7--archives-inside-the-suite), phase 7 · Serves SEC-1 in [xxbackup's plan](../apps/xxbackup/plan.md). |
| PQ7.2 | Give xs-rs an encrypted archive stream. | xs-rs can copy to an untrusted host with post-quantum encryption end to end. | — | — | open | [daily driver PQ7.2](../docs/legacy/xc/backlog-xc.md#pq7--archives-inside-the-suite), phase 7 · Needs FEAT-F21 in the [xs backlog](../xs/backlog.md). |

### Keys and rekeying

Aim: keys a person can name, protect, back up and replace. `xc key` already does this for signing keys (MF4.2), so most of the storage, protection, keyring and paper code can be reused. Every `xc key` command that makes or changes a key requires `--sign` today.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| PQ3.1 | Make, list and show encryption keys. | One 0600 file each in age's format; a short fingerprint wherever a key is named; `--json`. | — | — | partial: done for signing keys. Encryption identities are left | [daily driver PQ3.1](../docs/legacy/xc/backlog-xc.md#pq3--keys-a-person-can-live-with), phase 3 |
| PQ3.2 | Protect an identity with a passphrase. | `--protect` uses age scrypt; Go age can still use the file. | — | — | partial: done for signing keys, both ways with Go age 1.3.1. Encryption identities are left | [daily driver PQ3.2](../docs/legacy/xc/backlog-xc.md#pq3--keys-a-person-can-live-with), phase 3 |
| PQ3.3 | Name recipients instead of pasting them. | `xc key add-recipient`; a name can be a list; defaults in `xc.toml`; a per-folder `.xc-recipients` file. | — | — | open | [daily driver PQ3.3](../docs/legacy/xc/backlog-xc.md#pq3--keys-a-person-can-live-with), phase 3 · `xc key trust` names signers, not recipients. |
| PQ3.4 | Unlock keys from the system keyring. | xc reads the passphrase without a prompt while the session is unlocked; headless runs fall back to the prompt or `--identity-fd`. | — | — | partial: done for signing keys, tested on Linux. Encryption identities are left; macOS and Windows were never run | [daily driver PQ3.4](../docs/legacy/xc/backlog-xc.md#pq3--keys-a-person-can-live-with), phase 6 |
| PQ3.5 | Refuse weak passphrases. | Under about 80 bits is refused without `--weak-ok`; `xc key passphrase` suggests six diceware words. | — | — | open | [daily driver PQ3.5](../docs/legacy/xc/backlog-xc.md#pq3--keys-a-person-can-live-with), phase 3 · Also for ZIP and 7z passwords (PQ8.3). |
| PQ3.6 | Back up a key on paper. | Text with a checksum per line, a QR code when it fits, and recovery instructions; `xc key import --paper` reads it back. | — | — | partial: done for signing keys. Encryption identities are left | [daily driver PQ3.6](../docs/legacy/xc/backlog-xc.md#pq3--keys-a-person-can-live-with), phase 6 |
| PQ3.7 | Support hardware keys, and say what they protect. | age plugins protect the identity at rest; a plugin recipient on an archive needs `--classic-ok`; docs/encryption.md explains why. | — | — | open | [daily driver PQ3.7](../docs/legacy/xc/backlog-xc.md#pq3--keys-a-person-can-live-with), phase 6 |
| PQ6.1 | Add or remove recipients without re-encrypting. | Only the header changes; a 100 GiB archive takes under a second, plus one copy where the filesystem has no reflinks. | — | — | open | [daily driver PQ6.1](../docs/legacy/xc/backlog-xc.md#pq6--rekey-and-migrate), phase 7 |
| PQ6.2 | Move a classical archive to post-quantum recipients. | `--fresh-key` re-encrypts and is the default; `--header-only` is the fast option; the output says which was done. | — | — | open | [daily driver PQ6.2](../docs/legacy/xc/backlog-xc.md#pq6--rekey-and-migrate), phase 7 |
| PQ6.3 | Convert password ZIPs and 7z archives to age. | `xc convert secret.zip secret.tar.zst.age -r me` writes no plaintext to disk. | — | — | open | [daily driver PQ6.3](../docs/legacy/xc/backlog-xc.md#pq6--rekey-and-migrate), phase 7 |
| PQ6.4 | Rekey a whole folder. | `--recursive` reports each archive and stops at the first failure unless `--keep-going`. | — | — | open | [daily driver PQ6.4](../docs/legacy/xc/backlog-xc.md#pq6--rekey-and-migrate), phase 7 |

### ZIP and 7z passwords

Aim: finish password support for the formats other people send.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| ENC-1, PQ8.1 | Read encrypted 7z and RAR archives, not only ZIP. | Fixtures from 7-Zip, Info-ZIP, WinZip and Explorer open with the right password, give `WrongPassword` with a bad one, and leave no plaintext after a failure. | P0 | L | partial: the CLI reads AES and ZipCrypto ZIPs through libarchive. Left: 7z with encrypted headers, RAR5 if a licensed path exists, fixtures from the named tools, and passwords for engine jobs (API-6) | [engine ENC-1](../docs/legacy/xc/backlog.md#enc-1--read-encrypted-archives--p0--l) · [daily driver PQ8.1](../docs/legacy/xc/backlog-xc.md#pq8--zip-and-7z-passwords-done-right), phase 7 |
| ENC-2, PQ8.1 | Write encrypted 7z archives. | 7-Zip, Info-ZIP and WinZip read the output; 7z can hide its headers; ZipCrypto is never written. | P1 | L | partial: `xc create --encrypt aes` writes AES ZIPs. 7z is refused ("encryption is available for ZIP creation"), and other tools were not checked. xc also writes ZipCrypto, with a warning | [engine ENC-2](../docs/legacy/xc/backlog.md#enc-2--create-encrypted-archives--p1--l) · See Decisions for ZipCrypto. |
| ENC-3 | Prove that passwords never leak. | A `Secret` type is the only way to pass one; tests search events, errors, receipts and worker traffic for a known password. | P0 | S | partial: `Secret` is zeroized and prints as `Secret(..)`, and tests search the CLI's output. Events, receipts and worker traffic are not searched | [engine ENC-3](../docs/legacy/xc/backlog.md#enc-3--secret-handling-rules--p0--s) |
| PQ8.2 | Say what an encrypted ZIP leaves visible. | One note per command that names, sizes and dates stay readable; `--quiet` or a setting silences it. | — | — | open | [daily driver PQ8.2](../docs/legacy/xc/backlog-xc.md#pq8--zip-and-7z-passwords-done-right), phase 7 |
| PQ8.3 | Explain password strength against quantum computers. | docs/encryption.md covers it, and PQ3.5's check applies to ZIP and 7z passwords. | — | — | open | [daily driver PQ8.3](../docs/legacy/xc/backlog-xc.md#pq8--zip-and-7z-passwords-done-right), phase 7 |
| XC-N1 | Make the docs and the capability query agree with ZIP encryption. | `Format::support()` reports what the build does; README, docs/formats.md and docs/container-backends.md say the same, and name Rust 1.100 as the minimum. | P1 | S | new | `capabilities.rs:452` reports ZIP encryption as not implemented. `README.md:148`, `docs/formats.md:61` and `docs/container-backends.md:15` say unsupported, but `xc create --encrypt aes` ships. `README.md:104` and `docs/install.md:55` still say Rust 1.85; `Cargo.toml` needs 1.100. |

### Manifests and signatures

Aim: say exactly what an archive holds, and who made it, in files that stock tools can check. Most of this has shipped; the performance gates and the encrypted half are left.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| MF1.2 | Bring the cost of `--manifest` under the target. | Under 0.100 CPU-seconds per GB of input, in the same pass. | — | — | partial: it works and reads the source once. Measured 0.082 (sparse) and 0.215 (incompressible), and more under load | [daily driver MF1.2](../docs/legacy/xc/backlog-xc.md#mf1--a-manifest-for-every-archive), phase 1 · See Decisions: the target may be out of reach. |
| MF1.3 | Embed the manifest inside `.age` archives. | The embedded copy sits inside the envelope; the listing never shows a manifest member. | — | — | partial: sidecars and the `.tar.zst` copy shipped. Waits for PQ1.1 and MF5.1 | [daily driver MF1.3](../docs/legacy/xc/backlog-xc.md#mf1--a-manifest-for-every-archive), phase 1 |
| MF2.2 | Bring parallel hashing of large files under the target. | The same 0.100 CPU-seconds per GB for one 20 GiB file. | — | — | partial: files over 64 MiB hash in parallel. Measured 0.498 (incompressible) and 0.126 (sparse) | [daily driver MF2.2](../docs/legacy/xc/backlog-xc.md#mf2--the-right-hashes), phase 1 · [measurements](docs/performance.md#20-gib-members-with-parallel-blake3) |
| MF5.1 | Check an encrypted archive with or without the key. | Without the key, `xc verify` and `b3sum -c` check the ciphertext; with it, every member is checked. | — | — | open | [daily driver MF5.1](../docs/legacy/xc/backlog-xc.md#mf5--manifests-for-encrypted-archives), phase 5 · Encrypted ZIP sidecars already hold only outer facts. |
| MF5.2 | Stop outsiders matching digests to known files. | Digests inside an encrypted archive are keyed BLAKE3; `--plain-hashes` turns that off; the header says which is used. | — | — | open | [daily driver MF5.2](../docs/legacy/xc/backlog-xc.md#mf5--manifests-for-encrypted-archives), phase 5 |
| MF5.3 | Sign the inner manifest and the outer digest together. | Neither can be swapped; a tampered file is refused before any plaintext is written. | — | — | open | [daily driver MF5.3](../docs/legacy/xc/backlog-xc.md#mf5--manifests-for-encrypted-archives), phase 5 |
| VER-4 | Give checksums for chosen members on demand. | CRC-32, SHA-256 and BLAKE3 match independent tools. | P2 | S | partial: `xc manifest --hash` gives SHA-256, SHA-512, SHA3-256 and BLAKE3 for the whole archive. Choosing members and CRC-32 are left | [engine VER-4](../docs/legacy/xc/backlog.md#ver-4--member-checksums--p2--s) · Library half: LIB-7. |
| VER-5 | Compare an archive with a folder in one step. | Missing, extra and changed entries for every format, by size, time and optionally content. | P2 | M | partial: `xc manifest` and then `xc verify --tree` does it in two steps (MF3.2) | [engine VER-5](../docs/legacy/xc/backlog.md#ver-5--compare-an-archive-with-the-filesystem--p2--m) |
| MF6.2 | Find which archive holds a file. | `xc find --hash FILE DIR` reads manifests only and answers in under 1 s for 1,000 archives; `--name GLOB` works too. | — | — | open | [daily driver MF6.2](../docs/legacy/xc/backlog-xc.md#mf6--manifests-at-work), phase 7 |
| MF6.3 | Keep a catalogue of a folder of archives. | `xc catalog DIR` writes one index, updates it by mtime, and `xc find` uses it. | — | — | open | [daily driver MF6.3](../docs/legacy/xc/backlog-xc.md#mf6--manifests-at-work), phase 7 |
| MF6.4 | Report duplicate members. | `xc manifest --dupes` lists members with equal digests and the space they waste. | — | — | done 2026-12-15: `xc manifest --dupes` groups regular files by digest (BLAKE3, else the manifest's first hash) and size, the most waste first, then a total. It reads a `.manifest` given directly, `ARCHIVE.manifest`, or the copy inside a seekable `.tar.zst`, and reads the archive only when there is none; a sidecar for an archive of another size is passed over. Empty files and links are left out. `read_members` in `xc-core/src/manifest/dupes.rs` is shared with MF6.2. Tests: `tests/manifest_dupes.rs` | [daily driver MF6.4](../docs/legacy/xc/backlog-xc.md#mf6--manifests-at-work), phase 7 · Feeds CMP-2. |

### Proof for the cryptography and the parsers

Aim: boring, standard, checked. The daily driver backlog calls nothing in encryption or signing stable until CR1 is done.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| CR1.1 | Write the threat model and the crypto page. | docs/encryption.md says what each layer protects and does not, each algorithm with its standard and library, and the stock recovery path for each kind of archive. | — | — | done 2026-12-15: [docs/encryption.md](docs/encryption.md) has the threat table, the algorithms with standards and libraries, and stock recovery for each kind of archive. It marks encryption as a preview | [daily driver CR1.1](../docs/legacy/xc/backlog-xc.md#cr1--before-anyone-trusts-it), phase 1 · The file does not exist. Signing already ships without it. |
| CR1.2 | Record why each crypto library was chosen. | An ADR compares `aws-lc-rs`, `libcrux` and RustCrypto for ML-KEM, ML-DSA, SLH-DSA and hashes; versions are pinned; `cargo deny` checks advisories. | — | — | partial: signing uses `aws-lc-rs` (pinned `=1.19.0`) and `slh-dsa` (`0.2`, not pinned exactly), and CI runs `cargo deny`. There is no ADR, and ML-KEM is undecided | [daily driver CR1.2](../docs/legacy/xc/backlog-xc.md#cr1--before-anyone-trusts-it), phase 2 |
| CR1.3 | Run known answers and fuzzing in CI. | ACVP vectors for ML-KEM-768, ML-DSA-65 and SLH-DSA, age's vectors and BLAKE3's run in CI; age headers, recipient stanzas, manifests and signatures are fuzzed. | — | — | partial: CI runs the ML-DSA-65 vectors. Left: every other vector set, and all fuzz targets except the manifest's | [daily driver CR1.3](../docs/legacy/xc/backlog-xc.md#cr1--before-anyone-trusts-it), phase 2 |
| CR1.4 | Check against stock tools both ways in CI. | Go age 1.3 and `rage` both ways for each recipient type; `minisign`, `b3sum`, `sha256sum`, `sha512sum` and `mtree` verify; a missing tool fails the job. | — | — | partial: CI requires `minisign`, `b3sum`, `sha256sum` and `mtree`. It does not install Go age or `rage` | [daily driver CR1.4](../docs/legacy/xc/backlog-xc.md#cr1--before-anyone-trusts-it), phase 3 |
| CR1.5 | Get an outside review. | Someone else reviews PQ1, PQ2, PQ4, MF4 and MF5; until then `xc --version` and the help mark encryption as a preview. | — | — | partial: docs/encryption.md, the README and `--encrypt`'s help mark encryption as a preview. `xc --version` does not, and there has been no review | [daily driver CR1.5](../docs/legacy/xc/backlog-xc.md#cr1--before-anyone-trusts-it), phase 7 · The help has no such mark today. |
| SEC-1, DEV-7, DD6.1 | Fuzz every reader, every night. | Targets for format detection, tar, PAX, sparse maps, seek tables, the index cache, each codec and the libarchive adapter; 24 h each without an open finding; a nightly job opens an issue on a crash. | P0 | M | partial: one target, for manifests, in `xc/fuzz`. It ran 20,000 times by hand; no workflow runs it | [engine SEC-1](../docs/legacy/xc/backlog.md#sec-1--fuzzing-every-reader--p0--m) · [usability DEV-7](../docs/legacy/xc/backlog-usability.md#dev-7--fuzzing-and-hardening-in-public--p1--m) · [daily driver DD6.1](../docs/legacy/xc/backlog-xc.md#dd6--untrusted-archives-cant-hurt-me) |
| SEC-2 | Test the engine API with random trees. | `proptest` round trips cover every format in under five minutes of CI. | P1 | M | open | [engine SEC-2](../docs/legacy/xc/backlog.md#sec-2--api-level-property-tests--p1--m) |

### Speed and ratio

Aim: never slower than the tool xc replaces.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| SPD-3, DD2.3 | Extract on several threads. | Extracting csearchv3 to NVMe from `.tar` and `.tar.zst` beats `tar -xf` (33.9 s; xc took 51.3 s); 100,000 small files and a few large ones are measured too; path-safety tests pass unchanged. | P0 | L | open | [features SPD-3](../docs/legacy/xc/backlog-features.md#spd-3--parallel-extraction--p0--l) · [daily driver DD2.3](../docs/legacy/xc/backlog-xc.md#dd2--as-fast-as-the-fastest-tool-for-each-job), phase 6 |
| DD2.1 | Compress gzip on every core. | Within 1.2× of pigz on 8 cores; one standard gzip member that `gzip -t` and GNU tar read. | — | — | open | [daily driver DD2.1](../docs/legacy/xc/backlog-xc.md#dd2--as-fast-as-the-fastest-tool-for-each-job), phase 4 |
| CRT-3, LIB-3, DD2.2 | Compress xz and bzip2 on every core. | xz and zstd scale at least 6× on 8 cores at default levels; output is the same for any thread count; xz stays within the memory budget; cancel stays under 250 ms. | P0 | M | partial: seekable tar.zst is parallel. Left: xz, bzip2, `xc compress`, and the 6× measurement | [engine CRT-3](../docs/legacy/xc/backlog.md#crt-3--multi-threaded-compression--p1--m) · [library plan LIB-3](plan-library.md#lib-3--multi-threaded-framed-compression--p0--m) · [daily driver DD2.2](../docs/legacy/xc/backlog-xc.md#dd2--as-fast-as-the-fastest-tool-for-each-job), phase 4 · P is LIB-3's; CRT-3 says P1. CFG-3 left this too: xz ignores `--memory-limit`. |
| DD2.4 | Walk and stat ahead of the encoder. | The "4096 small files" benchmark (15.4 MiB/s) is at least 4× faster, in a stable order. | — | — | open | [daily driver DD2.4](../docs/legacy/xc/backlog-xc.md#dd2--as-fast-as-the-fastest-tool-for-each-job), phase 6 |
| SEEK-1 | Finish seekable tar.zst. | The last member of csearchv3 reads in under 100 ms; frames cost under 1% at levels 3 and 19. | P0 | M | partial: writing, reading, `--threads` and `xc list` through the index shipped. Measured 0.22 s, and 1.4% at level 19. Left: a faster cached index, parallel decoding while indexing, `--no-seekable` and frame size, and a round trip with `t2sz` | [features SEEK-1](../docs/legacy/xc/backlog-features.md#seek-1--open-a-compressed-tar-like-a-zip--p0--m) |
| SPD-1 | Run bzip3 on several threads, both ways. | Within 1.5× of `bzip3 -j16` at 32 MiB blocks on csearchv3 (95 s and 46 s); output the same for any thread count. | P1 | M | open | [features SPD-1](../docs/legacy/xc/backlog-features.md#spd-1--multi-threaded-bzip3--p1--m) |
| SPD-2 | Allow larger bzip3 blocks within a memory budget. | `--level 511` works, stays within the budget, and the capability query reports it. | P2 | S | open | [features SPD-2](../docs/legacy/xc/backlog-features.md#spd-2--larger-bzip3-blocks-within-a-memory-budget--p2--s) · The cap is still 32 MiB (`codec.rs:17`). |
| CMP-1 | Measure ordering files by type. | Results in `bench/results/` and a decision on `--order type`. | P1 | S | open | [features CMP-1](../docs/legacy/xc/backlog-features.md#cmp-1--order-files-for-solid-compression--p1--s--experiment) |
| CMP-2 | Measure zstd long mode and whole-file dedup. | Results in `bench/results/` and a decision for a preset. | P1 | S | open | [features CMP-2](../docs/legacy/xc/backlog-features.md#cmp-2--long-range-matching-and-whole-file-dedup--p1--s--experiment) |
| CMP-3 | Choose a codec from a time budget. | `--budget 60s` finishes within 20% over, with a ratio within 2% of the best that fits, on three corpora. | P2 | M | open | [features CMP-3](../docs/legacy/xc/backlog-features.md#cmp-3--choose-a-codec-from-a-time-budget--p2--m) · Needs CRT-7. |
| CRT-2, USE-5 | Offer presets instead of levels. | `--fast`, `--balanced` and `--smallest` (or `--preset`) work for every format that compresses, and cite the measurements. | P1 | S | partial: `xc help presets` shows measured settings. There are no flags | [engine CRT-2](../docs/legacy/xc/backlog.md#crt-2--compression-presets--p1--s) · [features USE-5](../docs/legacy/xc/backlog-features.md#use-5--presets-backed-by-measurements--p1--s) |
| CRT-7, LIB-17 | Estimate size and time before starting. | Ratios within ±10% on the corpora; six levels calibrated on 64 MiB in under 2 s on 8 cores; a confidence range. | P1 | S | open | [engine CRT-7](../docs/legacy/xc/backlog.md#crt-7--size-and-time-estimate--p2--m) · [library plan LIB-17](plan-library.md#lib-17--compression-calibration-and-estimates--p1--s) · CRT-7 alone is P2, M, and allows ±25%. |
| DD7.2 | Keep a performance scoreboard. | `bench/` runs the bar's speed rows against `tar`, `pigz`, `bsdtar`, `7z`, `age` and `b3sum`; CI fails on a 15% regression for tar.zst and tar.gz. | — | — | open | [daily driver DD7.2](../docs/legacy/xc/backlog-xc.md#dd7--measured-daily-use), phase 7 · [the bar](../docs/legacy/xc/backlog-xc.md#the-bar) |
| SEC-3 | Enforce browsing budgets in CI. | Thresholds for first entries, full index, folder listing, preview, cancel and memory per entry, at up to 1,000,000 entries. | P1 | M | open | [engine SEC-3](../docs/legacy/xc/backlog.md#sec-3--interaction-performance-budgets--p1--m) · Single tests pin some of them today. |

### Safe extraction

Aim: an archive from a stranger can't fill the disk, escape its folder or leave half a tree behind.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| EXT-4, TRUST-2, DD6.3 | Stop archive bombs by default. | Limits on expanded bytes, ratio, member count, member size, depth and decoder memory stop quines, overlapping ZIPs and lying headers within one buffer; the message names the limit and the flag that raises it. | P0 | M | done 2026-12-15. Every extraction has limits, on by default in the engine (`job::Limits`, `xc-core/src/job/limits.rs`): 1,000 times the archive's size once past 1 GiB, the destination's free space, 1,000,000 members, 256 levels deep; a fixed total and a size per file are there but off. Declared sizes, sparse holes included, are counted before a member is written; each file is written through a bound of its declared size, so a lying header stops within one buffer; a raw compressed file is capped as it decodes. Decoder memory: xz and LZMA streams, raw and in ZIP, may ask for 256 MiB (`DECODER_MEMORY`), zstd keeps its 128 MiB window cap. A refusal names the member, the numbers and the flag: `--max-ratio`, `--max-entries`, `--max-depth`, `--max-size` (0 turns one off), `--no-limits`; config keys `extract.max-*`. On a terminal xc asks y/N before going past one (TRUST-2); engine jobs whose `Extract.limits.ask` is set get a `Confirmation` question about `Action::ExceedLimit`, which xxtract sets. `xc info` shows the limits and the first this archive would pass. Tests: `xc-cli/tests/extract_limits.rs` (sparse 2 GiB in 68 KiB, member flood, depth, a ZIP that understates a member, an overlapping ZIP, a raw .zst, a 4 GiB-dictionary xz, config, info, the terminal question), `xc-core/tests/extract_limits.rs` (the engine question) and `job::limits` unit tests. Not covered: 7z and RAR decode through libarchive, which has its own limits and no way to set ours; nested archives are not extracted, so a 42.zip stops at its first layer like any archive. `xc convert` has no limit flags yet | [engine EXT-4](../docs/legacy/xc/backlog.md#ext-4--resource-limits-and-archive-bomb-defence--p0--m) · [usability TRUST-2](../docs/legacy/xc/backlog-usability.md#trust-2--limits-for-archive-bombs-shown-to-people--p1--s) · [daily driver DD6.3](../docs/legacy/xc/backlog-xc.md#dd6--untrusted-archives-cant-hurt-me) · The daily driver's order of work leaves out DD6.1 and DD6.3. |
| EXT-2 | Plan an extraction before writing. | The plan gives bytes, free space, conflicts, unsafe entries and metadata losses; it matches what then happens; a destination that changed since is noticed. | P0 | M | open | [engine EXT-2](../docs/legacy/xc/backlog.md#ext-2--extraction-plan-and-preflight--p0--m) · USE-6 asks for this too. |
| EXT-3 | Roll back a failed or cancelled extraction. | After ENOSPC, EIO, cancel or a kill, the destination is unchanged or complete, plus at most one staging folder that the next run removes. | P0 | L | partial: each file is staged and published whole. A failed job still leaves the files already written | [engine EXT-3](../docs/legacy/xc/backlog.md#ext-3--transactional-extraction--p0--l) · `xc undo` (USE-6) is in DD3.1. |
| EXT-5 | Detect names that collide on the destination. | Two members that collide on a case-insensitive or Unicode-normalizing filesystem are a conflict, with a test. | P0 | M | partial: all policies and conflict kinds shipped. Collisions are left | [engine EXT-5](../docs/legacy/xc/backlog.md#ext-5--conflict-policies-for-gui-semantics--p0--m) |
| EXT-6 | Move smart "Extract here" into the engine. | The decision is tested for a single root, several roots, one file and an empty archive, and appears in EXT-2's plan. | P1 | S | partial: shipped in the CLI with those tests (UX-4). Engine users such as xxtract do not get it | [engine EXT-6](../docs/legacy/xc/backlog.md#ext-6--smart-extract-here--p1--s) |
| EXT-7 | Add a desktop profile for restored metadata. | No device nodes, setuid bits, foreign owners or outside links; the result reports what was dropped; one test per case. | P1 | S | open | [engine EXT-7](../docs/legacy/xc/backlog.md#ext-7--safe-metadata-defaults-for-desktop-use--p1--s) |
| EXT-8, DD4.3 | Keep the downloaded mark on extracted files. | macOS quarantine, and later the Windows zone identifier, are copied to every file. | P1 | S | open | [engine EXT-8](../docs/legacy/xc/backlog.md#ext-8--mark-downloaded-content--p1--s) · [daily driver DD4.3](../docs/legacy/xc/backlog-xc.md#dd4--part-of-the-desktop), phase 6 |
| TRUST-1 | Explain every refusal. | Extracting the "evil" fixture lists each refused entry with its reason; docs/security.md is linked from `--help` and the README. | P1 | S | partial: `xc info` warns beforehand (VIEW-2). The grouped list and the page are left | [usability TRUST-1](../docs/legacy/xc/backlog-usability.md#trust-1--explain-every-refusal--p1--s) |
| DD6.2 | Extract untrusted archives in a sandbox. | Extraction runs in `xc worker` under Landlock and seccomp; a test proves it can't open `~/.ssh`; macOS uses its sandbox where possible. | — | — | open | [daily driver DD6.2](../docs/legacy/xc/backlog-xc.md#dd6--untrusted-archives-cant-hurt-me), phase 6 |
| VER-3, LIB-13 | Recover what is readable from a damaged archive. | With 1, 10 and 100 random byte flips, every member outside a damaged frame comes back exactly and every bad one is named with its range; ZIP and 7z recover what the format allows. | P0 | M | partial: `xc verify --members` carries on past damage and names bad members. Extraction stops at the first one | [engine VER-3](../docs/legacy/xc/backlog.md#ver-3--recover-what-is-readable--p1--m) · [library plan LIB-13](plan-library.md#lib-13--salvage-resynchronize-after-damage--p0--m) · VER-3 alone is P1. |
| VER-1 | Report test results per member. | Every corruption fixture is blamed on the right member; a clean test reads each byte once. | P0 | M | partial: `xc test` and the `Test` job work but stop at the first bad member | [engine VER-1](../docs/legacy/xc/backlog.md#ver-1--test-an-archive--p0--m) · `xc verify --members` does it when there is a manifest. |
| VER-2 | Offer verify-after-create in the engine. | A corrupted write is caught and the job ends `Failed`. | P1 | S | partial: `xc create --verify` shipped and is tested. The `Create` request has no such option | [engine VER-2](../docs/legacy/xc/backlog.md#ver-2--verify-after-create--p1--s) |

### Checked downloads

Aim: check an archive from the web before unpacking it.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| DD5.1 | Refuse an archive that does not match its published digest. | `--expect sha256:…` and `--sums FILE` accept BLAKE3, SHA-256 and SHA-512 lines, hash while reading, and publish nothing before a match. | — | — | open | [daily driver DD5.1](../docs/legacy/xc/backlog-xc.md#dd5--downloads-i-can-trust), phase 5 · Needs EXT-3. |
| DD5.2 | Check the signer before extracting. | `xc extract --sig FILE --by KEY`; a bad signature and a bad digest have different codes and messages. | — | — | open | [daily driver DD5.2](../docs/legacy/xc/backlog-xc.md#dd5--downloads-i-can-trust), phase 5 · `xc verify --key` checks signatures. `xc extract` checks digests only. |
| DD5.3 | Extract straight from a URL. | The download streams; DD5.1 and DD5.2 apply; nothing is kept on disk without `--keep`. | — | — | partial: `list` and `cat` read HTTPS ranges (FLOW-3). `extract` does not | [daily driver DD5.3](../docs/legacy/xc/backlog-xc.md#dd5--downloads-i-can-trust), phase 7 |

### Choosing what goes in and out

Aim: name the files, leave files out, and get the stored paths people expect.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| SEL-1 | Select members by name and pattern everywhere. | Names, folders, globs and excludes work for extract, list and test on every format; a pattern that matches nothing is an error unless `--allow-empty` is given. | P0 | M | partial: `xc extract` takes members and `--glob` (EXT-1). Left: `list` and `test`, `--exclude`, `-i`, `--allow-empty` | [usability SEL-1](../docs/legacy/xc/backlog-usability.md#sel-1--members-by-name-and-glob--p0--m) |
| SEL-2 | Leave things out when creating. | `--exclude`, `--exclude-from`, `--exclude-vcs`, `--gitignore` and `.xcignore` each have a fixture test; the summary says what was skipped. | P1 | S | partial: only `--git` shipped | [usability SEL-2](../docs/legacy/xc/backlog-usability.md#sel-2--leave-things-out-when-creating--p1--s) · Default excludes in the config file (CFG-1) wait for this. |
| SEL-3 | Store the paths people expect. | `/srv/data/p` is stored as `p/`; `-C` and `--as src=dst` work; absolute, relative, `..` and `--prefix` cases are tested. | P0 | S | done 2026-12-22 in `xc create`: absolute inputs are stored by their last component, with `--absolute-names`, `-C` and `--as`; inputs that would share a name are refused. Tests: `xc-cli/tests/stored_names.rs`. `xc add`, `xc append` and the engine's `Create` job still store an absolute path whole (CRT-1 has mappings for the engine) | [usability SEL-3](../docs/legacy/xc/backlog-usability.md#sel-3--paths-stored-the-way-people-expect--p0--s) · This changes stored names, so the changelog must say so. |
| SEL-4 | Show what a command would do. | `--dry-run` on create and extract writes nothing, and its plan matches the real run. | P1 | S | partial: `add`, `rm` and `mv` have it | [usability SEL-4](../docs/legacy/xc/backlog-usability.md#sel-4--dry-runs--p1--s) · Extract needs EXT-2. |
| CRT-1 | Create from a list of sources with their own names in the archive. | Mappings, renames, excludes and every capability refusal are tested for every writable format. | P0 | M | open | [engine CRT-1](../docs/legacy/xc/backlog.md#crt-1--create-from-a-selection-with-explicit-mappings--p0--m) · The engine's `Create` takes paths, format, level and overwrite only. |

### Change, convert, search and compare

Aim: one command for every archive chore, with the same rules everywhere.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| DD3.1 | Give every chore a command with the same rules. | Convert, change, grep, diff, split and join, open and undo all share progress, conflict policies, `--json`, exit codes and confinement; they work on encrypted archives and keep the manifest current. | — | — | partial: `convert`, `add`, `rm`, `mv` and `grep` exist. Left: `diff`, `open`, `undo`, joining foreign parts (FMT-1), and the shared rules | [daily driver DD3.1](../docs/legacy/xc/backlog-xc.md#dd3--one-command-for-every-archive-chore), phase 7 · `undo` comes from [features USE-6](../docs/legacy/xc/backlog-features.md#use-6--see-before-you-extract-and-undo--p1). |
| USE-4, DD3.2 | Make `xc FILE` do the obvious thing. | `xc FILE` on an archive shows `info` and the first screen of the listing; `-x` extracts and `-c` compresses; anything ambiguous is refused with a hint. | P2 | S | open | [features USE-4](../docs/legacy/xc/backlog-features.md#use-4--commands-without-a-verb--p2--s) · [daily driver DD3.2](../docs/legacy/xc/backlog-xc.md#dd3--one-command-for-every-archive-chore), phase 7 · The sources disagree; see Decisions. |
| USE-1 | Search members in parallel. | Results match `tar -xO` with `grep`; csearchv3's `.tar.zst` is searched at close to its decompression speed. | P1 | M | partial: `xc grep` shipped (also FLOW-7) with a comparison test. It reads members on one thread, and the speed was not recorded | [features USE-1](../docs/legacy/xc/backlog-features.md#use-1--xc-grep-inside-archives--p1--m) |
| USE-2, MF6.1 | Compare two archives. | A converted copy reports no changes; fixtures report exactly their change; manifests make it instant and find renames. | P2 | M | open | [features USE-2](../docs/legacy/xc/backlog-features.md#use-2--compare-two-archives--p2--m) · [daily driver MF6.1](../docs/legacy/xc/backlog-xc.md#mf6--manifests-at-work), phase 7 |
| USE-3 | Complete member paths with Tab. | Completion from a cached csearchv3 index answers in under 100 ms. | P2 | S | open | [features USE-3](../docs/legacy/xc/backlog-features.md#use-3--tab-completion-of-member-paths--p2--s) |
| FLOW-2 | Check archives from macOS and Windows tools. | Fixtures made by Archive Utility and Explorer extract without junk; a `--for windows` ZIP opens cleanly in Explorer. | P1 | S | partial: the filters and `--for` shipped. Fixtures from the real tools were not checked | [usability FLOW-2](../docs/legacy/xc/backlog-usability.md#flow-2--archives-that-open-cleanly-on-windows-and-macos--p1--s) |

### Formats

Aim: open anything people are sent, and say clearly what is not supported.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| FMT-1 | Read and write split archives. | Split sets from 7-Zip, Info-ZIP and RARLAB open from any part; 7-Zip reads xc's split ZIP and 7z; a missing volume is named. | P1 | L | open | [engine FMT-1](../docs/legacy/xc/backlog.md#fmt-1--split-and-multi-volume-archives--p1--l) · `--split-size` (FLOW-6) writes sets of whole `.tar.zst` archives, which is another thing. |
| FMT-2 | List the read-only formats in the capability matrix. | Every format lists, tests and extracts its fixture, and the matrix shows it. | P1 | M | partial: the readers shipped with FLOW-9. The matrix rows are left | [engine FMT-2](../docs/legacy/xc/backlog.md#fmt-2--read-only-formats-via-libarchive--p1--m) |
| FLOW-9 | Finish "open anything". | Every listed type opens, or is refused with its name and the reason. | P0 | M | partial: raw streams, renamed ZIPs and the libarchive formats work. There is no DMG fixture | [usability FLOW-9](../docs/legacy/xc/backlog-usability.md#flow-9--open-anything-that-looks-like-an-archive--p0--m) |
| FMT-3 | Finish the codec list. | Each method and codec is in the matrix with a passing test against another tool. | P1 | M | partial: ZIP bzip2, LZMA, xz, zstd and Deflate64 are read. Left: writing LZ4, the decision on bzip3, matrix rows and fixtures | [engine FMT-3](../docs/legacy/xc/backlog.md#fmt-3--more-codecs-and-zip-methods--p1--m) |
| FMT-4 | Open self-extracting 7z files. | 7-Zip and WinZip fixtures list and extract. | P2 | S | partial: ZIP stubs open. No check of a 7z one was found | [engine FMT-4](../docs/legacy/xc/backlog.md#fmt-4--self-extracting-archives-read-only--p2--s) |
| BRW-2 | Jump into compressed tars, and bound the index cache. | Member access restarts at xz blocks and bzip2 blocks; the cache removes old indexes. | P0 | L | partial: the index, its cache and zstd frames work. Restart points in other codecs and cache eviction are left | [engine BRW-2](../docs/legacy/xc/backlog.md#brw-2--archive-index-and-random-access--p0--l) · xz needs LIB-2. |
| BRW-5 | Show whether an archive was tested. | `xc info` and the client show it, for every format. | P1 | S | partial: everything else in the story shipped | [engine BRW-5](../docs/legacy/xc/backlog.md#brw-5--archive-information--p1--s) |
| BRW-6 | Extract with the encoding the user chose. | CP437, CP866, Shift-JIS, GBK and UTF-8 names list and extract correctly under a `C` locale. | P1 | M | partial: listing can override the encoding. Extraction always uses the guess, and jobs do not decode tar names | [engine BRW-6](../docs/legacy/xc/backlog.md#brw-6--filename-encodings--p1--m) |

### Scripts and xs

Aim: predictable output, codes and metadata for scripts, and for [xs](../xs/backlog.md), which runs these programs.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| SCR-1 | Give exit codes a meaning. | Codes 0 to 7 and 130 are documented, each has a test, and the man page is checked against the code. | P0 | S | done 2026-12-22: one table for every command (`xc-cli/src/exit.rs`), checked against the man page and docs/errors.md. 8 and 9 stay the signer codes of `verify`. Tests: `xc-cli/tests/exit_status.rs` | [usability SCR-1](../docs/legacy/xc/backlog-usability.md#scr-1--exit-codes-that-mean-something--p0--s) · The codes of `verify` must fit the table. |
| SCR-2 | Offer machine-readable output everywhere. | `--json` and `--jsonl` on list, extract, create, test and convert, errors as JSON, `-0` and `--format`; every document validates against a published schema. | P0 | M | partial: `list`, `info`, `verify`, `manifest`, `key` and `config` have `--json`. Only `verify` has a schema | [usability SCR-2](../docs/legacy/xc/backlog-usability.md#scr-2--machine-readable-output-everywhere--p0--m) |
| SCR-3 | Never hang a script. | Every command passes with stdin closed and a 10 s limit. | P0 | S | partial: `xc extract --no-input` shipped. No test covers all commands | [usability SCR-3](../docs/legacy/xc/backlog-usability.md#scr-3--never-hang-a-script--p0--s) |
| SCR-4 | Make repeated extraction a no-op. | A second run writes nothing; `--json` counts changes; `--sync` removes exactly the deleted files. | P1 | S | partial: `--skip-identical` shipped. The counts and `--sync` are left | [usability SCR-4](../docs/legacy/xc/backlog-usability.md#scr-4--idempotent-extraction-for-provisioning--p1--s) |
| SCR-5 | Publish CI building blocks. | A `setup-xc` action used by xc's own CI, and recipes that run in a test workflow. | P2 | S | open | [usability SCR-5](../docs/legacy/xc/backlog-usability.md#scr-5--ci-building-blocks--p2--s) · Needs PKG-1. |
| XS-1 | Make `xc create` keep what `xct` keeps. | A tree with a hard link, a 100 MiB hole, a user xattr, an ACL and a nanosecond mtime round-trips unchanged. | P1 | M | open | [xs-rs XS-1](../docs/legacy/xc/backlog-xs.md#xs-1--xc-create-keeps-what-xct-keeps--p1--m) · Checked with the 13 December build: the hard link survived; the xattr, hole and nanoseconds did not. The ACL was not tried. |
| XS-2 | Give new archives the mode the umask allows. | With umask 022 a new archive is 0644, in a test. | P1 | S | done 2026-12-22 for archives, sidecars, shards and raw streams; a replaced file keeps its mode, and output made from one private file stays private. Tests: `xc-cli/tests/output_permissions.rs`. `xc extract` of a raw compressed file still writes 0600 | [xs-rs XS-2](../docs/legacy/xc/backlog-xs.md#xs-2--a-new-archives-mode-follows-the-umask--p1--s) · Still 0600 for tar.zst and ZIP with the 13 December build. |
| XS-4 | Create from an exact list of members. | 10,000 names, some with newlines or a leading `-`, give exactly those members in tar, ZIP and 7z. | P1 | S | open | [xs-rs XS-4](../docs/legacy/xc/backlog-xs.md#xs-4--create-from-an-exact-list-of-members--p1--s) |
| XS-5 | Prove the progress records. | A record at least every 250 ms, final totals that match the archive, and a test that parses every line. | P1 | M | partial: `xc` and `xct` write JSON events. No test of the interval or the totals was found | [xs-rs XS-5](../docs/legacy/xc/backlog-xs.md#xs-5--progress-a-program-can-read--p1--m) |
| XS-6 | Extract a ZIP from a pipe. | Piped ZIPs from xc, Info-ZIP, 7-Zip and Explorer match extraction from a file. | P2 | M | open | [xs-rs XS-6](../docs/legacy/xc/backlog-xs.md#xs-6--extract-a-zip-from-a-stream--p2--m) |
| XS-7 | Say when the input is empty. | `xct -x -f -` and `xc extract -` on empty input name the cause and fail. | P2 | S | open | [xs-rs XS-7](../docs/legacy/xc/backlog-xs.md#xs-7--a-clear-message-for-empty-input--p2--s) |
| XS-9 | Keep the commands xs-rs uses stable. | A test runs every command in the table, and changing a flag fails it. | P1 | S | open | [xs-rs XS-9](../docs/legacy/xc/backlog-xs.md#xs-9--keep-the-commands-above-stable--p1--s) · The caller is on an old xs branch: FEAT-F21 in the [xs backlog](../xs/backlog.md#work-left-on-old-branches). |

### The engine for graphical apps

Aim: everything [xxtract](../apps/xxtract/plan.md) needs is a job in `xc-core`, not only a command.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| API-6 | Ask for passwords and confirmation from a job. | Every question kind can be answered in process and through the worker. | P0 | M | partial: conflicts work. No job asks for a password yet, and no action asks for confirmation | [engine API-6](../docs/legacy/xc/backlog.md#api-6--questions-the-engine-asks-the-caller--p0--m) · Needs ENC-1. |
| CRT-4 | Edit archives as an engine job. | Each operation round-trips on each writable format; a cancelled edit leaves the original alone. | P1 | L | partial: `xc add`, `rm` and `mv` work (FLOW-8). The engine refuses `Request::Edit` | [engine CRT-4](../docs/legacy/xc/backlog.md#crt-4--add-replace-delete-and-rename-members--p1--l) |
| CRT-5 | Convert as an engine job without unpacking to disk. | Every readable and writable pair converts the fixtures and lists every loss. | P1 | M | partial: the CLI streams. The engine job unpacks to a temporary folder | [engine CRT-5](../docs/legacy/xc/backlog.md#crt-5--convert-between-formats--p1--m) |
| CRT-6 | Offer reproducible output in the engine. | Two runs give identical tar, tar.zst and ZIP files. | P2 | S | partial: `xc create --reproducible` shipped. The request has no such option | [engine CRT-6](../docs/legacy/xc/backlog.md#crt-6--reproducible-archives--p2--s) |
| PLT-5 | Let the caller name the RAR helper. | A request can give an explicit path, and a missing helper is a typed error. | P2 | S | partial: capabilities report the helper and its version. The explicit path is left | [engine PLT-5](../docs/legacy/xc/backlog.md#plt-5--locate-the-rar-helper--p2--s) |
| API-10 | Guard the public API. | Every public item has an example; `cargo semver-checks` runs against the last tag. | P1 | M | partial: docs are required and the guide exists. The semver check no longer runs (XC-N3), and there is no tag | [engine API-10](../docs/legacy/xc/backlog.md#api-10--public-api-documentation-and-stability--p1--m) |
| INT-1 | Build a headless reference client. | A script drives it through every user story of the app, in process and through the worker. | P0 | M | open | [engine INT-1](../docs/legacy/xc/backlog.md#int-1--headless-reference-client--p0--m) · Several finished stories left their client check here. |
| INT-2 | Finish the integration guide. | The client follows it, and each section links to the client's code. | P1 | S | partial: [the guide](docs/integration.md) exists. Left: temporary files, limits for preferences, and the links | [engine INT-2](../docs/legacy/xc/backlog.md#int-2--integration-guide-and-ux-mapping--p1--s) |
| INT-3 | Catalogue the messages for translation. | A test fails if a message has no catalogued ID. | P1 | S | partial: error codes are stable. There is no catalogue or test | [engine INT-3](../docs/legacy/xc/backlog.md#int-3--translatable-messages--p1--s) |
| XC-N5 | Close the small gaps xxtract found. | Extraction can rename the existing file and flatten paths; an archive comment can be written; a job's member report gives the modification time. | P1 | M | new | `apps/xxtract/plan.md:604` lists them as engine gaps with no xc story. Its authors leave them to the owner. The larger ones are under Decisions. |

### The library for xxbackup

Aim: the parts of xc-core that [xxbackup](../apps/xxbackup/plan.md) needs, as a supported API. The plan is [plan-library.md](plan-library.md); it calls xxbackup "xb". Its requests BKP-1 to BKP-5 are LIB-1, LIB-11, LIB-2 with LIB-6, LIB-12 and LIB-8.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| LIB-1 | Write a tar stream member by member. | The caller adds files, readers and links, and each returns a record of where it landed. | P0 | L | open | [library plan LIB-1](plan-library.md#lib-1--streaming-tar-writer-with-member-records--p0--l) |
| LIB-2 | Compress in independent frames with a seek table. | zstd and xz frames, a level per frame, and a report of each frame, in the public API. | P0 | M | partial: zstd frames and the table exist in a hidden module. Left: xz blocks, per-frame level, the public API | [library plan LIB-2](plan-library.md#lib-2--framed-encoder-with-a-seek-table--p0--m) |
| LIB-4 | Roll over to a new part between members. | Each part is a complete archive, published atomically. | P0 | M | open | [library plan LIB-4](plan-library.md#lib-4--part-writer-roll-over-at-member-boundaries--p0--m) |
| LIB-5 | Split a large member across parts. | A 20 GiB file in 256 MiB parts round-trips; GNU `tar -xM` joins it; xct's multi-volume tests pass. | P0 | M | open | [library plan LIB-5](plan-library.md#lib-5--members-that-span-parts--p0--m) |
| LIB-6 | Read any range of a framed part. | 1 MiB from a random place in a 1 GiB part decodes at most two frames. | P0 | M | partial: the browser does this inside the crate. It is not public | [library plan LIB-6](plan-library.md#lib-6--seekable-decoder-for-framed-parts--p0--m) |
| LIB-7 | Hash content while it is read or written. | Digests match `b3sum` and `sha256sum`, sparse files included; under 10% of one core per GB/s. | P0 | S | partial: `stream::tap` has BLAKE3, SHA-256 and CRC-32. It is not in the supported API, and the cost target is not met (MF1.2) | [library plan LIB-7](plan-library.md#lib-7--content-taps-blake3-while-writing-and-reading--p0--s) |
| LIB-8 | Give members a complete metadata model. | Everything tar can store, without loss to and from PAX records. | P0 | M | open | [library plan LIB-8](plan-library.md#lib-8--a-complete-stable-member-metadata-model--p0--m) |
| LIB-9 | Offer the file walker. | Sorted by raw path, with exclusions; an unreadable folder is an item, not an abort. | P0 | M | open | [library plan LIB-9](plan-library.md#lib-9--walker-api--p0--m) · Shares its exclusions with SEL-2. |
| LIB-10 | Report files that changed while being read. | Appending, truncating and replacing each give their status, and the archive stays valid. | P0 | S | open | [library plan LIB-10](plan-library.md#lib-10--source-change-detection-as-a-member-result--p0--s) |
| LIB-11 | Read one member at an offset. | The same bytes and metadata as a full read; a wrong offset is a typed error. | P0 | M | open | [library plan LIB-11](plan-library.md#lib-11--member-reader-at-an-offset--p0--m) |
| LIB-12 | Offer restoring as an API. | Members restore in any order, to any path under a root, with full metadata. | P0 | L | open | [library plan LIB-12](plan-library.md#lib-12--restorer-api--p0--l) |
| LIB-14 | Verify with a map of the damage. | Every corruption fixture is blamed on the right frame and member; clean data is read once. | P0 | S | partial: `xc verify` names bad members and ranges when there is a manifest. There is no library call | [library plan LIB-14](plan-library.md#lib-14--verification-primitives-with-a-damage-map--p0--s) · With VER-1. |
| LIB-15 | Set a resource budget, and pause. | Memory stays in the budget; a paused job stops and resumes with the same output. | P1 | S | partial: zstd honours a thread and memory budget. xz does not, and nothing can pause | [library plan LIB-15](plan-library.md#lib-15--resource-budget-and-pause--p1--s) · xxtract asks for pause too. |
| LIB-16 | Keep macOS metadata. | A macOS tree round-trips with what Finder shows, on arm64 in CI. | P1 | L | open | [library plan LIB-16](plan-library.md#lib-16--macos-metadata-in-the-stream-layer--p1--l) · Part of PLT-1. |
| LIB-18 | Make the layer stable and lean. | ADR 0007, the supported-API table, a build without libarchive, and `examples/mini_backup.rs`, all in CI. | P0 | S | open | [library plan LIB-18](plan-library.md#lib-18--stability-documentation-and-the-lean-build--p0--s) |
| SCR-6 | Make xc-core pleasant for other developers. | Examples run in CI, docs.rs builds cleanly, and a Python package reads a member of a seekable tar.zst. | P1 | M | open | [usability SCR-6](../docs/legacy/xc/backlog-usability.md#scr-6--a-pleasant-library-for-developers--p1--m) · Needs PKG-2's crate name. |

### Platforms and releases

Aim: one download that runs on every machine. Today xc is built and tested on x86-64 Linux, and only a local script makes a bundle.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| PLT-2, DD1.2 | Link libarchive and the codecs statically. | `ldd` and `otool -L` show only OS libraries; every format works on a clean machine; a `system-libarchive` feature stays for packagers. | P0 | M | open | [engine PLT-2](../docs/legacy/xc/backlog.md#plt-2--vendor-libarchive-and-codecs-statically--p0--m) · [daily driver DD1.2](../docs/legacy/xc/backlog-xc.md#dd1--runs-everywhere-i-work), phase 6 |
| PKG-1, PLT-3, XS-8 | Publish signed release binaries. | Fresh Debian, Fedora, Arch and Alpine containers install and pass the smoke test; an aarch64 musl build runs on a Raspberry Pi 4; checksums, signatures and the worker are included. | P0 | M | open | [usability PKG-1](../docs/legacy/xc/backlog-usability.md#pkg-1--prebuilt-releases--p0--m) · [engine PLT-3](../docs/legacy/xc/backlog.md#plt-3--release-artifacts-for-the-gui--p1--s) · [xs-rs XS-8](../docs/legacy/xc/backlog-xs.md#xs-8--release-binaries-xs-rs-can-ship-beside-itself--p1--s) · Needs PLT-2. `scripts/package-linux.sh` makes a local x86-64 GNU bundle. |
| PLT-1, DD1.1, PKG-4 | Support macOS. | The whole suite and the interoperability matrix pass on Apple silicon in CI, with AppleDouble and quarantine fixtures. | P0 | L | partial: some manifest tests ran on an arm64 Mac by hand. Left: a CI job, resource forks, flags and APFS names | [engine PLT-1](../docs/legacy/xc/backlog.md#plt-1--macos-support--p0--l) · [daily driver DD1.1](../docs/legacy/xc/backlog-xc.md#dd1--runs-everywhere-i-work), phase 6 · [usability PKG-4](../docs/legacy/xc/backlog-usability.md#pkg-4--macos-and-windows--p2--l) |
| PKG-2, DD1.3 | Ship through package managers. | AUR, Homebrew, Debian, RPM, Nix, a container image and `cargo binstall` install the same version with man pages and completions. | P1 | M | open | [usability PKG-2](../docs/legacy/xc/backlog-usability.md#pkg-2--package-managers--p1--m) · [daily driver DD1.3](../docs/legacy/xc/backlog-xc.md#dd1--runs-everywhere-i-work), phase 6 |
| PLT-4, DD1.4, PKG-4 | Support Windows. | Create, list and extract work for every format in CI, with long and reserved names handled. | P2 | L | open | [engine PLT-4](../docs/legacy/xc/backlog.md#plt-4--windows-support--p2--l) · [daily driver DD1.4](../docs/legacy/xc/backlog-xc.md#dd1--runs-everywhere-i-work), phase 6 · [usability PKG-4](../docs/legacy/xc/backlog-usability.md#pkg-4--macos-and-windows--p2--l) |
| INT-4 | Use this xc in the C++ xs. | xs builds with `-DXSYNC_BUILD_XC=ON`, and its image and archive tests pass. | P1 | M | open | [engine INT-4](../docs/legacy/xc/backlog.md#int-4--replace-the-old-xc-in-xsyncv4--p1--m) · `xs/CMakeLists.txt:78` still looks for `third_party/xc`, which is not in this tree. See Decisions. |

### Desktop and terminal

Aim: xc where people open archives, and a terminal that reads well for everyone.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| DD4.1 | Extract and compress from the file manager. | Menus for Dolphin, Nautilus and Finder run `xc --progress=json` with a notifier; passwords go through the desktop's own prompt. | — | — | open | [daily driver DD4.1](../docs/legacy/xc/backlog-xc.md#dd4--part-of-the-desktop), phase 6 |
| DD4.2 | Make xc the default handler. | `xc doctor --desktop` registers the types and says what it replaced; opening a `.tar.zst.age` asks for the key. | — | — | open | [daily driver DD4.2](../docs/legacy/xc/backlog-xc.md#dd4--part-of-the-desktop), phase 6 · Needs PKG-5. |
| PKG-5 | Add `xc doctor`. | It lists every optional feature with on or off and the reason; the bug template asks for it. | P1 | S | open | [usability PKG-5](../docs/legacy/xc/backlog-usability.md#pkg-5--xc-doctor--p1--s) |
| TERM-2 | Check the early time estimate. | In the first 5 s on csearchv3 it is never wrong by more than a factor of two. | P1 | S | partial: scan counts and the held-back estimate shipped. The bound was not measured | [usability TERM-2](../docs/legacy/xc/backlog-usability.md#term-2--progress-for-the-parts-that-are-slow-today--p1--s) |
| TERM-3 | Try the output with a screen reader. | Orca reads progress and errors sensibly. | P1 | S | partial: plain progress and CI detection shipped. The Orca pass was not done | [usability TERM-3](../docs/legacy/xc/backlog-usability.md#term-3--accessible-output--p1--s) |
| DD7.1 | Use xc for everything for a month. | `xc note` records each fallback to another tool, and the log becomes stories. | — | — | open | [daily driver DD7.1](../docs/legacy/xc/backlog-xc.md#dd7--measured-daily-use), phase 7 |

### xct, the GNU tar port

Aim: scripts can swap GNU tar 1.35 for `xct`. Of 167 rows in the [option matrix](docs/xct-options.tsv), 142 have fixtures and 25 are still `preview`. The source gives no priority or size.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| XCT-2 | Finish argument parsing and messages. | Parser tests and reference runs agree on what is accepted, the exit status and the stream. | — | — | partial: some diagnostics and the full date grammar are left | [plan XCT-2](plan.md#epic-4--xct-as-a-gnu-tar-port) |
| XCT-3 | Finish the daily workflows. | Scripts for create, list, extract and compare swap in without changes. | — | — | partial: they work and have fixtures. The matrix's preview rows are left | [plan XCT-3](plan.md#epic-4--xct-as-a-gnu-tar-port) |
| XCT-4 | Finish records and metadata. | Both tools read each other's archives with the same structure and metadata. | — | — | partial: block positions in PAX multi-volume sets are left | [plan XCT-4](plan.md#epic-4--xct-as-a-gnu-tar-port) |
| XCT-5 | Finish incremental, multi-volume and tape modes. | Every matrix row is verified or has a published limit. | — | — | partial: left are incremental archives with name changes or `--one-top-level` (`xct/src/lib.rs:2000`), harder incremental multi-volume cases, and a real remote tape | [plan XCT-5](plan.md#epic-4--xct-as-a-gnu-tar-port) |
| XCT-6 | Gate changes against GNU tar. | The suite gates changes, and no supported feature has an unexplained difference. | — | — | partial: the fixtures run in CI. Some warnings and the preview rows are left | [plan XCT-6](plan.md#epic-4--xct-as-a-gnu-tar-port) · [current limits](docs/xct-compatibility.md) |
| XC-N4 | Decide on GNU tar's security patches. | A written decision, and fixtures for absolute names, `--one-top-level` and folder entries. | P1 | S | new | Ubuntu's tar 1.35 changed these cases (CVE-2025-45582, CVE-2026-5704). The root [plan.md](../plan.md), near line 385, calls the question open, and no xc story covers it. |

### Contributors and CI

Aim: one definition of "CI passes", and a project outsiders can join.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| XC-N2 | Update the evidence test that EXT-1 made wrong. | `diagnostics.rs` and its snapshot expect `xc extract p.tar.gz -C e p/a.txt` to work. | P0 | S | done 2026-12-15: the case expects exit 0 and the snapshot an empty stderr | `tests/diagnostics.rs:78` still expects exit code 2. The daily driver backlog mentions this failure under MF3.4 and MF4.1, but no story owns it. Found by reading; the test was not run. |
| XC-N3 | Restore the CI checks lost in the move to one repository. | CI runs clippy with `--no-default-features`, the check that keeps CLI crates out of xc-core, rustdoc with warnings as errors, the bzip3 comparison, the Linux bundle smoke test and `cargo semver-checks`. | P1 | S | new | The old workflow (`abe2e6ea:xc/.github/workflows/ci.yml`) had them. `.github/workflows/ci.yml` does not. The root plan.md records only the semver check as left out, because it needs `v*` tags. `docs/api-stability.md:41` still says the semver check runs. |
| DEV-1 | Write CONTRIBUTING.md. | A newcomer goes from clone to a passing `cargo test` on fresh Arch and Ubuntu with only that file. | P0 | S | open | [usability DEV-1](../docs/legacy/xc/backlog-usability.md#dev-1--contributingmd--p0--s) |
| DEV-2 | Give each chore one command. | The CI workflow calls the same tasks. | P1 | S | partial: a small `justfile` exists. CI does not use it | [usability DEV-2](../docs/legacy/xc/backlog-usability.md#dev-2--one-command-for-each-chore--p1--s) |
| DEV-3 | Make the inner loop fast. | `just test-fast` takes under 30 s; a cached CI run is at least twice as fast. | P1 | S | partial: CI caches builds. Left: `test-fast`, nextest groups and the timing report | [usability DEV-3](../docs/legacy/xc/backlog-usability.md#dev-3--a-fast-inner-loop--p1--s) |
| DEV-4 | Pin the development environment. | The interoperability suite runs in the devcontainer with nothing skipped but RAR creation. | P2 | S | open | [usability DEV-4](../docs/legacy/xc/backlog-usability.md#dev-4--a-reproducible-dev-environment--p2--s) |
| DEV-5 | Snapshot everything users see. | A wording change shows as a diff, and the same cases are the documented examples. | P0 | S | partial: help, listings and errors have snapshots. Left: summaries, `--json`, terminal frames, and using the cases as examples | [usability DEV-5](../docs/legacy/xc/backlog-usability.md#dev-5--snapshot-tests-for-everything-users-see--p0--s) |
| DEV-6 | Add the files a public project needs. | Changelog, security policy, templates, and a first release cut from the changelog. | P1 | S | open | [usability DEV-6](../docs/legacy/xc/backlog-usability.md#dev-6--project-hygiene-for-a-public-repository--p1--s) |
| DEV-8 | Publish a documentation site. | Every page in `docs/` is in the navigation, and a broken link fails the build. | P2 | S | open | [usability DEV-8](../docs/legacy/xc/backlog-usability.md#dev-8--a-documentation-site--p2--s) |

## Decisions for the owner

| Question | Options, and what the sources suggest |
|---|---|
| Is under 0.100 CPU-seconds per GB the right target for manifests? (MF1.2, MF2.2, LIB-7) | Measured 0.498 for a 20 GiB incompressible file. [performance.md](docs/performance.md) puts hashing the archive and the members at 0.577 on one core, so the target looks out of reach for data that does not compress. Keep it, set one per kind of data, or hash less by default. No source suggests an answer. |
| What does `xc FILE` do? (USE-4, DD3.2) | USE-4 extracts an archive and compresses a folder. DD3.2 shows `info` and the listing, with `-x` and `-c` to act. This file follows DD3.2 because it is newer and writes nothing by surprise. |
| May xc write ZipCrypto? (ENC-2) | ENC-2 says never. `--encrypt zipcrypto` shipped with a warning. Remove it, or change the rule. |
| The Rust post-quantum recipient (PQ2.1) | Upstream, a small suite crate, or a fork. PQ1 now uses upstream's `age::pq` (0.13.0), and it passes both ways with Go age 1.4. Confirm. |
| The ML-KEM library (CR1.2) | `aws-lc-rs`, `libcrux` or RustCrypto. Suggested: `aws-lc-rs`, which ML-DSA already uses. The `age` crate brings RustCrypto's `ml-kem` through `hpke`, so using it settles the choice for recipients. |
| Padding on by default for `.age` (PQ5.2) | Suggested: yes, with buckets at most 19% larger. |
| Classical recipients (PQ2.3) | Suggested: warn by default, and refuse with `require-pq`. |
| A CNSA 2.0 profile | Suggested: not now. age defines ML-KEM-768 only, and a private recipient would break stock recovery. |
| xc's scope next to xxbackup | Suggested: xc does single archives. No dedup store, schedules or retention. |
| The shape of the streaming layer (LIB-1 and on) | A module in xc-core, as assumed, or a separate crate. See the [open questions](plan-library.md#open-questions). |
| The default zstd frame size, and how to split big members (LIB-2, LIB-5) | 4 MiB, to be measured. PAX continuations, or numbered segment members. xxbackup owns the second one. |
| Should `xct` follow the security patches in Ubuntu's tar 1.35? (XC-N4) | Follow them, or match the original 1.35. The root [plan.md](../plan.md) calls it open. |
| Is INT-4 still wanted? | The root [plan.md](../plan.md) (MONO-7) retires the C++ xs, which is the only user. If that stands, drop INT-4. |
| The crate name on crates.io (PKG-2, SCR-6) | `xc` is probably taken. No name is suggested. |
| Is +1.4% at level 19 acceptable for seekable tar.zst? (SEEK-1) | The target was 1%. Accept it, or use larger frames at high levels. |
| Which of [xxtract's](../apps/xxtract/plan.md) larger wishes belong in xc? | Job priority, recovery records (PAR2), locking an archive, volume names, WIM, and options per format such as method and dictionary. None has an xc story. Pause is LIB-15. |

Three earlier questions are settled by shipped code: signatures are Ed25519 with ML-DSA-65 and SLH-DSA as an option, manifests live in a sidecar plus a hidden frame in `.tar.zst`, and the default hash is BLAKE3.

## Done

- **Foundations (FND-1 to FND-3, CORE-1 to CORE-4).** One repository, the architecture records, the workspace split, safe walking and extraction, atomic publishing.
- **First commands and formats (XC-1 to XC-6, PROG-1 to PROG-3).** create, list and extract; the tar family, ZIP, 7z, RAR reading and RAR creation through RARLAB; progress bars.
- **First release checks (REL-1 to REL-3, XCT-1).** The fixture matrix, resource measurements, a local Linux package, the xct option inventory.
- **Engine API (API-1 to API-5, API-7 to API-9).** Jobs, thread safety, cancellation, events, typed errors, receipts, capability queries, the worker process.
- **Browsing (BRW-1, BRW-3, BRW-4, BRW-7, BRW-8).** Entry details, the folder tree, previews, quick detection, nested archives.
- **Extracting a selection (EXT-1, XS-3).** Members and globs on the command line, and `--skip-existing`.
- **Everyday use (UX-1 to UX-7).** Clear errors, help with examples, progress everywhere, sensible destinations, conflict policies, default names, short forms.
- **Looking inside (VIEW-1 to VIEW-5).** Long listings, `info`, `cat` and `view`, the pager, `xc browse`.
- **Workflows (FLOW-1, FLOW-3 to FLOW-8, FLOW-10).** Verified and split backups, pipes and HTTPS, release tarballs, convert and recompress, data sets, `grep` and `cat --tail`, `add`, `rm` and `mv`, ZIP passwords.
- **Terminal and settings (TERM-1, TERM-4 to TERM-7, CFG-1 to CFG-3, PKG-3).** Quiet and verbose, summaries, interrupts, grouped warnings, colour, the config file, environment variables, thread and memory limits, completions and man pages.
- **Manifests (MF1.1, MF1.4 to MF1.6, MF2.1, MF2.3).** The documented format, manifests for any archive, edits that keep them current, `--checksum`, more hashes on request, verified random reads.
- **Verification (MF3.1 to MF3.4).** `xc verify` for archives and trees, export for `b3sum`, `sha256sum` and `mtree`, checks during extraction. The macOS run was never done.
- **Signatures (MF4.1 to MF4.5).** Hybrid signatures, signing keys, trusted signers, signing while creating, optional SLH-DSA. The macOS run was never done.

## Not planned

- The graphical app itself. That is [xxtract](../apps/xxtract/plan.md).
- Snapshots, schedules, retention or a dedup store. That is [xxbackup](../apps/xxbackup/plan.md).
- Creating RAR archives without RARLAB's program, or shipping that program.
- Creating self-extracting archives.
- Writing the read-only formats (ISO, deb, rpm, cab and others).
- Disk images (DMG, VHD, VMDK) as a full format. FLOW-9 opens what libarchive can.
- Mounting archives as a filesystem.
- `xc unzip` and `xc untar` as extra names. The hint is enough.
- Self-updating binaries. Releases and package managers do this.
- Telemetry.
- A private encryption format, or recipients that stock `age` can't open.
