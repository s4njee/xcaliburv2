# xc backlog: the daily driver, sealed and accounted for

xc already has four backlogs and a plan. [plan.md](../../../xc/plan.md) is `xct` parity with GNU tar.
[backlog.md](backlog.md) is the engine for a GUI. [backlog-usability.md](backlog-usability.md)
makes xc friendly, [backlog-features.md](backlog-features.md) covers what sets it apart, and
[backlog-xs.md](backlog-xs.md) is what xs-rs needs. [plan-library.md](../../../xc/plan-library.md) is the
library layer for xxbackup.

This backlog sits above them, with two aims:

1. **xc as the daily driver.** The one archive command on every machine, used dozens of times a
   day. It replaces `tar`, `zip` and `unzip`, `7z`, `unrar`, `pigz`, `sha256sum` and `b3sum` in
   habits, aliases and scripts. Most of the pieces are already stories elsewhere; the DD epics
   gather them, set a bar and add what is missing.
2. **Archives that stay secret and provable for decades.** Encryption that a future quantum
   computer cannot open, and manifests that say exactly what an archive holds. They can be checked
   with stock tools, and signed so that a reader knows who made the archive. This is new work: the
   PQ, MF and CR epics.

**Why post-quantum, and why now.** An archive is the textbook target for "harvest now, decrypt
later". Someone who copies an encrypted backup today can keep it until a quantum computer can
break the key exchange that protected it. X25519, RSA and every other classical public-key scheme
fall to that computer. Symmetric ciphers with 256-bit keys (AES-256, ChaCha20) do not.

So a file encrypted today to a classical public key has a shelf life. One encrypted to a
post-quantum key, or under a strong passphrase alone, does not. The standards are settled:
- **NIST:** FIPS 203 (ML-KEM), FIPS 204 (ML-DSA) and FIPS 205 (SLH-DSA), all August 2024.
- **age:** age v1.3 adds hybrid ML-KEM-768 + X25519 recipients (`age1pq1…`) to the format that
  xxbackup already uses for recovery with stock tools.

**How to read it:**

- **Groups.** **DD** epics make xc a daily driver. **PQ** epics are post-quantum encryption.
  **MF** epics are manifests and hashing. **CR** is the review and testing that both crypto groups
  need before anyone trusts them.
- **IDs.** An epic has an ID (`PQ2`) and a goal. Each story has an ID (`PQ2.3`), a user story,
  sometimes a why, and the condition for done.
- **References.** Stories already written elsewhere are referenced by their IDs, not repeated:
  `ENC-1`, `VER-4` and `PLT-1` from backlog.md, `FLOW-10` and `PKG-1` from backlog-usability.md,
  `SPD-3` and `USE-1` from backlog-features.md, `LIB-7` and `LIB-19` from plan-library.md. An epic
  says which of them it gathers.
- **Rules that hold for every story here:**
  - **Recoverable with stock tools.** Anything xc writes can be opened, checked and verified
    without xc: `age` 1.3 or later, `tar`, `zstd`, `b3sum`, `sha256sum`, `minisign`. This is
    xxbackup's first rule too.
  - **No home-made cryptography.** xc composes standard constructions from reviewed libraries.
    It never designs a cipher, a KEM combiner or a signature format of its own.
  - **Secrets follow ENC-3 and FLOW-10.** A `Secret` type zeroized on drop; never in argv, the
    environment, logs, events or errors; prompted without echo, or read from a file or a file
    descriptor.

---

## Where things stand (2026-12-11)

| Area | Today | Missing |
|---|---|---|
| Platforms | Linux x86-64; static bundle | macOS (PLT-1), arm64, static libarchive (PLT-2), Windows (PLT-4), package managers (PKG-2) |
| Speed | Seekable tar.zst compresses in parallel; about 3.8 GB/s on one repetitive file | gzip, bzip2 and xz on one thread; extraction on one thread (SPD-3); many small files are slow |
| Passwords | ZIP AES and ZipCrypto through libarchive; password from a TTY, a file or a descriptor (FLOW-10) | 7z and RAR decryption (ENC-1), 7z creation with AES (ENC-2) |
| Public-key encryption | None. LIB-19 plans *reading* xxbackup's age parts | Everything in PQ1–PQ8 |
| Checksums | `--checksum` writes `ARCHIVE.sha256` over the whole archive; `xc verify` checks it; `--verify` re-reads after create | Per-member digests (VER-4, LIB-7), manifests, signatures, verifying an extracted tree |
| Crypto crates in the workspace | `blake3`, `sha2`, `aws-lc-rs` (pinned for rustls), `ring`, `zeroize` | ML-KEM in an age recipient, ML-DSA, minisign |
| Suite | xxbackup plans age with X25519 recipients and minisign | A post-quantum path that xxbackup can adopt from xc (PQ2, MF4) |

---

## The bar

| Measure | Target |
|---|---|
| Install on Linux and macOS, x86-64 and arm64 | one command, no system libarchive or locale needed |
| Extract a `.tar.zst` of 100,000 small files to NVMe | faster than `tar -xf` (SPD-3) |
| Create `.tar.gz` | within 1.2× of `pigz` wall time on 8 cores |
| Create and encrypt `.tar.zst.age` to a post-quantum recipient | under 5% slower than the same archive unencrypted, at 1 GB/s |
| `xc cat` one member of a 10 GiB `.tar.zst.age` | under 1 s; reads under 1% of the file |
| Manifest while creating | in the same pass, under 10% of one core per GB/s (the LIB-7 target) |
| Stock recovery | `age -d` (1.3+) decrypts; `tar` and `zstd` extract; `b3sum -c` or `sha256sum -c` checks the extracted tree; `minisign -V` checks the classical half of a signature |
| Interop oracles in CI | Go `age` 1.3, `rage`, `minisign`, `b3sum`, `sha256sum`, `bsdtar` (mtree), alongside GNU tar, 7-Zip and Info-ZIP |
| A month of use | `tar`, `zip`/`unzip`, `7z`, `unrar`, `pigz`, `sha256sum` and `b3sum` are not called by hand or in the user's own scripts |

---

## DD: the daily driver

### DD1 · Runs everywhere I work

xc is only a daily driver if it is on every machine: the KDE workstation, the MacBook, the Pi,
servers and the Windows machine. Gathers PLT-1 to PLT-5, PKG-1 to PKG-4, XS-8, and ADR 0002.

**DD1.1 · macOS, arm64 and x86-64.**
- **Done when:** PLT-1 is finished, and the full test suite passes on Apple silicon in CI.

**DD1.2 · One binary with nothing to install beside it.**
As a user, a downloaded `xc` runs with no libarchive package and no UTF-8 locale installed.
- **Done when:** PLT-2 links libarchive and the codecs statically. Release builds for Linux (musl
  and glibc, x86-64 and arm64) and macOS pass the interoperability matrix.

**DD1.3 · Package managers.**
- **Done when:** PKG-2: Arch (AUR), Homebrew, a Debian package and `cargo binstall` each install
  `xc`, `xct`, man pages and completions.

**DD1.4 · Windows.**
- **Done when:**
  - PLT-4: create, list and extract work on Windows for every format.
  - Paths, long names and reserved names (`CON`, `aux.txt`) are handled with FLOW-2's rules.

### DD2 · As fast as the fastest tool for each job

Nobody keeps using a tool that is slower than the one it replaced. Gathers SPD-1 to SPD-3, CRT-3
and CMP-1 to CMP-3.

**DD2.1 · Parallel gzip.**
As a user, `xc create x.tar.gz` uses every core, as `pigz` does, and the output is a standard
gzip.
- **Done when:**
  - Blocks are compressed in parallel and joined into one gzip member, with a dictionary carried
    between blocks, as pigz does.
  - It runs within 1.2× of pigz.
  - `gzip -t` and GNU tar read the output.

**DD2.2 · Parallel xz and bzip2.**
- **Done when:** xz uses liblzma's multi-threaded encoder within the memory budget (CFG-3), and
  bzip2 compresses blocks in parallel. Both are checked by the reference tools.

**DD2.3 · Parallel extraction.**
- **Done when:** SPD-3, measured on 100,000 small files and on a few large ones, against `tar -xf`
  and `bsdtar`.

**DD2.4 · Small files are not the bottleneck.**
As a user archiving a `node_modules` tree, the walk and metadata calls keep up with the encoder.
- **Done when:** walking and stat-ing run ahead of the writer on a thread pool, in a stable order
  for reproducible archives (CRT-6). The "4096 small files" benchmark in docs/performance.md is
  at least 4× faster.

### DD3 · One command for every archive chore

Everyday archive work goes beyond create, list and extract: change, convert, search, compare,
split. Most of it is in other backlogs. This epic makes sure it all reaches the command line, with
one set of rules.

| Chore | Story | Command |
|---|---|---|
| Convert or recompress | CRT-5, FLOW-5 | `xc convert a.zip a.tar.zst` |
| Change an archive in place | CRT-4, FLOW-8 | `xc add`, `xc rm`, `xc mv` |
| Search inside | USE-1 | `xc grep PATTERN a.tar.zst` |
| Compare two archives | USE-2 | `xc diff a b` (fast with manifests, MF6.1) |
| Split and join | FMT-1 | `xc create --split 4G`, `xc extract a.7z.001` |
| Open anything | FLOW-9 | `xc open FILE` |
| Undo an extraction | USE-6 | `xc undo` |

**DD3.1 · Every chore in the table exists and shares the rules.**
- **Done when:**
  - Each command has the same progress, conflict policies, `--json` output, exit codes and
    confinement as `create` and `extract`.
  - Each command works on encrypted archives (PQ1) by asking for the key once.
  - Each command keeps the archive's manifest current (MF1.5).

**DD3.2 · Verbs I don't have to look up.**
As a user, `xc FILE` does the obvious thing: list an archive, extract it with `-x`, or compress a
plain file with `-c`.
- **Done when:** USE-4, and `xc FILE` on an archive shows `info` and the first screen of the
  listing.

### DD4 · Part of the desktop

On a desktop, archives are opened from the file manager, not the terminal. backlog.md's GUI is the
full answer. This epic is the lighter integration a daily driver needs before that.

**DD4.1 · Extract and compress from the file manager.**
As a desktop user, right-clicking offers "Extract here", "Extract to folder", "Compress to
.tar.zst" and "Compress and encrypt".
- **Done when:**
  - Service menus are shipped for Dolphin and Nautilus, and Quick Actions for Finder.
  - They run `xc` with `--progress=json`, and a small notifier shows progress and the result.
  - Passwords and keys are asked for through the desktop's own prompt (pinentry or the
    platform's dialog), never on a command line.

**DD4.2 · The default handler.**
- **Done when:**
  - `xc doctor --desktop` registers xc for the archive MIME types it reads, and says which
    handler it replaced.
  - "Open" on a `.tar.zst.age` asks for the key, then browses or extracts it.

**DD4.3 · Downloaded content stays marked.**
- **Done when:** EXT-8: extracted files keep the macOS quarantine mark, and the Windows
  zone identifier, of the archive they came from.

### DD5 · Downloads I can trust

Much of a day's archive traffic comes from the web: releases, data sets, attachments. They
should be checked before they are unpacked. Gathers FLOW-3, EXT-4 and TRUST-2.

**DD5.1 · Check what I was told to expect.**
As a user, `xc extract release.tar.gz --expect sha256:9f2c…` refuses to extract unless the
archive matches. `--sums SHA256SUMS` finds the archive's line in a sums file.
- **Done when:**
  - The digest is computed while reading, so there's no second pass.
  - Nothing is published to the destination before it matches: staging through EXT-3.
  - BLAKE3, SHA-256 and SHA-512 lines in `sha256sum`/`b3sum` formats are accepted.

**DD5.2 · Check who made it.**
As a user, `xc extract release.tar.zst --sig release.tar.zst.minisig --by KEY` checks the
signature before extracting.
- **Done when:** this shares MF4's verification code. A missing or bad signature fails with exit
  code and message distinct from a bad digest.

**DD5.3 · Straight from a URL.**
As a user, `xc extract https://…/x.tar.zst -C out` streams the download, and `xc list` on a
seekable archive reads only the index through HTTP ranges.
- **Done when:** this builds on docs/remote-archives-xc.md. DD5.1 and DD5.2 apply. The archive is
  never written to disk unless `--keep` is given.

### DD6 · Untrusted archives can't hurt me

A daily driver opens archives from strangers many times a day. Confinement exists. This epic
finishes the defence in depth. Gathers SEC-1, SEC-2, EXT-4, TRUST-1 and TRUST-2.

**DD6.1 · Every reader fuzzed.**
- **Done when:** SEC-1 covers every reader, plus the age header parser and the manifest parser
  (CR1.3). Fuzzing runs nightly, and crashes become fixtures.

**DD6.2 · Extraction in a sandbox.**
As a user, the code that parses an untrusted archive can't touch anything but its destination,
even if it has a bug.
- **Done when:**
  - Extraction of untrusted input runs in the `xc worker` process (API-9), restricted on Linux
    with Landlock to the destination and the archive, and seccomp to the calls it needs.
  - macOS uses the platform sandbox where possible.
  - A test proves that a worker which tries to open `~/.ssh` is refused.

**DD6.3 · Limits by default.**
- **Done when:** EXT-4 and TRUST-2: ratio, size, entry-count and depth limits are on by default.
  The `info` output shows the limits, and a refusal names the limit and the flag that raises it.

### DD7 · Measured daily use

**DD7.1 · A dogfood month.**
As the owner, I use xc for every archive task for a month, and every fallback to another tool is
written down.
- **Done when:**
  - `xc note "TEXT"` appends to a friction log in the suite's state folder.
  - The month ends with the log turned into stories, and the bar's last row checked by searching
    shell history.

**DD7.2 · A performance scoreboard.**
- **Done when:**
  - `bench/` runs the bar's speed rows against `tar`, `pigz`, `bsdtar`, `7z`, `age` and `b3sum`
    on the benchmark corpora.
  - Results are kept in `bench/results/`, and CI fails on a 15% regression in the tar.zst and
    tar.gz rows.

---

## PQ: post-quantum encryption

### What it protects, and what it doesn't

| Threat | Protected | How |
|---|---|---|
| Someone copies the archive today and attacks it with a future quantum computer | Yes, with a post-quantum recipient or a passphrase | ML-KEM-768 + X25519 wraps the file key; ChaCha20-Poly1305 encrypts the payload (age) |
| The same, for an archive encrypted to a classical recipient (X25519, SSH key) | **No** | PQ2.3 warns; PQ6 rewraps future copies, but not the copies already taken |
| A guessable passphrase | No | PQ3.5 measures the passphrase and refuses weak ones unless told |
| Tampering, truncation or reordering of the encrypted file | Yes, detected | age authenticates every 64 KiB chunk and marks the last one |
| Learning member names, sizes and contents | Yes, all inside the envelope | Unlike ZIP AES, which leaves names in the clear (PQ8.2) |
| Learning the archive's total size | Partly | Padding to buckets (PQ5.2) |
| Who made the archive | Not by encryption | Signatures on manifests (MF4) |
| Malware on the machine with the key | No | Out of scope |

### PQ1 · Encrypted archives that stock age opens

Encryption is an envelope around any archive xc writes, in the age format, so recovery never needs
xc. The tar family becomes `.tar.zst.age`. ZIP and 7z can be wrapped as well. Gathers LIB-19 and
extends it to writing.

**PQ1.1 · The suffix chooses encryption.**
As a user, `xc create backup.tar.zst.age project/ -r KEY` writes an age-encrypted `.tar.zst`.
- **Done when:**
  - `.age` after any supported suffix wraps that format.
  - `--encrypt` with `--format` does the same for stdout.
  - The archive is published only when complete, as today.
  - `age -d -i key.txt backup.tar.zst.age | tar --zstd -x` restores it, in a CI test with Go
    `age` 1.3.

**PQ1.2 · Detected on read.**
As a user, `xc list`, `info`, `cat`, `extract` and `test` open an age file whatever its name, and
ask for the key.
- **Done when:**
  - The age header (`age-encryption.org/v1`) is detected by content.
  - `xc info` shows the recipient types (`mlkem768x25519`, `X25519`, `scrypt`) without the key,
    as `age-inspect` does.
  - A wrong key is `WrongPassword`, never "corrupt".

**PQ1.3 · Passphrase archives.**
As a user, `xc create notes.tar.zst.age notes/ --passphrase` encrypts with a passphrase alone.
- **Done when:**
  - age's scrypt recipient is used, alone in the file as age requires.
  - The passphrase comes from the TTY, `--passphrase-file` or `--passphrase-fd` (FLOW-10).
  - The scrypt work factor follows age's default, and can be raised with a flag.
  - Go `age -d` opens the file with the same passphrase.

**PQ1.4 · Several recipients.**
As a user, one archive can be opened by any of my keys, my laptop's and the offline backup key.
- **Done when:**
  - `-r` repeats, and `-R FILE` reads a recipients file in age's format.
  - Each recipient can decrypt alone.
  - age's rule is enforced: post-quantum and classical recipients never share a file (PQ2.3).

**PQ1.5 · ASCII armour for mail and paste.**
- **Done when:** `--armor` writes age's PEM armour, readable by `age -d`, and is refused above
  16 MiB with a hint.

**PQ1.6 · No plaintext on disk, ever.**
As a user, encrypting or decrypting never leaves plaintext in temp files, the index cache or
thumbnails.
- **Done when:**
  - Staging for an encrypted output holds only ciphertext.
  - Extraction stages under the destination, which is the plaintext's home anyway.
  - The browse index cache (docs/browsing.md) stores no names or sizes for encrypted archives
    (PQ5.3).
  - A test scans `TMPDIR` and the cache after each encrypted command and finds no member name or
    content.

### PQ2 · Post-quantum by default

A key that xc makes is post-quantum. A file that xc encrypts to a public key is post-quantum
unless the user insists otherwise, and is told what that costs.

**PQ2.1 · age's hybrid recipient, in Rust.**
As xc, I read and write age's `mlkem768x25519` recipient (`age1pq1…` recipients,
`AGE-SECRET-KEY-PQ-1…` identities) byte for byte as Go `age` 1.3 does.
- **Why:** Go age has it since v1.3. There is no sign yet that `rage` or the Rust `age` crate
  does. Forks that offer "post-quantum age" use other parameters (ML-KEM-1024, or the old Kyber
  draft) and are not compatible.
- **Done when:**
  - The recipient is implemented from age's specification, on a reviewed ML-KEM library (CR1.2):
    upstream in `rage` if its maintainer agrees, otherwise in a small crate of the suite's with
    the same API.
  - Files written by Go age 1.3 decrypt, and files written by xc decrypt with Go age 1.3, in both
    directions with many sizes.
  - The specification's test vectors pass.

**PQ2.2 · Keys are post-quantum when made.**
- **Done when:** `xc key new` (PQ3.1) makes a hybrid identity by default. `--classic` makes an
  X25519 one, with a warning that names the harvest-now risk.

**PQ2.3 · Classical recipients are a choice, not an accident.**
As a user, encrypting to an X25519 key or an SSH key warns that the archive will not stay secret
against a future quantum computer. Mixing classical and post-quantum recipients is refused.
- **Done when:**
  - The warning appears once per command, with `--classic-ok` to silence it.
  - `[encrypt] require-pq = true` in `xc.toml` turns the warning into a refusal.
  - Mixing is refused with age's reason: a classical recipient would undo the post-quantum
    protection of the others.

**PQ2.4 · Crypto-agile without being clever.**
As a maintainer, swapping ML-KEM libraries, or adding a recipient type age adds later, touches
one module.
- **Done when:** recipient types sit behind one trait, with the type string from the header as
  the only switch. No algorithm choice is hard-coded in the CLI.

### PQ3 · Keys a person can live with

Post-quantum recipients are about 2,000 characters long. Nobody types them, and a key lost is an
archive lost. This epic makes keys manageable.

**PQ3.1 · Make, list and show keys.**
As a user, `xc key new [NAME]` makes an identity, `xc key list` shows mine, and `xc key show NAME`
prints its recipient.
- **Done when:**
  - Identities live in the suite's data folder (x-config), mode 0600, one file each in age's
    format.
  - Each has a short fingerprint (`xc:7f3a-91c2`) shown everywhere a key is named.
  - `--json` gives everything to scripts.

**PQ3.2 · Identities protected at rest.**
As a user, my identity file is useless to someone who copies my disk.
- **Done when:**
  - `xc key new --protect` encrypts the identity file itself with a passphrase (age scrypt), as
    `age-keygen | age -p` does.
  - xc asks for the passphrase once per command, or once per session with PQ3.4.
  - Go age can still use the protected file.

**PQ3.3 · Recipients by name.**
As a user, `-r laptop`, `-r backup-offline` or `-r team` names keys instead of pasting them.
- **Done when:**
  - `xc key add-recipient NAME age1pq1…` saves another person's recipient with a fingerprint
    check.
  - A name can stand for a list.
  - `[encrypt] recipients = ["laptop", "backup-offline"]` in `xc.toml` gives defaults.
  - A per-directory `.xc-recipients` file (age's recipients-file format) applies below it, as
    `.gitignore` does.

**PQ3.4 · The OS keyring unlocks keys.**
As a desktop user, my identity's passphrase is in the Secret Service, the macOS Keychain or the
Windows Credential Manager, behind my login.
- **Done when:** `xc key protect --keyring NAME` stores the passphrase there, and xc reads it
  without prompting while the session is unlocked. Headless runs fall back to the prompt or
  `--identity-fd`.

**PQ3.5 · Passphrases worth having.**
- **Done when:**
  - New passphrases are scored with an estimator (zxcvbn-style).
  - Under about 80 bits xc refuses unless `--weak-ok` is given, saying how long a guess would
    take.
  - `xc key passphrase` suggests a six-word diceware phrase from a bundled list.

**PQ3.6 · Back up a key, on paper.**
As a user, I can keep my offline key in a drawer.
- **Done when:**
  - `xc key export NAME --paper` prints the identity as text with a checksum per line, plus a QR
    code (when it fits) and an instructions sheet naming Go age 1.3 for recovery.
  - `xc key import --paper` reads it back and verifies every line.

**PQ3.7 · Hardware keys, honestly.**
As a user with a YubiKey or a TPM, I can use it, and I know what it protects.
- **Why:** age's hardware plugins (YubiKey PIV, TPM, Secure Enclave) use classical curves, and
  age refuses to mix them with post-quantum recipients in one file.
- **Done when:**
  - xc supports age plugins for protecting the *identity at rest* (PQ3.2 with a plugin instead of
    a passphrase), so the archive stays post-quantum.
  - Using a plugin recipient on an archive directly needs `--classic-ok` (PQ2.3).
  - docs/encryption.md explains the difference.

### PQ4 · Encryption keeps xc's speed and seeking

Encryption must not undo seekable tar.zst. age encrypts in independent 64 KiB chunks with
counter nonces, so any chunk can be decrypted on its own. xc uses that.

**PQ4.1 · Seekable through the envelope.**
As a user, `xc cat backup.tar.zst.age docs/a.md` and `xc browse` on a 10 GiB encrypted archive
decrypt only the chunks that hold the seek table, the index and the member.
- **Done when:**
  - The age reader maps plaintext offsets to chunks, so the seekable-zstd reader runs on top of it
    unchanged.
  - The bar's `xc cat` row is met.
  - Every chunk read is still authenticated, and the final-chunk flag is checked whenever the end
    is read.

**PQ4.2 · Parallel encryption.**
- **Done when:**
  - Chunks are encrypted on the same thread budget as the zstd frames.
  - Encrypting adds under 5% to wall time at 1 GB/s on 8 cores (the bar).
  - Output is identical to single-threaded encryption with the same file key (a test fixes the
    key).

**PQ4.3 · Streams too.**
- **Done when:** `xc create - … --encrypt` and `xc extract - …` on an age stream work through
  pipes and SSH (FLOW-3) with bounded memory, and stdin streams need no seeking.

**PQ4.4 · Every format can be wrapped.**
As a user, `x.zip.age` and `x.7z.age` work, and browsing them seeks through the envelope to the
ZIP central directory or the 7z header.
- **Done when:** listing a 1 GiB `.zip.age` reads under 1% of it, and extraction works for every
  format xc writes.

### PQ5 · Leak as little as possible

An envelope hides contents, but sizes, timing and caches can still give things away.

**PQ5.1 · Nothing in the clear.**
- **Done when:** a test confirms that an encrypted archive's bytes contain no member name, size
  or timestamp outside the age header, whose only fields are recipient stanzas.

**PQ5.2 · Size padding.**
As a user, the encrypted file's size says little about what's inside.
- **Done when:**
  - `--pad` (default on for `.age`) pads the plaintext to the next of a set of buckets (for
    example powers of 2^(1/4), at most 19% larger) using valid tar end blocks.
  - The archive stays readable by stock `tar`.
  - `--no-pad` turns it off.

**PQ5.3 · Caches that know nothing.**
- **Done when:** encrypted archives are never indexed into the persistent browse cache. An
  in-memory index lives only for the command, or for the session in the worker (API-9).

**PQ5.4 · Secrets out of swap and core files.**
- **Done when:**
  - File keys and identities live in zeroized, `mlock`ed buffers where the OS allows it.
  - Core dumps are turned off for the process while it holds a key (`prctl` on Linux).
  - The ENC-3 leak test is extended to file keys and identities.

### PQ6 · Rekey and migrate

Recipients change: a laptop is retired, a colleague leaves, or an archive made with an X25519 key
should become post-quantum.

**PQ6.1 · Add or remove recipients without re-encrypting.**
As a user, `xc rekey big.tar.zst.age --add -r new --remove old` rewrites only the header.
- **Done when:**
  - The file key is unwrapped with any identity I hold, rewrapped for the new recipient set, and
    the header MAC is recomputed. The payload is untouched and published atomically.
  - A 100 GiB archive rekeys in under a second plus one copy if the filesystem can't reflink.
  - age's mixing rule holds.

**PQ6.2 · Classical to post-quantum.**
As a user, `xc rekey --to-pq` moves an X25519 or SSH-key archive to post-quantum recipients.
- **Why:** to be honest about it, a copy taken before the rekey is still classical. The rekey
  protects every copy made after it.
- **Done when:**
  - The header is rewrapped for PQ recipients only.
  - Because the file key was exposed to the classical scheme, `--fresh-key` re-encrypts the
    payload under a new file key. It is the default, with `--header-only` as the fast option.
  - The output says which of the two was done.

**PQ6.3 · From ZIP and 7z passwords to age.**
- **Done when:** `xc convert secret.zip secret.tar.zst.age -r me` decrypts with the ZIP password
  and re-encrypts, with nothing written in plaintext (PQ1.6). The same works for 7z.

**PQ6.4 · Whole folders.**
- **Done when:** `xc rekey DIR --recursive` processes every age archive under DIR, reporting each
  one, and stops on the first failure unless `--keep-going` is given.

### PQ7 · Archives inside the suite

**PQ7.1 · xxbackup's parts become post-quantum.**
As the owner, xxbackup can encrypt its parts to post-quantum recipients by using xc-core.
- **Done when:**
  - xc-core exposes the age envelope and the PQ recipient as a `Filter` (LIB-19's shape, now
    read and write).
  - xxbackup's `SEC-1` story can switch to hybrid recipients with a fixture repository restored by
    Go age 1.3.

**PQ7.2 · Encrypted transfers with xs-rs.**
- **Done when:** `xs-rs` can ask xc for an encrypted archive stream (XS-5's progress included) so
  that a copy to an untrusted host is post-quantum encrypted end to end.

### PQ8 · ZIP and 7z passwords done right

Password-protected ZIP and 7z are everywhere, and many daily archives must be ZIPs. This finishes
ENC-1 and ENC-2 and adds what a daily driver needs.

**PQ8.1 · ENC-1 and ENC-2 finished.**
- **Done when:** 7z AES-256 with encrypted headers can be read and written, ZIP AES-256 can be
  written, and RAR5 decryption works where a licensed path exists (ENC-1's caveat). The fixtures
  from 7-Zip, Info-ZIP and WinZip pass.

**PQ8.2 · Say what ZIP encryption leaves visible.**
As a user, creating an encrypted ZIP tells me that file names, sizes and dates stay readable, and
suggests `.7z` with header encryption or `.zip.age`.
- **Done when:** the note appears once per command, and `--quiet` or a config key silences it.

**PQ8.3 · Passwords are post-quantum too, if they're long.**
- **Done when:** docs/encryption.md says that AES-256 under a strong password is not weakened by
  quantum computers in a way that matters. Grover's search halves the effective key bits, and
  256-bit keys keep 128. The password strength check (PQ3.5) applies to ZIP and 7z passwords too.

---

## MF: manifests and hashing

A manifest is a list of what an archive holds: every member's path, type, size, mode, times, link
target and content digest, plus digests of the archive itself. With it, an archive can be checked,
compared, searched and signed without being read, and an extracted tree can be checked against it.
Today `--checksum` writes one SHA-256 for the whole archive. This epic goes from there to a full
account. Gathers VER-4, VER-5, LIB-7, LIB-14 and USE-2.

### MF1 · A manifest for every archive

**MF1.1 · The format, written down.**
As anyone, I can read docs/manifest.md and write a manifest parser without reading xc's code.
- **Done when:** the specification defines:
  - **Lines.** One header line with format version, hash algorithms, creation settings and archive
    digests, then one line per member, in archive order.
  - **Canonical JSON.** UTF-8, sorted keys, no floats, and paths as UTF-8 or as `base64:` for
    other bytes, so that the same tree always gives the same bytes.
  - **Versioning.** A version number and its rules.

  It is published with test vectors, and the parser is fuzzed (CR1.3).

**Status — Complete (2026-12-11).** The [version 1 specification](../../../xc/docs/manifest.md),
streaming parser and byte vector are in the repository. Three parser tests passed,
and the seeded AddressSanitizer fuzz target completed 20,000 runs.

**MF1.2 · Written while creating, in the same pass.**
As a user, `xc create x.tar.zst src/ --manifest` hashes every member as it is written and the
archive as it is published, with no second read.
- **Done when:** this builds on LIB-7's taps. The bar's overhead row is met. Sparse files are
  hashed over their logical content, as `b3sum` sees them.

**Status — In progress (2026-12-11).** Named, unsplit tar creation can write a
BLAKE3 manifest through the archive and member taps. A system-call trace read
exactly 4 MiB of source payload for a 4 MiB input and found zero archive
reads. Stock `b3sum` matched the logical sparse-file and archive digests.
On a Ryzen 9 7950X, alternating release-build runs with and without `--manifest`
at the default zstd level on tmpfs added a median **0.082 CPU-seconds/GB** over
seven pairs for a 4 GiB sparse file, and **0.215 CPU-seconds/GB** over five
pairs for a 2 GiB incompressible file. The target is 0.100, so performance
acceptance remains open for incompressible data. The distribution build
showed the same split under concurrent load. The core suite, the new create
tests, and GNU tar sparse interoperability passed.

The archive, member, and existing SHA-256 checksum writers now use the
shared `xc_core::stream::tap` adapters. The
[reproducible benchmark](../../../xc/bench/xc_manifest.py) checks both manifest digests
with stock `b3sum`. In a follow-up with 1 GiB of incompressible input, five
pairs measured a median 0.301 CPU-seconds/GB before reusing the tar copy
buffer and 0.264 after. Each build produced byte-identical archives with
and without `--manifest`. The updated copy buffer reduced a 4 MiB test from
64 reads to 16, with zero archive-stage reads. A subsequent two-worker
release run under concurrent load measured 0.152 CPU-seconds/GB for sparse
input and 0.759 for incompressible input. Interleaved single-worker runs
also exceeded the target for both fixtures, with wide trial-to-trial variation.

**MF1.3 · Where the manifest lives.**
As a user, the manifest travels with the archive and doesn't clutter it.
- **Done when:**
  - A sidecar `x.tar.zst.manifest` is always written.
  - For `.tar.zst`, a copy is also embedded in a skippable zstd frame beside the seek table, which
    `zstd`, `tar` and other readers pass over.
  - For `.age` archives, the embedded copy is inside the envelope (MF5).
  - Other formats get the sidecar only. The archive's listing never shows a manifest member.

**Status — In progress (2026-12-11).** Named tar archives and shards write
sidecars. Seekable `.tar.zst` archives also embed the same records in a
skippable frame and retain a terminal seek table. Stock zstd and GNU tar
read the output, and upstream zstd's seekable decoder read ranges across
frame boundaries. ZIP, 7z and RAR sidecars cover the staged archive and
its stored members. Encrypted ZIP sidecars contain only outer facts.
Embedding inside `.age` awaits the age envelope and MF5.1 integration.

**MF1.4 · Manifests for archives xc didn't make.**
As a user, `xc manifest x.zip > x.zip.manifest` writes a manifest for any archive xc reads.
- **Done when:** this works for every readable format, in one pass, and agrees with a manifest
  written at creation for the same archive.

**Status — Complete (2026-12-11).** `xc manifest` reads the archive from
its path or stdin and writes canonical JSONL. Traces of independently
created ZIP and tar.gz archives confirmed one forward read of each source,
and stock `b3sum` matched their archive and member digests. Seekable
decoders use a temporary copy. Regression tests cover agreement with
creation sidecars, GNU and PAX sparse files, executable-prefixed ZIPs,
encrypted ZIP outer facts, and read-only containers. All 195 CLI tests,
the ZIP password tests, and the man-page and completion checks passed.

**MF1.5 · Edits keep it true.**
- **Done when:**
  - `xc add`, `rm`, `mv` and `convert` (DD3) update the manifest.
  - A converted archive's member lines are identical to the source's: same contents, same
    digests. Only the archive-level digests change.

**Status — Complete (2026-12-11).** Archive edits refresh the manifest and
any existing SHA-256 sidecar. Rewritten `.tar.zst` archives embed an exact
copy of the manifest. `convert` and `recompress` validate the input manifest,
carry forward byte-identical member records, and reject a destination format
that would change those records. Tests cover PAX tar recoding, ZIP ownership,
input and sidecar path conflicts, and restoration of prior sidecars after a
failed archive rename. The final run passed all 230 `xc-cli` unit and
integration tests in the selected suites.

**MF1.6 · `--checksum` grows up.**
- **Done when:**
  - `--checksum` keeps writing `ARCHIVE.sha256`, unchanged, for existing scripts.
  - `--manifest` becomes the documented way, and `[create] manifest = true` makes it the default.
  - docs/backups.md and docs/release-archives.md are updated.

**Status — Complete (2026-12-11).** Named archives honor `manifest = true` in
`[create]`, with command-line and environment overrides. `--checksum` retains
the same SHA-256 sidecar format and works alongside manifests. The backup and
release examples ran successfully against the built CLI, and stock `sha256sum`
accepted the legacy sidecar. The final run passed 246 `xc-cli` tests, including
the configuration, help, man-page, and completion checks.

### MF2 · The right hashes

**MF2.1 · BLAKE3 by default, others on request.**
As a user, manifests use BLAKE3. `--hash sha256`, `sha512` or `sha3-256` add or replace it, and
several can be computed in one pass.
- **Why:**
  - BLAKE3 runs at several GB/s per core and parallelises large files. `b3sum` checks it.
  - SHA-256 is what most published sums use.
  - SHA-512 and SHA3-256 are for policies that require them.
  - All give at least 256-bit digests. A quantum search for a preimage still costs about 2^128
    work, so none needs replacing for quantum computers.
- **Done when:** each digest matches `b3sum`, `sha256sum`, `sha512sum` and `sha3sum` on the
  fixtures. Throughput per algorithm is in docs/performance.md.

**Status — Complete (2026-12-11).** `xc create` and `xc manifest` accept
comma-separated or repeated `--hash` values. BLAKE3 remains the starting
default, and archive edits and conversions preserve the recorded hash set.
All four reference tools matched archive and member digests for tar, tar.gz,
tar.zst, ZIP, 7z, RAR, and sharded tar.zst fixtures with sparse members. A
trace verified one forward read of the tar.gz source with all four selected.
Single-core throughput is in [the performance notes](../../../xc/docs/performance.md#manifest-hash-throughput).
The final run passed 249 CLI tests and 69 core tests.

**MF2.2 · Large files are hashed in parallel.**
- **Done when:** a member over 64 MiB is hashed with BLAKE3's multithreaded tree mode within the
  thread budget. The bar's overhead row holds for one 20 GiB file.

**Status — In progress (2026-12-11).** BLAKE3 members above 64 MiB use
bounded Rayon tree updates and share the configured worker budget with
seekable zstd. Serial and parallel runs produced byte-identical archives,
and stock `b3sum` matched the member and archive digests for both 20 GiB
fixtures. All 321 selected CLI and core tests passed. The measured CPU
overhead was 0.4976 seconds/GB for incompressible input and 0.1258 for sparse
input against the 0.100 target. The performance gate remains open.
[Measurement details](../../../xc/docs/performance.md#20-gib-members-with-parallel-blake3)

**MF2.3 · Verified random reads.**
As a user, `xc cat` of one range of a huge member can be checked without reading the whole member.
- **Done when:**
  - `--hash blake3 --outboard` stores a BLAKE3 outboard tree (as `bao` does) for members over a
    threshold, in the manifest's extension area.
  - `xc cat --verify` checks the ranges it reads against it.

**Status — Complete (2026-12-11).** The manifest records grouped BLAKE3
outboards for regular members larger than 64 MiB. Verified ranges and tails
use sidecar or embedded proofs, and a failed check releases no bytes for
that member. A 4 KiB request in a 128 MiB plain tar member read 64 KiB of
payload, or 132,113 archive bytes including a cold index scan. A 20 GiB
sparse member passed tail verification through its embedded manifest.
The sparse range, corruption, and rewrite integration test passed on Linux
and arm64 macOS. [Format and usage](../../../xc/docs/manifest.md#verified-range-reads)

### MF3 · Check anything against a manifest

**MF3.1 · Check an archive.**
As a user, `xc verify x.tar.zst` checks the archive against its manifest, and says which member
is bad.
- **Done when:**
  - Archive digests are checked first, which is fast. Then, with `--members`, every member is
    read and checked, with the bad ones named by path (LIB-14's damage map).
  - Exit codes and `--json` follow SCR-1 and SCR-2.
  - The existing `.sha256` check stays as the fallback when there's no manifest.

**Status — Complete (2026-12-11).** `xc verify` checks the archive digest
before the optional member pass. It accepts detached and embedded manifests
and falls back to `.sha256` when neither exists. Linux integration tests
cover duplicate member names, ZIP CRC errors, and seekable Zstandard
damage to a payload frame or a member header. The verifier checks later
readable members and names unreadable ones. The tests also validate the
versioned JSON report and script exit codes. SSH to the arm64 MacBook
returned no route to host during this story's verification.
[Usage](../../../xc/docs/manifest.md#verifying-an-archive) · [JSON schema](../../../xc/docs/verify.schema.json)

**MF3.2 · Check an extracted tree.**
As a user, `xc verify --tree restored/ x.tar.zst.manifest` tells me whether a restore is exact:
missing, extra and changed files, and whether modes, times or links differ.
- **Done when:**
  - This generalises VER-5 to manifests, so it needs no archive.
  - `--content-only` ignores metadata.
  - It works on trees restored by stock `tar`.

**Status — Complete (2026-12-11).** `xc verify --tree DIRECTORY MANIFEST`
reports missing, extra and changed paths, including stored ownership,
modes, modification times and link relationships. `--content-only` still
checks entry types, file digests and symbolic link targets. Linux tests
passed with GNU tar and bsdtar, including a replaced parent symlink and a
hardlink whose source path was reused later in the archive. A sparse
seekable tar.zst restored with GNU tar also passed using its detached
manifest after the archive was moved away. SSH to the MacBook returned
no route to host during verification.
[Usage and report schema](../../../xc/docs/manifest.md#verifying-a-restored-directory)

**MF3.3 · Stock tools can check it too.**
As a user without xc, I can verify a restored tree with tools I already have.
- **Done when:**
  - `xc manifest --export b3sum`, `--export sha256sum` and `--export mtree` write files that
    `b3sum -c`, `sha256sum -c` and `mtree -f` (or `bsdtar`) accept.
  - The sidecar comes with a README line saying so.
  - CI runs all three against extracted fixtures.

**Status — Complete (2026-12-11).** `xc manifest --export` produces BLAKE3
and SHA-256 checksum lists and an mtree specification from an archive or a
saved manifest with the required digest. The Linux fixture passed with the
Ubuntu 24.04 `b3sum` and NetBSD `mtree` packages and GNU `sha256sum`. All
three detected same-size content corruption. Tests cover non-UTF-8 paths
in SHA-256 and mtree exports and reject ambiguous names before writing.
The xc CI job installs and requires the stock verifiers for the fixture.
[README and commands](../../../xc/README.md#create) · [Portable verification details](../../../xc/docs/manifest.md#stock-verification-tools)

**MF3.4 · Extraction checks as it goes.**
- **Done when:**
  - With a manifest present, `xc extract` checks each member's digest while writing and refuses to
    publish a member that doesn't match, through EXT-3 staging.
  - `--no-verify` skips the check.
  - On by default when the manifest is signed (MF4).

**Status — Complete (2026-12-11).** `xc extract` checks every recorded
digest by default, using the detached manifest first and the embedded tar.zst
manifest when available. It publishes each file only after that file passes.
A failed check preserves an existing destination file. Tests cover selected
members, sparse holes, hardlinks, ZIP, piped zstd, and `--no-verify`.
Signature authentication is tracked in MF4. The Linux manifest, password,
and terminal tests passed. The broader XC run reproduced the existing
single-member diagnostics fixture failure. SSH to the MacBook returned
no route to host.
[Extraction verification](../../../xc/docs/manifest.md#verifying-during-extraction)

### MF4 · Signed manifests

A digest proves an archive is the same as when its manifest was written. It doesn't say who wrote
either: docs/backups.md says as much today. Signing the manifest gives authenticity, for releases,
backups and anything handed to someone else.

**MF4.1 · Hybrid signatures.**
As a user, `xc sign x.tar.zst --key me` signs the manifest with Ed25519 and with ML-DSA-65, and
both must verify.
- **Why:**
  - Ed25519 alone falls to a quantum computer, and an archive's signature should outlive its
    signer's keys.
  - ML-DSA alone is new, with less history.
  - Requiring both means an attacker must break both. The Ed25519 half is written in minisign's
    format, so stock `minisign -V` checks it today.
- **Done when:**
  - The manifest's digest is signed. The two signatures go in `x.tar.zst.manifest.sig`, with the
    Ed25519 half also in `.minisig`.
  - `xc verify` requires both by default.
  - ML-DSA uses a reviewed library (CR1.2) and passes NIST's test vectors.

**Status — Complete (2026-12-11).** `xc sign ARCHIVE --key PREFIX`
writes both signatures to `.manifest.sig` and the Ed25519 signature to
`.manifest.minisig`. `xc verify --key PREFIX` requires both signatures
against the supplied public keys before checking the archive or restored
tree. Stock Minisign accepted the Ed25519 half. The AWS-LC implementation
passed 25 NIST key-generation cases and three signature-verification cases.
The Linux tests also passed with a password-protected stock Minisign key
and an xsum-generated ML-DSA key. The broader suite reproduced the
existing single-member diagnostics fixture failure. SSH to the MacBook
returned no route to host.
[Signing and verification](../../../xc/docs/manifest.md#signing-a-manifest)

**MF4.2 · Signing keys beside encryption keys.**
- **Done when:**
  - `xc key new --sign NAME` makes a signing key pair, separate from encryption identities and
    managed by PQ3's commands: storage, protection, keyring, paper backup.
  - `xc key show --sign` prints the public half to publish.

**Status — Complete (2026-12-11).** `xc key new --sign NAME` stores a
named Ed25519 and ML-DSA-65 pair in the signing namespace with mode 0600.
`xc key show --sign NAME` publishes both public keys in a bundle that
XC and stock Minisign can read. Named keys work with `xc sign` and
`xc verify`. The signing key commands support age passphrase protection,
system keyring enrollment, and paper export and import with per-line
checksums and a QR code. Go age 1.3.1 and XC opened each other's protected
key files. ZBar decoded the paper record. An isolated Linux Secret Service
test verified both later-process unlock and rollback after failed enrollment.
The macOS Keychain code type-checked for Apple silicon. SSH returned no route
to host for the runtime check.
[Managed signing keys](../../../xc/docs/manifest.md#signing-a-manifest)

**MF4.3 · Trusted signers.**
As a user, `xc verify` knows which signers I trust for what, as `known_hosts` does for SSH.
- **Done when:**
  - `xc key trust NAME PUBKEY [--for PATTERN]` records a signer, optionally only for archive
    names matching a pattern.
  - Verification names the signer, and an unknown signer is a distinct failure with the key's
    fingerprint.

**Status — Complete (2026-12-11).** `xc key trust NAME PUBKEY [--for PATTERN]`
registers the published signing bundle. `xc verify` and `xc verify --tree`
report the trusted name and fingerprint in terminal and JSON output. An
unknown signer returns 8 and an out-of-scope signer returns 9. Version 2
signatures authenticate the original archive basename. A scoped rule checks
both the original and presented names. Version 1 signatures still work with
an explicit key or an unscoped trust entry. All 62 selected Linux tests
passed, including stock Minisign interoperability and the archive and tree
verification regressions. SSH to the MacBook returned no route to host.
[Trusted signers](../../../xc/docs/manifest.md#trusting-a-signer)

**MF4.4 · Sign while creating.**
- **Done when:** `xc create … --manifest --sign me` signs in the same run, and release mode
  (`--reproducible`, docs/release-archives.md) writes the archive, manifest, signatures and a
  `SHA256SUMS` that existing users can check.

**Status — Complete (2026-12-11).** `xc create … --sign KEY` stages the
manifest and both signatures before publishing the archive. With
`--reproducible --sign`, it also writes `SHA256SUMS` covering the archive,
manifest, and both signatures. Signed overwrites check for concurrent
changes before publishing and roll back sidecars on a publication error.
On Linux, 92 selected tests passed and one existing resource-limit stress
test was skipped by default. A release from tracked Git files verified with
`sha256sum`, `shasum`, stock Minisign, and `xc verify --members`. The
MacBook was unreachable over SSH, so macOS runtime verification is pending.
[Signed release workflow](../../../xc/docs/release-archives.md#sign-and-publish-a-release)

**MF4.5 · Conservative signatures for the long haul.**
As an archivist, I can add an SLH-DSA signature, which rests only on hash functions.
- **Done when:** `--sign-also slh-dsa` adds a FIPS 205 signature. It is slower and larger, and
  stays optional.

### MF5 · Manifests for encrypted archives

An encrypted archive's manifest must not give away what encryption hides, but its storage
integrity should still be checkable without the key.

**MF5.1 · Two layers.**
As a user, `xc verify backup.tar.zst.age` without the key checks that the file is intact; with the
key it checks every member.
- **Done when:**
  - The sidecar of an encrypted archive holds only outer facts: the ciphertext's size and digests.
    `b3sum -c` checks those with no key.
  - The member manifest lives inside the envelope, embedded as in MF1.3.

**MF5.2 · Digests that can't be matched from outside.**
As a user, someone with my decrypted manifest but not my files can't confirm that I hold a known
file by its hash.
- **Done when:**
  - Member digests inside an encrypted archive are keyed BLAKE3, with a key derived from the
    archive's file key using BLAKE3's key-derivation mode.
  - `--plain-hashes` uses unkeyed digests when the user wants to compare with public sums.
  - The manifest header says which mode is in use.

**MF5.3 · Signed and encrypted.**
- **Done when:** a signature covers the inner manifest and the outer digest together, so neither
  can be swapped. Signatures verify before decryption where they can, so a tampered file is
  refused before any plaintext is produced.

### MF6 · Manifests at work

**MF6.1 · Instant diffs.**
As a user, `xc diff a.tar.zst b.tar.zst` compares two archives by their manifests in
milliseconds, without reading payloads.
- **Done when:** USE-2 uses manifests when both archives have them and falls back to reading
  otherwise. The output lists added, removed, changed, renamed (same digest, new path) and
  metadata-only changes.

**MF6.2 · Which archive has this file?**
As a user, `xc find --hash FILE ~/archives/` tells me which archives hold a file with the same
contents, and under which path.
- **Done when:** sidecar and embedded manifests under the folder are read, never payloads, with a
  result in under 1 s for 1,000 archives. `--name GLOB` searches by path the same way.

**MF6.3 · A catalogue of my archives.**
- **Done when:**
  - `xc catalog DIR` writes one index of every manifest under DIR (archive, size, members, total
    size, signer, date).
  - It is updated incrementally by mtime.
  - `xc find` uses it when present.

**MF6.4 · Duplicate report.**
- **Done when:** `xc manifest --dupes x.tar.zst` lists members with identical digests and the space
  they waste, a hint for CMP-2 (dedup).

---

## CR: crypto that holds up to review

### CR1 · Before anyone trusts it

The PQ and MF epics are only worth something if the cryptography is boring, standard and
checked. Nothing in PQ or MF4 is called stable until this epic is done.

**CR1.1 · A threat model and a crypto page.**
- **Done when:**
  - docs/encryption.md states, in one page, what each layer protects and what it doesn't:
    - the PQ threat table, expanded;
    - every algorithm, its standard and the library that provides it;
    - the stock-tool recovery path for each kind of archive.

**CR1.2 · Libraries chosen on evidence.**
As the owner, the ML-KEM, ML-DSA, SLH-DSA and hash implementations are chosen for review history,
constant-time code and maintenance, not convenience.
- **Done when:**
  - Each candidate is compared in an ADR: `aws-lc-rs` (already pinned in the workspace, with a
    FIPS-validated module; check its ML-KEM and ML-DSA exposure), `libcrux` (formally verified
    ML-KEM), and RustCrypto's `ml-kem`, `ml-dsa` and `slh-dsa` (pure Rust).
  - The choice is recorded with versions pinned in the workspace, and `cargo deny` checks
    advisories.

**CR1.3 · Known answers and fuzzing.**
- **Done when:**
  - NIST's ACVP vectors for ML-KEM-768, ML-DSA-65 and SLH-DSA, age's specification vectors and
    BLAKE3's official vectors run in CI.
  - The age header parser, recipient stanzas, the manifest parser and the signature parser are
    fuzzed (DD6.1).

**CR1.4 · Interop oracles, as for GNU tar.**
- **Done when:**
  - CI encrypts and decrypts in both directions with Go `age` 1.3 and `rage` for every recipient
    type each supports.
  - It verifies with `minisign`, `b3sum`, `sha256sum`, `sha512sum` and `mtree`.
  - Any tool missing from the runner fails the job instead of skipping it.

**CR1.5 · An outside review.**
- **Done when:** someone other than the author reviews PQ1, PQ2, PQ4, MF4 and MF5 against
  docs/encryption.md. Findings are fixed or recorded before release notes call encryption stable.
  Until then, `xc --version` and the help mark encryption as a preview.

---

## Order of work

| Phase | Epics and stories | At the end of it |
|---|---|---|
| 1. Manifests | MF1, MF2.1, MF2.2, MF3.1, MF3.3, CR1.1 | Every new archive has a BLAKE3 manifest; stock tools can check restores |
| 2. The envelope | PQ1, CR1.2, CR1.3 (age vectors), PQ5.1, PQ5.4 | `.tar.zst.age` with passphrase and X25519, opened by Go age 1.3 |
| 3. Post-quantum | PQ2, PQ3.1 to PQ3.3, PQ3.5, CR1.4 | Hybrid ML-KEM keys by default, named recipients, both directions with Go age 1.3 |
| 4. Speed and seeking | PQ4, PQ5.2, PQ5.3, DD2.1, DD2.2 | Encrypted archives as fast and as seekable as plain ones; gzip at pigz speed |
| 5. Signatures | MF4, MF5, MF3.2, MF3.4, DD5.1, DD5.2 | Signed, verified releases and backups; checked downloads |
| 6. Everywhere | DD1, DD2.3, DD2.4, DD4, DD6.2, PQ3.4, PQ3.6, PQ3.7 | xc on every machine, in the file manager, sandboxed, with keyring and paper keys |
| 7. The rest | DD3, DD5.3, DD7, PQ6, PQ7, PQ8, MF2.3, MF6, CR1.5 | Rekeying, suite integration, diffs and search by manifest; the dogfood month; encryption called stable |

Phase 1 needs no keys and helps at once, so manifests come first. Phases 2 and 3 are split so the
envelope can be proven with age's existing recipient types before the new one goes in.

---

## Decisions for the owner

| Question | Options | Suggested |
|---|---|---|
| Encryption format | age envelope / a format of xc's own / OpenPGP | age: stock recovery, a public specification, post-quantum since v1.3, and already xxbackup's choice |
| The Rust `mlkem768x25519` recipient | Upstream into `rage` / a small suite crate / a fork such as anubis-age | Upstream if accepted, else a suite crate; never a fork with other parameters |
| ML-KEM and ML-DSA library | `aws-lc-rs` / `libcrux` / RustCrypto | Decide in CR1.2. Prefer `aws-lc-rs` if it covers both, since it is already in the tree |
| Signatures | Ed25519 only (minisign) / ML-DSA only / hybrid / add SLH-DSA | Hybrid Ed25519 + ML-DSA-65, both required; SLH-DSA optional (MF4.5) |
| Where manifests live | Sidecar / embedded skippable frame / a visible member | Sidecar always, plus embedded for `.tar.zst` and inside `.age`; never a visible member |
| Default hash | BLAKE3 / SHA-256 / both | BLAKE3; SHA-256 added in release mode and on request |
| Padding on by default for `.age` | Yes / no | Yes, with buckets at most 19% larger |
| Classical recipients | Warn / refuse by default | Warn by default; `require-pq` in config to refuse |
| A CNSA 2.0 profile (ML-KEM-1024, ML-DSA-87, SHA-384) | Support / don't | Not now: age defines ML-KEM-768 only, and inventing a recipient breaks stock recovery |
| xc's scope next to xxbackup | xc does single archives; xxbackup does repositories | Keep it: no dedup store, schedules or retention in xc |
