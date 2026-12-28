# xxbackup — plan

An enterprise backup system for Linux, written in Rust, at feature parity with **restic** and
**borg**, with one rule neither of them keeps: **every backup is stored as plain, multipart tar
archives with BLAKE3 manifests, so it can be restored with stock tools (`tar`, `zstd`, `age`,
`b3sum`) long after this program stops being maintained.**

It is built on the owner's two engines, **xc** (archive engine: tar records, codecs, confined
extraction, jobs/events/questions) and **xs** (parallel rsync work-alike: fast tree scanning, a
pipelined wire protocol, ssh/iroh/UDP transports), and its GPUI desktop app uses the same
**Dark** preset as **xxplorer**.

> **For agents.** This file is the single source of truth for scope, architecture and order of
> work. It is written to be usable with no other context. Start with §0, then work the milestone
> marked current in §11. Each story in §10 says what to build, what to reuse, which engine calls
> it needs, and when it is done. **The repository format (§4) is the product.** Everything else
> can be rewritten; a format mistake that ships is forever.

---

## 0. Quick start for any agent

| What | Where (relative to `xcalibur/xxbackup/`) |
|---|---|
| This plan | `plan.md` |
| Repository format v1 | [Specification](docs/format.md), copied as `XXBACKUP-FORMAT.md`, [schemas](docs/schema/) and [recovery template](docs/RECOVERY.md) |
| UI design (source of truth for look) | `design/` — read `design/README.md` first (§5) |
| Design tokens | `design/theme/xxplorer-dark.css` and `crates/xb-ui/src/theme.rs` override the canvas defaults in `design/ds/blackbird/components/bundle.css` |
| The archive engine (`xc-core`) | `../../xc/` in the xcalibur workspace |
| xc contract docs | `../../xc/docs/integration.md`, `jobs.md`, `events.md`, `errors.md`, `worker.md`, `api-stability.md`, `adr/` |
| The sync engine (`xs-engine`, `xs-rs`, `xs-wire`, `xs-helper`, `xs-blast`) | `../../xs/` in the xcalibur workspace (`../../xs/rs/` holds the Rust port) |
| xxtract plan (sister app: conventions, port map, Blackbird → GPUI mapping) | `../xxtract/plan.md` |
| xxplorer (code to port: theme, CSD, widgets, list view, job UI) | `../../xxplorer/` in the xcalibur workspace |
| mkit (GPUI component kit) | `third_party/mkit/` after `scripts/fetch-mkit.sh` |
| restic / borg parity matrix | §2 |
| Engine gaps (what xc and xs must grow) | §7 |
| Epics and user stories | §10 |
| Milestones | §11 |
| Open questions / decision log | §12 / §13 |

From `xxbackup/` in a fresh xcalibur checkout, use the Linux GUI build prerequisites
in the [shared CI workflow](../../.github/workflows/ci.yml) and run

```bash
just build
just check
just test
```

Without `just`, build and test the same ten packages with Cargo

```bash
cargo build --locked -p 'xb-*' -p 'xxbackup*'
cargo test --locked -p 'xb-*' -p 'xxbackup*'
```

Cargo fetches mkit automatically. For a separate source checkout, run
`./scripts/fetch-mkit.sh` (optional, requires Git and Python 3.11+).

Host: CachyOS (Arch), Linux 7.3, KDE Plasma on Wayland, Rust 1.100.1 (edition 2024).

### 0.1 Working agreement (applies to every story)

- Work the current milestone (§11). Ideas outside it go to §12, not into code.
- **The format is frozen by tests, not by intent.** Any change that alters bytes written to a
  repository needs a format-version decision in §13, an updated `docs/format.md`, and new golden
  repositories (FMT-7). The doomsday suite (FMT-6) must stay green on every commit.
- **Every object in a repository is write-once.** Nothing is ever modified in place; deletion
  happens only in prune (RET-2). This is what makes append-only servers and S3 Object Lock work.
- **Only `xb-ui` and `xxbackup-desktop` may depend on GPUI/mkit.** Every other crate is headless
  and tested.
- **The engine decides, the GUI asks** (xc backlog rule, applied here too). The GUI and CLI are
  thin frontends over `xb-core` jobs; neither reimplements backup, restore or retention logic.
- **Archive behaviour belongs to xc, transport behaviour to xs.** If xxbackup needs a tar, codec
  or extraction feature, it is an xc story (§7.1); a scanning or wire feature is an xs story
  (§7.2). Interim code that stands in for one lives behind a trait and is tagged
  `// interim until xc <ID>` or `// interim until xs <ID>`.
- Filenames are bytes (`OsStr`/`PathBuf`, raw bytes in the format); never `to_str().unwrap()`.
- Secrets (passphrases, repository keys, cloud credentials) travel only as a `Secret` type that
  zeroizes on drop and has no `Debug`/`Display`; never in argv, env dumps, logs or crash reports.
- Keep exact GPUI versions and the mkit git revision in the root Cargo manifest. Use workspace
  paths for xc and xs. Bump a pin in its own change.
- Code ported from xxplorer/xxtract starts with a provenance line:
  `// Ported from xxplorer crates/xx-ui/src/csd.rs @ <rev>; keep in step.`
- Run `just check` (rustfmt and Clippy for all targets with `-D warnings`), `just test` and
  `just build` for all xxbackup packages. For format changes run `scripts/doomsday.sh` once
  FMT-6 lands. For UI changes compare a screenshot against the artboard (§9.4). Report what
  you ran and what you could not check.
- Record decisions in §13 with a date.

---

## 1. Product definition

### 1.1 Goal

Back up servers and workstations to any mix of local disks, SSH hosts and object storage, with
deduplication, compression, encryption, immutability and verified restores, managed from a
desktop app or a fleet console, and **leave behind repositories that a stranger with GNU tar can
restore in 2046**.

### 1.2 Principles (the backup best practices this product enforces, not just allows)

1. **3-2-1-1-0.** Three copies, two media, one offsite, one immutable or offline, zero errors on
   the last verification. The dashboard scores every plan against it (GUI-2) and the onboarding
   wizard sets it up by default (GUI-9).
2. **Recoverable without us.** Open formats only: POSIX pax tar, Zstandard (RFC 8878), age
   (age-encryption.org/v1), BLAKE3, JSON Lines, minisign. Every repository carries its own spec
   and recovery guide. CI proves stock-tool recovery on every commit (FMT-6).
3. **A backup is not done until it is verified.** Content hashes end to end; scheduled `check`
   with data reads; scheduled restore drills that actually extract and compare (RES-8).
4. **Assume the client is compromised.** Backup clients get append-only credentials; deletion
   and prune run from a separate trusted role (SEC-5); object lock makes history immutable for a
   retention window (STO-3).
5. **Encrypt by default, escrow by policy.** Client-side encryption on every non-local
   repository; recovery keys printed at setup and escrowed per organisation policy (SEC-2).
6. **Consistent, not just copied.** Filesystem snapshots (btrfs, ZFS, LVM) and application hooks
   (databases) so a backup is a point in time (BAK-9, BAK-10).
7. **Silence is a failure.** A plan that has not succeeded within its RPO raises an alert, even
   if nothing ran (DMN-8).
8. **Least surprise in restore.** Restore never writes outside its destination (xc's confined
   extraction), never overwrites without a policy, and can always dry-run.

### 1.3 Users and entry points

| User | Entry point |
|---|---|
| Workstation owner | `xxbackup-desktop`: onboarding wizard, dashboard, browse and restore |
| Sysadmin | `xxbackup` CLI (restic-like command set, `--json` everywhere), `xxbackupd` daemon, TOML plans |
| Backup operator (enterprise) | Desktop app connected to the fleet console: hosts, policies, alerts, reports |
| Auditor | Read-only console role, audit log, compliance reports, signed snapshot manifests |
| Future stranger | `XXBACKUP-FORMAT.md` and `RECOVERY.md` in the repository, stock tools |

### 1.4 Non-goals (v1)

- Windows and macOS agents (Linux first, as xc; the format is OS-neutral, so they are additive).
- Bare-metal / disk-image backup and boot media (block devices can be backed up as files with
  `--read-special`, BAK-7; full system imaging is §12).
- A web console (the fleet console's UI is the GPUI desktop app; a web UI is §12).
- Backing up SaaS (M365, Google Workspace), hypervisor-level VM snapshots (vSphere CBT,
  Proxmox): §12.
- Reading restic or borg repositories (import is through `borg export-tar` / `restic dump`
  piped into `xxbackup import-tar`, FMT-8).

---

## 2. Feature parity matrix (restic 0.18 / borg 1.4 & 2.0 → xxbackup)

✓ = parity story, ★ = beyond both. "Story" is the §10 ID that delivers it.

| Capability | restic | borg | xxbackup | Story |
|---|---|---|---|---|
| Init repository, config, format version | `init` | `init`/`rcreate` | `init` | FMT-4, STO-1 |
| Content-defined chunking, dedup across hosts and snapshots | ✓ | ✓ | ✓ FastCDC for large files, whole-file dedup below the threshold | BAK-2 |
| Compression (off/auto/max), per-repo levels | ✓ zstd | ✓ lz4/zstd/zlib/lzma, auto | ✓ seekable zstd, auto skip of incompressible data | FMT-3 |
| Client-side authenticated encryption | ✓ AES-256 + Poly1305 | ✓ AES-OCB / ChaCha20-Poly1305 | ✓ age (X25519 / scrypt / plugins) | SEC-1 |
| Multiple keys, add/remove/passwd | `key` | `key` | `key` | SEC-2 |
| Paper/QR key export | — | `key export --paper/--qr-html` | ✓ recovery kit PDF + QR | SEC-2, GUI-9 |
| Hardware keys (YubiKey/TPM), KMS | — | — | ★ age plugins, Vault/KMS | SEC-2, SEC-8 |
| Backup files, stdin, `--files-from`, command output | ✓ | ✓ `--content-from-command` | ✓ | BAK-6, BAK-8 |
| Excludes: patterns, file of patterns, caches, if-present, larger-than, one-file-system | ✓ | ✓ (+ pattern styles `sh:`/`re:`/`pp:`) | ✓ gitignore syntax + `re:` | BAK-6 |
| Metadata: xattrs, ACLs, SELinux, sparse, hardlinks, devices, numeric ids | partial | ✓ | ✓ (via xc's tar records) | BAK-7 |
| Files cache (skip unchanged by inode/ctime/size/mtime) | ✓ | ✓ modes | ✓ modes | BAK-1 |
| Parallel scanning | partial | — | ★ xs's getdents64/statx thread pool | BAK-1, XS-1 |
| Checkpoints / resumable backup | implicit | checkpoint archives | ✓ checkpoint manifests | BAK-5 |
| Dry run, estimate | `--dry-run` | `--dry-run` | ✓ with size/dedup estimate | BAK-11 |
| Tags, host, parent selection | ✓ | archive names/comments | ✓ | BAK-12 |
| List snapshots, filter by host/tag/path/time | `snapshots` | `list`/`rlist` | `snapshots` | RES-1 |
| `ls`, `find` across snapshots | ✓ | `list`, — | ✓ backed by a catalog | RES-2 |
| `diff` two snapshots | ✓ | ✓ | ✓ | RES-3 |
| Restore with include/exclude, verify, sparse, overwrite policies, delete extras | ✓ | `extract` | ✓ through xc's confined extractor | RES-4 |
| `dump` file or directory (as tar/zip) | ✓ | `export-tar` | ✓ tar/zip/7z/tar.zst via xc | RES-5 |
| FUSE mount with per-snapshot and per-file-version views | ✓ | ✓ | ✓ | RES-6 |
| Stats (restore size, raw size, dedup ratio) | ✓ | `info` | ✓ | RET-6 |
| Forget/retention policy (last/hourly/daily/weekly/monthly/yearly/within/tags, group-by) | ✓ | `prune` | ✓ | RET-1 |
| Prune with repack thresholds | ✓ `--max-unused` | `compact` | ✓ two-phase, object-lock aware | RET-2 |
| Check structure / read data / data subset | ✓ | ✓ `--verify-data` | ✓ + scheduled scrubbing | RET-3 |
| Repair index / snapshots / packs | ✓ | `check --repair` | ✓ self-describing parts make index rebuild exact | RET-4 |
| Copy snapshots between repositories | `copy` | `transfer` | `copy` + continuous replication | RET-5, XS-4 |
| Rewrite snapshots to drop files | `rewrite` | `recreate` | ✓ | RET-7 |
| Locks, stale lock removal | `unlock` | `break-lock`, `with-lock` | ✓ | RET-8 |
| Backends: local, SFTP, REST server, S3, B2, Azure, GCS, Swift, rclone | ✓ | local, ssh (`borg serve`) | ✓ via OpenDAL + `xxbackup serve` | STO-* |
| Append-only server, restrict-to-path | rest-server `--append-only` | `serve --append-only --restrict-to-path` | ✓ | STO-5, SEC-5 |
| S3 Object Lock / immutable retention | — | — | ★ | STO-3 |
| Cold storage classes (Glacier, Archive tiers) | partial | — | ★ with restore requests | STO-8 |
| Bandwidth limits, retries, backoff | ✓ | ✓ `--upload-ratelimit` | ✓ | STO-8 |
| NAT-traversing peer-to-peer repository access | — | — | ★ iroh via xs-helper | XS-3 |
| Import/export tar | `dump --archive tar` | `import-tar`/`export-tar` | ★ native: the repository *is* tar | FMT-8 |
| JSON output for every command | ✓ | ✓ `--json`/`--log-json` | ✓ | FD-7 |
| Repository format readable without the program | — | — | ★ the headline | FMT-1..7 |
| Signed snapshots (tamper evidence) | — | — | ★ minisign | SEC-4 |
| Scheduler, daemon, notifications, RPO alerts | — (external) | — (borgmatic) | ★ built in | DMN-* |
| Restore drills (automatic test restores) | — | — | ★ | RES-8 |
| Desktop GUI | third-party | Vorta | ★ GPUI, xxplorer Dark | GUI-* |
| Fleet console, RBAC, SSO, audit, reports | — | — | ★ | FLT-* |
| Tape (LTO) export | — | — | ★ via xc's Linux tape support | STO-9 |

---

## 3. Technology decisions

### 3.1 Stack

| Layer | Choice | Why |
|---|---|---|
| Language | **Rust 2024**, toolchain 1.100.1, MSRV 1.100 | Same as xxtract/xxplorer; memory safety for a program that parses untrusted repositories |
| Tar records, codecs, confined extraction, job model | **xc-core** (workspace path) | Owner's engine; GNU/PAX/sparse/xattr/ACL/SELinux records, cap-std confined extraction, typed events, worker process |
| Tree scanning, wire framing, transports | **xs-engine / xs-wire / xs-helper / xs-blast** (workspace paths) | Owner's engine; parallel getdents64 + statx walker, pipelined framing, iroh NAT traversal, rate-based UDP |
| Hashing | **`blake3`** (SIMD, `rayon` for large files) | ~6 GB/s/core with AVX-512; tree mode parallelises big files; stock `b3sum` verifies |
| Chunking | **`fastcdc`** (FastCDC 2020, normalised chunking) | The current best CDC; same family as restic/borg's rolling-hash chunkers but faster |
| Compression | **`zstd`** with the zstd **seekable format** (independent frames + seek table in a skippable frame) | Stock `zstd -d` decodes it; xxbackup seeks to one file without reading the whole part |
| Encryption | **`age`** (rage) with X25519, scrypt and plugin recipients | Public spec, multiple independent implementations (Go `age`, Rust `rage`), STREAM chunking allows seeking |
| Signatures | **minisign** format (`minisign` crate) | Stock `minisign -V` verifies snapshot manifests |
| Storage | **Apache OpenDAL** (S3 & compatibles, Azure Blob, GCS, B2, SFTP, WebDAV, fs) + own local-fs and `xxbackup serve` backends | One maintained abstraction over every backend restic supports |
| Async | **Threads in the engine** (xc ADR 0004); **tokio only inside `xb-store`, the daemon's IPC and the console** | Pipeline stays simple and testable; network clients get async where they need it |
| Local catalog / cache | **SQLite** (`rusqlite`, bundled, WAL) | Snapshot catalog for find/browse/GUI; always derived, always rebuildable from the repository |
| Excludes | **`ignore`** / `globset` (ripgrep's crates) | gitignore semantics everyone knows |
| FUSE | **`fuser`** | Mount snapshots |
| GUI | **gpui-pre =0.3.5 + mkit**, xxplorer Dark | Sister apps' stack (xxtract §2.1) |
| Daemon IPC | JSON Lines over a Unix socket, versioned, polkit for privileged actions | Same framing style as xc's worker protocol; trivially scriptable |
| Fleet console | **axum** + **PostgreSQL** (`sqlx`), OIDC (`openidconnect`), agents over iroh or mTLS | Boring, proven server stack |
| Secrets on the desktop | **`oo7`** (Secret Service) | Same as xxtract §10 Q7 |
| Observability | **`tracing`**, OpenTelemetry OTLP, Prometheus text endpoint | Standard |
| CLI | **`clap`** v4 + completions/man (`clap_mangen`) | Same as xc |
| Testing | `proptest`, `cargo-fuzz`, `insta`, `nextest`, Docker images with stock tar/zstd/age/b3sum | Format correctness is proven with independent tools, like xc's GNU tar oracle |
| Supply chain | `cargo-deny`, `cargo-vet`, `cargo-auditable`, CycloneDX SBOM, reproducible release builds, minisign-signed releases | An enterprise backup tool is a high-value target |

### 3.2 Pins

[The workspace manifest](../../Cargo.toml) and [lockfile](../../Cargo.lock) own dependency
versions. [The toolchain](../../rust-toolchain.toml) pins Rust 1.100.1. Each xxbackup package
sets `edition = "2024"` and `rust-version = "1.100"` and uses xxplorer's per-package lints.

- `gpui-pre` and `gpui-pre-platform` are pinned to `=0.3.5`. The desktop enables Wayland
  and X11. The workspace carries xxplorer's Linux GPUI patch.
- mkit uses git revision `7843ec5964d357328c94771c454a4423a7ebf85f` with defaults off.
- `xc-core` (default features off) and `xs-wire` come from the sibling projects. The scanner
  lives in `xs-engine`. XS-1 still needs a public scanner API (§7.2).

### 3.3 Vendored sources (fetched, gitignored)

| Script | Clones | Pinned by |
|---|---|---|
| `scripts/fetch-mkit.sh` | `s4njee/mkit` → `third_party/mkit` | `workspace.dependencies.mkit.rev` read from `../../Cargo.toml` |

xc, xs and xxplorer are not fetched: they are sibling folders in the xcalibur workspace (xcalibur plan.md, MONO-3).

---

## 4. Repository format (v1)

This section is the design; `docs/format.md` (FMT-1) is the normative spec, written for a reader
who has never heard of xxbackup. Where they disagree, fix this section.

### 4.1 Design goals, in priority order

1. **Recoverable with stock tools.** POSIX `sh`, GNU tar ≥ 1.30 or bsdtar ≥ 3.5, `zstd`, `age` or
   `rage`, `b3sum`, `cat`, `cp`. No xxbackup code is needed to get every byte back.
2. **Verifiable with stock tools.** `b3sum --check` proves storage integrity (without keys) and
   restored-file integrity (after decryption).
3. **Deduplicated and incremental** like restic/borg, with every snapshot logically complete.
4. **Write-once objects** (append-only servers, Object Lock, WORM media).
5. **Fast for xxbackup**: random access to one file without reading a whole part; index rebuild
   without downloading data.

### 4.2 Layout

```text
<repo>/
  XXBACKUP-FORMAT.md                  the spec (plain text, never encrypted)
  RECOVERY.md                         step-by-step stock-tool recovery for THIS repo's settings
  config.json                         {format:1, repo_id, created, compression, encryption,
                                       chunking:{algo:"fastcdc-2020", min, avg, max, threshold},
                                       part_target_size, id_hash:"blake3"|"blake3-keyed"}
  keys/<key-id>.age                   the repository identity, wrapped for one recipient (§4.7)
  parts/<xx>/<part-id>.tar[.zst][.age]      data: one self-contained tar per object
  parts/<xx>/<part-id>.idx[.zst][.age]      sidecar copy of the part's trailer index
  snapshots/<snap-id>/
      snapshot.json[.age]             metadata: time, host, user, paths, tags, parent, program
                                      version, stats, the parts it needs with their BLAKE3
      manifest.jsonl.zst[.age]        one line per entry: path, metadata, BLAKE3, location
      files.b3[.age]                  `b3sum --check` list for the restored tree
      parts.b3                        `b3sum --check` list for the stored part objects (never encrypted)
      restore-kit.tar[.age]           restore.sh + NUL-separated member lists (§4.6)
      snapshot.sig[.age]              detached minisign signature over the stored commit (SEC-4)
  snapshots/<snap-id>.<sequence>.checkpoint.zst[.age]   immutable progress record (BAK-5)
  locks/<lock-id>.json                one immutable lease event (RET-8)
  pending-deletes/<prune-id>.json[.age]   two-phase prune ledger (RET-2)
```

- `<part-id>` is the lowercase hex BLAKE3 of the object's stored bytes, so `b3sum` of any part
  equals its name: every part is self-verifying without keys. `<xx>` is its first two hex digits.
- `<snap-id>` is `YYYYMMDDTHHMMSSZ-<16 hex random>`: sortable, and a human can find "the backup
  from Tuesday" by listing a directory.
- Writes go parts → idx → snapshot files → `snapshot.json` last. A snapshot exists only once
  `snapshot.json` exists (the commit point). Readers ignore incomplete snapshot directories;
  `check` reports them and prune removes them after the grace period.

### 4.3 Parts

- A part is one **POSIX pax tar** stream (xc's pax writer), capped at `part_target_size`
  (default 128 MiB, range 16 MiB–4 GiB; §12 Q5), including the index and end blocks.
  Only an indivisible standalone file may exceed the target in a part of its own.
  Members never span parts. Each decoded part is extractable on its own (`tar -xf part.tar`).
- **Whole-file members**: files below the chunking threshold (default 8 MiB) are stored as one
  member **under their real relative path** (`home/alice/report.odt`) with their real metadata
  (mode, uid/gid and names, mtime ns, xattrs as `SCHILY.xattr.*`, POSIX ACLs as `SCHILY.acl.*`,
  sparse maps as GNU sparse 1.0, symlinks, hardlinks within the part, devices, fifos). A plain
  `tar -xpf` of a part gives back real, usable files. The internal root `.xxb` is reserved.
  Normal snapshots escape that source component under `.xxb/u/` as specified in §4 of the spec.
- **Chunked members**: files at or above the threshold are cut by FastCDC (min 512 KiB, avg
  2 MiB, max 8 MiB) and each chunk is a member named `.xxb/c/<id>`. Reassembly is `cat` of the
  chunks in manifest order (restore kit does it).
- Every member carries a pax record `XXBACKUP.b3=<hex>` with the BLAKE3 of its content (stock tar
  ignores unknown pax keywords).
- The **last member** of every part is `.xxb/part.json`: the part's index (member name, header
  offset, data offset, length, b3, id). The decoded `.idx` is a byte-identical sidecar so an index
  rebuild never downloads data.
- **Directories** are written as members only when their metadata changed since the parent
  snapshot (the manifest always has all of them).

### 4.4 Layers on a part

Each layer is independently decodable by a stock tool, outermost last:

| Layer | Default | Stock tool | Notes |
|---|---|---|---|
| tar (pax) | always | `tar` | |
| zstd seekable | on (level 3, auto-skip incompressible) | `zstd -d` | frames every 1 MiB of input; seek table in a skippable frame that stock zstd ignores |
| age | on for every non-local repository | `age -d` / `rage -d` | STREAM 64 KiB chunks keep random access possible |

A repository may be created "purist" (`--compression=off --encryption=off`): parts are then
literal `.tar` files.

### 4.5 Manifest and BLAKE3 lists

- `manifest.jsonl.zst`: one JSON object per entry, sorted by raw path bytes. Paths are UTF-8
  strings when valid, otherwise `{"b64": …}`. Fields: type, mode, uid/gid, uname/gname, mtime
  (ns), size, xattrs, ACLs, link target, hardlink group, device numbers, sparse map, `b3`
  (plain BLAKE3 of the file content), and `loc`: either `{part, member}` or `{chunks:[id…]}`.
  First line is a header object with the format version and snapshot id.
- `files.b3`: Unix `b3sum` format for every regular and hard-link path, escaping backslash,
  LF and CR. For invalid UTF-8 and U+FFFD, check through temporary hard-link names from
  `verify.lst0` before removing them. Other trees can be checked directly with
  `cd restored && b3sum --check ../files.b3`.
- `parts.b3`: `b3sum` lines for every stored part object (ciphertext if encrypted), paths
  relative to the repository root. Anyone with read access can run
  `cd repo && b3sum --check snapshots/<id>/parts.b3` without keys.
- `snapshot.json` binds the stored bytes of the manifest, both checksum lists, the restore
  kit, parts and indexes. Publish any signature over the stored commit before the commit itself.

### 4.6 Restore kit and recovery guarantees

`restore-kit.tar` holds `restore.sh` (POSIX sh, no bashisms, shellcheck-clean) and:

```text
parts.txt                   part objects in extraction order
members/<part-id>.lst0      NUL-separated member names to extract from each part (tar --null -T)
copies.lst0                 (part id, stored path, snapshot path) for reused or renamed data
chunked.lst0                for each large file: target path, its chunk members, empty record
links.lst0                  primary and new hard-link paths
verify.lst0                 original paths and temporary aliases for stock b3sum
fixups.lst0                 changed or synthesized metadata
                            (mode, owner, mtime to the second; xattrs/ACLs via setfattr/setfacl when present)
```

`restore.sh [--repo DIR] [--identity FILE] TARGET` checks the tools exist, verifies parts with
`b3sum --check parts.b3`, checks each decoder's exit status and extracts selected members
into per-part staging directories. It assembles the tree, verifies `files.b3` with any
temporary aliases, applies final metadata and only then publishes a new `TARGET`.

| Guarantee | Normal snapshot | Standalone snapshot (`--standalone`, FMT-8) |
|---|---|---|
| Every file's bytes, verified by BLAKE3, with stock tools | ✓ | ✓ |
| Paths, types, symlinks, hardlinks | ✓ | ✓ |
| Mode, owner, mtime | ✓ (fixups to 1 s for metadata-only changes) | ✓ exact |
| xattrs, ACLs, SELinux labels | ✓ when `setfattr`/`setfacl` exist, else via xxbackup | ✓ exact with `tar --xattrs --acls --selinux` |
| Restore with **just** `for p in parts; do tar -x; done` | — (needs the kit) | ✓ |

`RECOVERY.md` explains all of it in plain language with copy-paste commands for this repository's
exact layers. It is written once at initialization alongside the immutable settings.

### 4.7 Keys and identifiers

- **Encrypted repositories** have one **repository identity** (an age X25519 key). Each object is
  encrypted to its public key. `keys/<key-id>.age` holds the identity encrypted to one user
  recipient: a passphrase (age scrypt), an X25519/SSH public key, a plugin recipient
  (YubiKey, TPM) or a KMS/Vault wrapper (SEC-8). Adding a user adds a file; nothing is re-encrypted.
- **Chunk and dedup ids** are keyed BLAKE3 (`blake3::keyed_hash`, key derived from the
  repository identity) in encrypted repositories, so storage cannot confirm a known file by its
  hash (the attack borg's id-key and restic's MAC address). Unencrypted repositories use plain
  BLAKE3. The `b3` field in the (encrypted) manifest and `files.b3` are always plain BLAKE3 so
  stock `b3sum` verifies restores.
- **Rotation** (SEC-7) creates a new identity for new objects; old keys stay readable until
  `xxbackup key rotate --rewrite` re-encrypts history.

### 4.8 Why not …

- **GNU multi-volume tar** (one logical tar split with continuation headers, which xc supports):
  dedup requires parts shared between snapshots; continuation headers are GNU-specific; a damaged
  volume corrupts the members after it. Independent parts fail independently.
- **restic/borg-style opaque packs**: the whole point is that a part is a tar.
- **One tar per snapshot**: no dedup, and a 10 TB full every night.

### 4.9 Compatibility promise

Format v1 readers ship in every future release. A new version is introduced only with a
`migrate` command and a spec diff; the golden repositories (FMT-7) of every released version are
restored in CI forever.

---

## 5. Design specification

### 5.1 Sources

`design/` holds the canvas copy; `design/README.md` lists every file and links the canvas
(`https://claude.ai/artifact/UjYvZxfTHLnXe9LKpHb5ZV`).
Follow the local artboards for layout and content. Resolve styles through
[`design/theme/xxplorer-dark.css`](design/theme/xxplorer-dark.css), loaded after the canvas
components. The owner’s theme decision in §13 takes precedence over the original canvas.

### 5.2 Global look

- Use **xxplorer Dark** (`Scheme::MkitDark`) with the near-black red background tint from
  [xxplorer](../../xxplorer/crates/xx-ui/src/theme.rs). The canvas and sidebar are `#050303`,
  panels are `#0c0909` and raised controls are `#120f0f`. Use `#ff454d` for the accent,
  links and 2 px focus ring. Primary buttons use black text for contrast.
- Lay 6% white over a hovered row and 10% over a selected row. Omit the selection stripe.
- Use 28 px rows and 13 px Inter body text with a 20 px line height. Use tabular figures
  and OpenMono for paths, hashes, snapshot IDs, sizes and logs.
- Corner radii in pixels are 4 for chips, 6 for controls and cards, 10 for panels,
  7 for native controls and 11 for windows.
- Use the 16 px icons in `assets/icons/` with 1.75 px strokes and round caps.
- Status colours carry meaning consistently: `--progress-complete` = protected/succeeded,
  `--status-warn` = degraded/late, `--status-error` = failed/at risk, `--progress-active` =
  running, `--rate-up` = upload/replication, `--label-apps` (violet) = immutable/locked.

### 5.3 Window and navigation

Follow xxplorer’s inset Dark layout. The app mark sits above the full-height sidebar.
The content panel has 10 px corners and an 8 px margin along the top, right and bottom.
Its 52 px draggable title bar contains the current section, connection chip, global
**search across snapshots** field, backup and restore actions and Linux window controls. Left
**sidebar** (220 px, `--bg-sidebar`): *Overview, Plans, Snapshots, Restore, Repositories, Jobs,
Hosts* (fleet only), *Reports* (fleet only), *Settings*, each with a stroke icon and an
optional count or status dot. A "Protection" card below shows the 3-2-1-1-0 score. Status bar
28 px: daemon state, next scheduled run, live upload rate.

### 5.4 Screens and dialogs (artboards)

| Artboard | Content |
|---|---|
| `Main.dc.html` — Overview (1440×900) | Stat cards (protected data, last success, dedup ratio, storage used), 3-2-1-1-0 checklist, plans table with status dots and RPO bars, backup and restore traffic chart (storage growth chart and recent alerts still to draw) |
| `Snapshots.dc.html` (1440×900) | Timeline of snapshots (per plan/host), file tree of the selected snapshot, versions panel for the selected file, Restore / Mount / Diff / Download actions |
| `PlanEditor.dc.html` (1100×800) | Tabs Sources / Schedule / Retention / Destinations / Hooks / Advanced; destinations show the 3-2-1-1-0 role of each repository |
| `JobProgress.dc.html` (820×640) | Running backup: phase, stat grid (scanned, new, changed, unchanged, deduplicated, uploaded), upload sparkline, per-part upload rows, live log |
| `Restore.dc.html` (880×680) | Restore wizard: what (selection summary), where (original / other folder / download as archive), conflicts policy, verify, dry-run result |
| `Repositories.dc.html` (1440×900) | Repository list with backend, encryption, immutability window, size, last check, health; detail with keys and recovery-kit actions |

Use xxtract plan §3.5 to map canvas components to GPUI. Style the wrappers with §5.2.

---

## 6. Architecture

### 6.1 Workspace

```text
../../             Cargo.toml, Cargo.lock, rust-toolchain.toml, deny.toml and CI shared by xcalibur
xxbackup/
  justfile  rustfmt.toml  plan.md  AGENTS.md  CLAUDE.md (→ AGENTS.md)
  docs/       format.md (normative), threat-model.md, adr/, runbooks/
  design/     design reference (§5)
  assets/     icons, fonts, desktop file, metainfo, systemd units, polkit policy
  scripts/    fetch-*.sh, doomsday.sh, bench/, release/
  tests/      doomsday/ (Dockerfiles with stock tools), golden/ (frozen repositories), e2e/
  crates/
    xb-format/   the format in code: part writer/reader, manifest, b3 lists, restore kit,
                 snapshot.json. Depends on xc-core, blake3, zstd, age. Small and paranoid.
    xb-store/    Backend trait + local fs, OpenDAL (S3, Azure, GCS, B2, SFTP, WebDAV), xxbackup
                 serve client, rclone. Blocking API over an internal tokio runtime.
    xb-core/     The engine: scan, files cache, chunk, dedup index, pipeline, backup, restore,
                 forget/prune, check/repair, copy, catalog, locks, jobs/events/questions.
    xb-plan/     What plans say and what is wrong with them. For the daemon and `xxbackup plan`.
    xb-proto/    Serde types: daemon IPC, server protocol, console API. Versioned.
    xxbackup/    CLI (restic-shaped), also `xxbackup serve`.
    xxbackupd/   Daemon: scheduler, job queue, IPC server, notifications, metrics, console agent.
    xb-ui/       GPUI views. Depends on xb-proto (talks to the daemon), gpui, mkit.
    xxbackup-desktop/  GUI binary.
    xb-console/  Fleet console server (axum + Postgres). M5.
    xb-fuse/     FUSE mount (fuser), on Linux. Feature `fuse`, on by default.
```

Dependency direction: `xxbackup-desktop → xb-ui → xb-proto`; `xxbackupd, xxbackup → xb-core →
xb-format, xb-store`; `xb-format, xb-core → xc-core`; `xb-core → xs-scan` (XS-1); `xb-store → xs-wire`.

**The GUI never links the engine.** It talks to `xxbackupd` over IPC (or to the console), so a
backup keeps running when the window closes, privileged backups run as root without a root GUI,
and the same UI manages a remote fleet.

### 6.2 Backup pipeline (threads, bounded channels)

```text
scan (xs walker, N threads) → change detect (files cache) → read (M threads, O_NOATIME,
posix_fadvise) → hash (BLAKE3 + keyed id) → [chunk ≥ threshold: FastCDC] → dedup lookup
(index) → part writer (xc pax records, K parallel parts) → zstd seekable → age → spool file →
upload (xb-store, P concurrent, retry) → index commit → manifest/kit/snapshot.json
```

- Every stage is a thread pool joined by bounded `crossbeam` channels; memory is bounded by
  channel capacity × item size (budget §8.1), never by repository size.
- The dedup index is an on-disk hash table (SQLite or a sorted, mmapped table rebuilt from
  `.idx` files) plus an in-memory filter; 10M chunks must not need 10 GB of RAM (restic's known
  weak spot).
- Events follow xc's model (`Totals`, `Scan`, `Phase`, `EntryStarted`, `Bytes`, `EntryFinished`,
  `Warning`, `Question`, `Finished`) extended with `PartSealed`, `PartUploaded`, `Dedup` and
  `SnapshotCommitted`. The CLI and daemon consume the job stream directly. The GUI receives
  events through daemon IPC.

### 6.3 Restore pipeline

Select entries from the manifest → plan part ranges (seek table + age STREAM offsets) → fetch
ranges (parallel, range GETs) → decrypt → decompress frames → hand members to **xc's confined
extractor** (cap-std, conflict policies and questions from xc API-6) → verify BLAKE3 → apply
metadata. Restores of repositories the user does not fully trust run through `xc worker`
(xc API-9).

### 6.4 State and persistence

| Data | Where |
|---|---|
| Plans (policy as code) | `/etc/xxbackup/plans/*.toml` (system) or `$XDG_CONFIG_HOME/xxbackup/plans/` |
| Repository definitions, credentials references | `.../repositories/*.toml`; secrets in the keyring, a root-only file, or a systemd credential |
| Files cache, dedup index cache, snapshot catalog | `/var/cache/xxbackup/<repo-id>/` (SQLite, rebuildable) |
| Spool for parts in flight | `/var/cache/xxbackup/spool/` (bounded, cleaned at start) |
| Job history and logs | `/var/lib/xxbackup/jobs/` (JSON + log, rotated) |
| Daemon socket | `/run/xxbackup/daemon.sock` (system) or `$XDG_RUNTIME_DIR/xxbackup/daemon.sock` |
| GUI settings | `$XDG_CONFIG_HOME/xxbackup/desktop.toml` |

### 6.5 Security posture (summary; `docs/threat-model.md` is SEC-3)

- Repositories are untrusted input: every parser is fuzzed; every restore goes through confined
  extraction; manifests are verified against `snapshot.json` hashes and signatures.
- Storage is untrusted: encryption and keyed ids hide content and file identity; BLAKE3 detects
  corruption; signatures detect substitution or rollback of snapshots.
- Clients are partially trusted: append-only credentials, no delete permission, immutable
  retention on the bucket.
- The daemon runs as root (system plans) with a minimal systemd sandbox (`ProtectSystem=strict`,
  read-only bind of sources, `CAP_DAC_READ_SEARCH` instead of full root where possible).

---

## 7. Engine dependency map

### 7.1 xc (status at plan time: `e176e70`, 2026-12-06 — API-6 questions, API-9 worker, API-10 stable API)

What xxbackup uses as is: `job::Engine` / `Request::Extract` for restores into a destination,
`questions` (conflict policies), `worker` (untrusted restores), `progress` event types,
`error::ErrorKind`, `capabilities`, `Request::Create` for `dump --archive zip|7z|tar.*`.

The [xc backlog](../../xc/backlog.md#the-library-for-xxbackup) maps the proposed BKP IDs
to LIB-1, LIB-11, LIB-2 with LIB-6, LIB-12 and LIB-8 respectively. Until the supported
interfaces land, `xb-format` keeps interim implementations behind traits.

| Proposed xc story | Needed by | What |
|---|---|---|
| **BKP-1 Streaming pax writer API** | FMT-2 | Supported (not `doc(hidden)`) writer: append a member from a reader with full metadata and **custom pax records**, report header and data offsets, flush on a size cap. Today `tarball`/`entry` are frontend-only (api-stability.md). |
| **BKP-2 Member reader at offset** | FMT-2, RES-7 | Read one member's header + data given an offset into an uncompressed tar stream. |
| **BKP-3 Seekable zstd** | FMT-3 | Writer emitting independent frames + seek table; reader seeking by uncompressed offset. Pairs with xc's planned multi-threaded codecs. |
| **BKP-4 Extract from member streams** | RES-4 | Confined extraction where members come from the caller (many parts), not one archive path, keeping conflict policies, questions, metadata restore and delayed directory attributes. |
| **BKP-5 Metadata capture API** | BAK-7 | Read xattrs, ACLs, SELinux label, sparse map of a source file the same way xc's tar writer would, so manifest and member agree. |

### 7.2 xs (status at plan time: C++ `8f2ed238`, Rust port in `rs/`, iroh lab copy @ `b933b37f`)

The [xs backlog](../../xs/backlog.md#library-support-for-xxbackup) tracks these requests.

| Proposed xs story | Needed by | What |
|---|---|---|
| **LIB-1 `xs-scan` crate** | XS-1, BAK-1 | Extract xs-rs's parallel walker (getdents64 + statx, thread pool, per-directory batches, one-file-system, symlink policy) into a library with a callback/iterator API. |
| **LIB-2 `xs-wire` stable framing** | XS-2 | Document the frame header/LEB128/string codec as a reusable framing layer with a protocol-id in HELLO, so `xxbackup serve` can speak its own frame types over it. |
| **LIB-3 `xs-helper` as a library** | XS-3, FLT-2 | Dial/listen by iroh node id from Rust (not only as a remote-shell program), with the allow-list. |
| **LIB-4 xs-blast as a library** | XS-5 | Rate-based UDP stream with a Rust API, for high-BDP replication. |
| **LIB-5 Immutable-object sync mode** | XS-4 | Fast path for trees of write-once, content-named files: compare names only, never mtimes or contents, verify BLAKE3 at the end. |

---

## 8. Quality bars

### 8.1 Performance (release build, 16-core Ryzen 9 7950X, NVMe, local repository unless noted)

Compared against the latest restic and borg releases on the same machine and corpora (QA-1).

| Scenario | Budget |
|---|---|
| Initial backup, 100 GiB mixed corpus, zstd-3, encrypted | ≥ 1.0 GiB/s, and ≥ 1.5× restic |
| No-change backup of 1M files (warm cache) | ≤ 10 s, and ≤ 0.5× restic |
| Incremental, 1% of files changed, 1M files | ≤ 20 s |
| Peak RSS, 10M files / 5M chunks repository | ≤ 512 MiB |
| Restore throughput (full snapshot, local) | ≥ 1.0 GiB/s |
| Single 1 MiB file from a 1 TiB S3 repository | ≤ 2 s + network transfer of ≤ 2 parts' worth of range reads |
| `check --read-data` | storage-bound (≥ 90% of sequential read speed) |
| Index rebuild, 1 TiB repository on S3 | downloads only `.idx` objects (≤ 0.1% of data) |
| GUI: first paint | < 300 ms; snapshot tree of 1M entries browsable in < 200 ms (catalog) |

### 8.2 Reliability

- Crash at any point (kill -9, power loss emulated with `dm-log-writes`/fsync fault injection,
  ENOSPC, network partition) leaves the repository consistent: no committed snapshot references a
  missing or partial object (QA-3).
- Local writes: write to temp, `fsync` file, rename, `fsync` directory.
- Remote writes: content-addressed names make retries idempotent; uploads verified by checksum
  headers where the backend supports them (S3 `x-amz-checksum-*`).

### 8.3 Accessibility

As xxtract §6.2: keyboard reachable, 2 px focus ring, AccessKit roles/labels, colour never the
only signal (status dots always paired with a word), 4.5:1 contrast test on xxplorer Dark.

---

## 9. Testing

### 9.1 Doomsday suite (the format's proof)

`scripts/doomsday.sh` builds repositories with xxbackup, then restores them in Docker images that
contain **no xxbackup code**: Debian stable (GNU tar, zstd, age, b3sum), Alpine (bsdtar via
libarchive-tools, rage), and FreeBSD-in-QEMU nightly (base bsdtar). It runs `restore.sh` and the
`RECOVERY.md` commands verbatim, checks `files.b3` with any required aliases, and compares metadata against the
source tree. Runs on every commit (Debian) and nightly (all).

### 9.2 Engine

Property tests (random trees ↔ backup ↔ restore ↔ equality, including weird names, sparse files,
hardlink sets, xattrs); `cargo-fuzz` targets for manifest, `part.json`, `.idx`, `snapshot.json`,
tar member reader, IPC and server frames; deterministic fault-injection backends (QA-3).

### 9.3 Interop and regression

Golden repositories for every released format version restored in CI forever (FMT-7). restic and
borg comparison corpora for performance (QA-1).

### 9.4 UI

GPUI `test-support` tests for views and actions against a fake daemon; screenshot comparison to
artboards as xxtract §7.3 (`spectacle -b -n -a -o /tmp/shot.png`).

---

## 10. Epics and user stories

Story format: **ID — title** · milestone · size (S ≤ 2 days, M ≤ 1 week, L > 1 week) ·
depends on. Then the story and **Done when** (acceptance criteria). A story is done only when its
criteria hold and §0.1's checks pass.

### Epic FD — Foundations

**FD-1 — Repository and workspace** · M0 · M · —
As a developer, I want the workspace of §6.1 so every later story has a home.
- Register §6.1 packages in xcalibur's Git and Cargo workspace (MONO-2/3). Use §3.2 pins,
  xxplorer's lints, the shared toolchain and `deny.toml`, local rustfmt settings, `.gitignore`
  (`target/`, `third_party/`, `.cargo/config.toml`), `AGENTS.md` condensed from §0.1,
  `CLAUDE.md` → `@AGENTS.md` and the optional mkit fetch script (§3.3).
- CI runs fmt, Clippy with `-D warnings`, nextest and cargo-deny. Add Debian doomsday in FMT-6.

**Done when:** a fresh clone builds all xxbackup crates (§0), the optional fetch script works,
CI is green and `cargo tree -p xb-core` shows no GPUI. The original `--workspace` command now
selects all of xcalibur, including the incompatible xv and GPUI feature sets (MONO-12).

**Status report · 2026-12-19 · xxbackup CI passed, workspace audit remains open**

- All ten crates are default workspace members on Rust 1.100.1. The four binaries exit
  unsuccessfully with an explicit message until their functionality lands. No backup or
  restore operations are implemented yet.
- In a clean local clone with only FD-1 applied, the locked all-targets build and the CLI
  build with `--features fuse` passed. Local builds used an unoptimized dev profile without
  debug info. Rustfmt, Clippy with `-D warnings`, Cargo tests and nextest passed for xxbackup.
- Both dependency tests passed. The headless crates exclude GPUI and mkit, and the desktop
  uses `xb-proto` without the engine. The optional mkit fetch resolved the pinned revision
  twice. The CI workflow passed actionlint and project selection checks.
- The CLI and desktop passed separate cargo-deny checks. The workspace audit failed on
  unmaintained `ttf-parser` and yanked `owned_ttf_parser` (both 0.25.1). The same failures
  reproduced on untouched `2a7f19a0`. Workspace-wide rustfmt also found differences outside
  xxbackup. No audit exceptions were added.
- The [hosted xxbackup job](https://github.com/s4njee/xcaliburv2/actions/runs/50468609255/job/155724323814)
  passed formatting, Clippy, the all-targets build, nextest and doctests.
  Nextest ran 46 tests, including the stock-tool checksum and restore tests.
  Keep FD-1 open while the shared workspace audit is red.

**FD-2 — Errors, events and jobs** · M0 · M · FD-1
As a frontend author, I want one job model for every long operation.
- `xb-core::job`: `Request` (serde, tagged `op`), `JobHandle`, `JobControl`, `Event` (xc's set
  plus `PartSealed`, `PartUploaded`, `Dedup`, `SnapshotCommitted`), `Question`/`Answer`,
  `JobResult`, `ErrorKind` with stable codes. Mirror xc's semantics (non-blocking event queue,
  never-dropped `Question`/`Finished`), reuse xc's types where they fit.
**Done when:** a fake job drives a test consumer through every event; types are `Send + Sync`
(compile test); JSON round-trips are snapshot-tested with `insta`.

**Status report · 2026-12-19 · FD-2 passed locally and in hosted CI**

- [`xb_core::job`](crates/xb-core/src/job.rs) validates nine request types before starting
  a worker. `start(request, work)` runs a supplied operation. The CLI and daemon can poll
  or drain events, answer questions through a cloned control, cancel, and wait for a result.
  The worker in [the tests](crates/xb-core/tests/jobs.rs) is a fake. Repository I/O and
  backup and restore implementations remain in their own stories.
- A slow reader can miss progress after 1,024 queued events. Questions, warnings,
  milestones and completion stay queued. The result retains counters and warnings.
  Successful and partial jobs emit one final `Finished`. Failed and cancelled jobs close
  the stream and report the error through `wait()`, as in xc.
- The fake job exercised all 13 events. Compile checks cover `Send + Sync`, and five
  [JSON snapshots](crates/xb-core/tests/snapshots/) cover requests, the event stream,
  questions, public answers and all four result statuses. The password test verifies
  that secret answers cannot enter JSON.
- Rust 1.100.1 passed `just build --all-targets`, `just check` (fmt and Clippy with
  warnings denied), `just test` and nextest across all ten packages. Both runners passed
  14 tests (12 job tests and two dependency checks). Four queue and cancellation tests
  passed 100 consecutive runs. The offline cargo-deny check for `xb-core` passed.
- All 12 job tests passed in the
  [hosted xxbackup job](https://github.com/s4njee/xcaliburv2/actions/runs/50473173514/job/155738720835).

**FD-3 — xxplorer Dark theme and palette** · M3 · M · FD-1
Use xxplorer’s Dark preset and test contrast and CSS parity against
`design/theme/xxplorer-dark.css`.
**Done when** both tests pass and all Rust colour literals in xxbackup live in `theme.rs`.

**Status report · 2026-12-19 · Complete locally**

- [The theme](crates/xb-ui/src/theme.rs) uses the shared `Scheme::MkitDark` palette and
  xxplorer’s hover and selection overlays. [`xb_ui::init`](crates/xb-ui/src/lib.rs) installs
  the palette and matching mkit controls. All six artboards load the new stylesheet.
- Tests check the installed GPUI globals, all 97 CSS variables and at least 4.5:1 contrast
  for body text, links, primary buttons, status chips and progress labels.
- A temporary GPUI preview under Xvfb used sample data from `Main.dc.html`. Visual review
  covered the toolbar, sidebar, selected row, stat cards and plans table. The full window
  and KWin scale checks belong to FD-5.

**FD-4 — Fonts, icons, assets** · M3 · S · FD-1
Load the bundled fonts, provide stroke icons for the artboard controls, and add an app icon
placeholder, `dev.xxbackup.Xxbackup.desktop` and AppStream metadata.
**Done when** icon validation passes and every sidebar entry and toolbar command has an icon.

**Status report · 2026-12-19 · Complete locally**

- GPUI reported Inter, OpenMono, IBM Plex Sans and IBM Plex Mono from the shared font bundle.
  The active pair is Inter and OpenMono. The artboards supplied text glyphs, so FD-4 adds
  36 original stroke icons and a placeholder launcher icon in [assets/icons](assets/icons/).
- [Asset tests](crates/xb-ui/tests/assets.rs) rendered all 37 SVGs at 16 px and checked
  all nine sidebar entries and the commands across six artboards. `desktop-file-validate`
  and `appstreamcli validate --no-net` passed. Both files name `xxbackup-desktop`.
- FD-5 now passes [`xb_ui::assets::Assets`](crates/xb-ui/src/assets.rs) to `with_assets`,
  calls `xb_ui::init(cx)` and sets `xb_ui::APP_ID` on the window.
- On Rust 1.100.1, `just build --all-targets`, `just check`, `just test` and nextest passed
  across all ten packages. Both runners passed 20 tests. The local dev build used unoptimized
  dependencies without debug info. The offline `cargo deny` check for `xb-ui` passed.
  Hosted CI remains unverified.
- FD-3 and FD-4 were pulled forward from M3 at the owner’s request. M0 remains current.

**FD-5 — Window, CSD and bootstrap** · M3 · M · FD-3, FD-4
Port xxtract XF-4 (CSD, drag area, resize edges, `app_id`), min size 960×600, default 1440×900.
**Done when:** the empty shell matches `Main.dc.html`'s frame on KWin at scale 1.0 and 1.5.

**Status report · 2026-12-19 · Complete locally**

- [The desktop binary](crates/xxbackup-desktop/src/main.rs) opens [the shell](crates/xb-ui/src/window.rs)
  with the shared client-side frame, bundled assets and `dev.xxbackup.Xxbackup` app ID.
  Run `cargo run --locked -p xxbackup-desktop` from `xxbackup/`.
- The full-height sidebar selects a section. The shell shows an offline state with search,
  backup and restore disabled. It displays no sample backup results. Daemon IPC, reconnection
  and live views remain in GUI-1 and later stories.
- Compared the shell with [Main](design/Main.dc.html) and the owner’s updated xxplorer Dark
  screenshot in private KWin Wayland sessions at 100% and 150%. Spectacle captured 1440×900
  and 2160×1350 pixels respectively, including the shadow. KWin confirmed client decorations
  and the 960×600 minimum. At the minimum width the toolbar shortens the connection label.
- Exercised title-bar drag, maximize, double-click restore, minimize, close and resizing from
  all four edges and four corners at 100%. Restoring preserved the original window geometry.

**FD-6 — Widgets and component gallery** · M3 · M · FD-3
Port `bb::{button, chip, status_dot, stat_card, progress, sparkline}` and a `--gallery` window.
**Done when:** gallery matches the artboard metrics within 1 px with `xxplorer-dark.css` applied.

**Status report · 2026-12-19 · Complete locally**

- Run `cargo run --locked -p xxbackup-desktop -- --gallery` to open the
  [gallery](crates/xb-ui/src/gallery.rs). It shows all six [widget families](crates/xb-ui/src/bb.rs)
  with design dimensions, state variants and sample data. Sparklines plot upload and download
  on a shared scale using the samples from `JobProgress.dc.html`.
- GPUI tests measured the components within 1 logical px at both 100% and 150%. A minimum
  card height prevents fractional rounding from shortening the stat cards. KWin screenshots
  confirmed 100 and 150 physical px respectively. Tab, Shift+Tab, Enter, Space, clicks and
  disabled buttons were tested. The primary button has a visible focus ring.
- Both stories used Rust 1.100.1 and the existing dependency pins. `just build`,
  `just build --all-targets` and `just check` passed across all ten packages. `just test`
  and nextest each passed 24 tests. Local builds used unoptimized dependencies without
  debug info. The offline desktop `cargo deny` check passed.
  Hosted CI remains unverified. These M3 stories were pulled forward at the owner’s request.
  M0 remains current.

**FD-7 — CLI skeleton and JSON output** · M1 · S · FD-2
`xxbackup` with clap, global `--repo`, `--password-file`, `--password-command`, `--json`,
`--quiet`, `-v`, exit codes documented (0 ok, 1 fatal, 3 partial — restic-compatible meanings),
completions and man pages.
**Done when:** `xxbackup --help` lists every §2 command (stubs say "not yet"); `--json` emits one
event per line for a fake job.

**Status report · 2026-12-19 · Verified locally and in hosted CI**

- The [CLI](crates/xxbackup/src/cli.rs) lists 26 planned commands. Each stub says
  “not yet implemented” and exits 1. The global options work on either side of a command.
  The two password sources are mutually exclusive. Reading credentials belongs to SEC-6.
- From `xxbackup/`, run `just run --json fake-job` to stream one FD-2 event per line on
  stdout. The [simulated worker](crates/xxbackup/src/main.rs) uses the real job API without
  opening files or repositories. Success exits 0. Add `--outcome partial` for a warning,
  a final summary and exit 3. The `failed` and `cancelled` outcomes exit 1 with a diagnostic
  on stderr. Quiet and verbose modes leave JSON events intact.
- The [manual](../../man/xxbackup.1), 27 subcommand pages and Bash, Zsh and Fish
  [completions](../../completions/) come from the same clap definitions through `x-docs`.
  The documentation test checks them for drift. Regenerate just this set with
  `XCAL_BLESS=1 cargo test --locked -p xxbackup --bin xxbackup docs_tests`.
- On Rust 1.100.1, `just check`, `just build` and `just build --all-targets` passed across
  all ten packages. `just test` and nextest each passed 31 tests, including
  [CLI tests](crates/xxbackup/tests/cli.rs) for raw filename bytes, JSON framing,
  password option ordering and exit codes. The CLI also built with `--features fuse`
  and passed the offline `cargo deny` check. All 28 pages rendered with groff and all
  three shells completed `ba` to `backup`.
- Local builds used unoptimized dependencies without debug info. All six CLI
  tests and the documentation test passed in the
  [hosted xxbackup job](https://github.com/s4njee/xcaliburv2/actions/runs/50473173514/job/155738720835).

### Epic FMT — Repository format

**FMT-1 — Normative format spec** · M0 · M · —
As a future stranger, I want a document that lets me restore a repository with no other help.
- `docs/format.md` from §4: layout, every JSON schema (JSON Schema files under
  `docs/schema/`), pax keywords, part trailer, BLAKE3 list formats, key wrapping, write order,
  commit point, prune ledger, versioning. Written at the level of a file-format RFC, with
  worked examples (hex dumps of a tiny part).
- `RECOVERY.md` template with per-layer commands.
**Done when:** an engineer who has not read this plan restores a sample repository from the spec
alone (owner or a fresh agent session with only `docs/format.md`), and notes nothing missing.

**Status report · 2026-12-19 · Complete locally, independent restore passed**

- The [v1 specification](docs/format.md) covers recovery, wire formats, integrity,
  publication, leases, checkpoints, pruning and compatibility. It includes a complete
  5,120-byte tar in hex. The [eight JSON Schema files](docs/schema/) and
  [RECOVERY.md template](docs/RECOVERY.md) accompany the draft.
- From `xxbackup/`, run `uv run scripts/check-format.py` with `b3sum`, `zstd` and
  `tar` on PATH. Pass a new directory name to keep the sample. The [checker](scripts/check-format.py)
  validates the schemas and examples, reconstructs the tar, checks the detached index
  and runs the [single-file example kit](docs/example/restore.sh).
  The Debian doomsday driver runs the checker offline with the spec mounted
  read-only. It reconstructs the fixed §10 vector and compares the restored bytes
  with `abc`. Local Debian and the
  [hosted Debian matrix job](https://github.com/s4njee/xcaliburv2/actions/runs/50473309306/job/155739081637)
  passed at `d7232cd5`. Replacing one byte in the example failed the local
  checker at the part checksum assertion.
- A fresh agent using only the spec and sample restored `hello.txt` manually and with
  the kit, matching bytes, mode, owner, timestamp and checksums. It also rebuilt the tar
  byte for byte. The first review caught a missing default for `--repo`. The corrected
  kit passed with absolute, relative and omitted repository arguments. The reviewer
  reported no missing steps.
- GNU tar and bsdtar extracted the example. GNU tar 1.35 reports the expected unknown
  `XXBACKUP.b3` keyword. The template restored the plain sample. Its single-part
  decode commands passed for plain, zstd, age and zstd plus age. Temporary hard links
  let stock b3sum 1.8.7 verify a filename containing invalid UTF-8.
- With Rust 1.100.1, `just check`, `just build` and `just test` passed across the ten
  packages when FMT-1 landed (31 tests, unoptimized dependencies without debug
  info). The owner review gate is tracked in §11.

**FMT-2 — Part writer and reader** · M0 · L · FD-1, xc BKP-1 (interim allowed)
As the engine, I want to write and read self-contained pax tar parts.
- Writer: append whole-file and chunk members with full metadata and `XXBACKUP.b3`; roll over at
  `part_target_size`; append `.xxb/part.json`; produce the `.idx` sidecar; return offsets.
- Reader: parse `part.json` from the tail (or scan if damaged), read a member at an offset.
**Done when:** GNU tar and bsdtar list and extract every generated part without warnings; random
trees round-trip through writer → reader byte-exactly (proptest); `part.json` agrees with a
`tar -tvR` scan.

**Status report · 2026-12-19 · Implemented and verified locally and in hosted CI**

- The [writer](crates/xb-format/src/writer.rs) accepts readers for whole files and chunks,
  stages large inputs in temporary files, and counts the complete trailer and padding
  before rolling. It returns decoded offsets and delivers each sealed plain tar with
  its BLAKE3 ID and byte-identical index payload as the sidecar.
- The [reader](crates/xb-format/src/reader.rs) reads the tail, reports when it had to
  rebuild the index from headers, checks the selected header against its index row and
  verifies the logical file digest while streaming. The [pax adapter](crates/xb-format/src/pax.rs)
  uses xc's current visitor behind a trait pending LIB-1 and LIB-11. Compression,
  encryption, snapshot publication and standalone export remain separate stories.
- [Tests](crates/xb-format/tests/parts.rs) cover the §10 byte vector in the spec, an
  exact 16 MiB boundary, oversized members, corrupt data, damaged or missing indexes,
  offset reads, raw names, links, ACLs, xattrs, devices and sparse files. A separate
  `PROPTEST_CASES=1024 cargo test --locked -p xb-format random_trees` run passed.
- GNU tar 1.35 block numbers agreed with the index. Both GNU tar and bsdtar 3.8.11
  listed and extracted the interoperability fixture with empty stderr. GNU tar needs
  `--pax-option=delete=XXBACKUP.b3` to avoid its default notice. The raw-name test
  also skips `hdrcharset` in GNU tar. [Recovery instructions](docs/format.md#12-use-the-kit)
  give the exact options. Short sparse runs round-trip in both tools after padding
  nonfinal runs with verified zeroes.
- On Rust 1.100.1, `just check`, `just build`, `just build --all-targets` and `just test`
  passed across all ten packages (42 tests, including 11 for parts). The FMT-1 example
  checker and offline `cargo deny` for `xb-format` passed. Local builds used unoptimized
  dependencies without debug info. All 11 part tests passed in the
  [hosted xxbackup job](https://github.com/s4njee/xcaliburv2/actions/runs/50473173514/job/155738720835),
  including interoperability checks with GNU tar and bsdtar. FMT-6 records the
  hosted recovery results.

**FMT-3 — Compression and encryption layers** · M1 · M · FMT-2, xc BKP-3 (interim allowed)
- zstd seekable framing (1 MiB frames, seek table skippable frame); auto mode skips frames whose
  ratio is worse than 0.97.
- age layer with STREAM; seek in both layers by uncompressed offset.
**Done when:** stock `zstd -d` and `age -d` / `rage -d` decode every part; seeking to a random
member reads ≤ 2 frames; doomsday passes with both layers on.

**Status report · 2026-12-19 · Implemented and verified locally**

- The [seekable zstd adapter](crates/xb-format/src/layers/seekable.rs) writes
  1 MiB frames and the standard seek table. Auto mode writes a raw-block
  frame when compression exceeds the 0.97 ratio. The adapter is interim
  until xc LIB-2 and LIB-6.
- [Repository publication](crates/xb-format/src/snapshot/publication.rs)
  applies the configured layers and hashes stored bytes. Encrypted repositories
  use the supplied X25519 identity, age STREAM envelopes, and keyed content
  IDs. `parts.b3` stays public. The generated kit binds the object suffixes
  to the repository mode. Identity wrapping and key rotation remain in SEC.
- The reader verifies the detached index before seeking. The range test
  located a member without decoding any tar frames, then read exactly two
  frames for the member that crossed a boundary. Tests cover malformed seek
  tables, damaged age payloads, mismatched identities, embedded-index fallback,
  and reuse of authenticated attachments after interrupted publication.
- Rust 1.100.1 passed `just check`, `just test` and `just build` with 53
  tests. Plain, zstd, age and auto-plus-age doomsday fixtures passed on
  Debian, Alpine and FreeBSD 15.2. The combined fixture also passed with
  `rage` 0.13.0 as the only age decoder on PATH. The workflow passed
  actionlint. Hosted verification for FMT-3 is pending.

**FMT-4 — Snapshot objects** · M0 · M · FMT-2
`config.json`, `snapshot.json`, `manifest.jsonl.zst`, `files.b3`, `parts.b3`, write order and
commit point.
**Done when:** `b3sum --check` passes on both lists for generated snapshots including names with
newlines, backslashes and invalid UTF-8; a snapshot without `snapshot.json` is invisible to
readers.

**Status report · 2026-12-19 · Implemented and verified locally**

- The format library writes and reads v1 config and snapshot objects. It sorts
  manifest rows by raw path bytes, writes compressed JSON Lines, calculates
  snapshot statistics, and binds the stored objects by BLAKE3. The publish API
  accepts a restore-kit builder with the ordered part indexes and verification
  aliases. FMT-5 supplies the production builder.
- The local store uses a temporary file, file sync, atomic no-replace link and
  directory sync. The writer publishes tar objects, indexes and snapshot
  attachments before creating `snapshot.json`. Interrupted snapshots stay
  hidden. A retry can reuse byte-identical attachments, and a visible corrupt
  commit returns an error. Historical parts are checked against their detached
  indexes before reuse.
- Stock `b3sum --check` accepted both generated lists. The fixture covers LF,
  CR, backslashes, invalid UTF-8, U+FFFD and a collision with the initial
  alias-directory name. Tests also cover interruption before commit, retry,
  object corruption and concurrent write-once publication.
- The implementation writes plain repositories with a compressed manifest.
  Encoded parts and signed commits require their later stories. M0 remains
  current.

**FMT-5 — Restore kit** · M0 · M · FMT-4
Generate `restore.sh` and the lists of §4.6.
**Done when:** shellcheck clean (POSIX mode); dash, busybox ash and bash run it; restores are
byte-exact and pass `files.b3` in every doomsday image.

**Status report · 2026-12-19 · Implemented and verified locally**

- The [kit builder](crates/xb-format/src/snapshot/restore_kit.rs) writes the v1
  member, copy, chunk, hard-link, metadata and verification lists.
  `SnapshotWriter::commit_with_restore_kit` generates the kit before publication.
- The [stock restore script](crates/xb-format/src/snapshot/restore.sh) checks
  stored parts, assembles the selected tree, verifies `files.b3` and applies
  metadata before moving the tree into place. The script uses a no-clobber
  move where the local tool provides it. On the BSD fallback, the restore
  requires exclusive use of the destination path.
- ShellCheck passed in POSIX mode. Dash, BusyBox ash and Bash restored the
  mixed fixture with GNU tar and bsdtar. A truncated copy list failed before
  publishing the destination. The fixture exercises a historical rename,
  repeated chunks from different parts, a literal glob, sparse bytes, raw names,
  links and verification aliases.
- GNU tar uses delayed directory restoration to retain fractional mtime when
  extracting children. The kit escapes literal glob characters for bsdtar.
  Optional metadata tool failures are reported during recovery.
- A follow-up fixture reproduced an extra directory when a parent name ended
  in a newline. The script now keeps the raw parent component and preserves
  trailing newlines when resolving the repository, kit and destination paths.
  The expanded fixture passed under dash, BusyBox ash and Bash with GNU tar
  and bsdtar. The doomsday suite passed with the expanded fixture on Debian
  and Alpine in Docker and on FreeBSD 15.2 in QEMU.

**FMT-6 — Doomsday suite** · M0 · M · FMT-5
§9.1, in CI.
**Done when:** CI runs it per commit (Debian) and nightly (Debian, Alpine, FreeBSD); breaking
any list or the kit makes it fail (mutation check).

**Status report · 2026-12-19 · Local and hosted recovery matrix passed**

- [The doomsday driver](scripts/doomsday.sh) generates a repository with the
  Rust format writer. Debian and Alpine containers restore the read-only
  fixture with stock tools and without network access.
  The Debian job also restores the hand-built §10 example in a separate
  container that receives only the format docs and the example checker.
- The [verification harness](tests/doomsday/verify.py) runs the plain unsigned
  `RECOVERY.md` command blocks, checks restored bytes, paths, link identity,
  modes, timestamps and supported xattrs, and detects mutations to each kit
  entry, snapshot attachments and stored parts.
- The [workflow](../../.github/workflows/xxbackup-doomsday.yml) runs Debian on
  main pushes and pull requests. Nightly and manual runs add Alpine and
  FreeBSD in QEMU. FMT-3 added zstd, age and auto-plus-age fixtures alongside
  the plain fixture. Each run checks the detached indexes against the decoded
  tar trailers and restores the tree with stock tools.
- Recovery, metadata and mutation checks passed locally on Debian trixie and
  Alpine 3.22 in Docker and FreeBSD 15.2 in QEMU. GitHub passed the expanded
  newline-path fixture in the
  [Debian pull request job](https://github.com/s4njee/xcaliburv2/actions/runs/50471252773)
  and in the [manually dispatched Debian, Alpine and FreeBSD matrix](https://github.com/s4njee/xcaliburv2/actions/runs/50471834442)
  at `2a4e486a`. Both the
  [Debian pull request job](https://github.com/s4njee/xcaliburv2/actions/runs/50473173519)
  and the [full recovery matrix](https://github.com/s4njee/xcaliburv2/actions/runs/50473309306)
  passed again at `d7232cd5` with the hand-built example enabled on Debian.
  The first scheduled nightly run is pending.
- Rust 1.100.1 passed `just check`, `just build`, the all-targets build and
  `just test` with 46 tests across ten packages. The fixture generator runs
  separately in the doomsday driver. FMT-1 format validation, the workflow's
  actionlint check and the offline `xb-store` dependency audit passed.
  Local builds used unoptimized dependencies without debug info.

**FMT-7 — Golden repositories and compatibility** · M2 · S · FMT-6
Freeze small repositories per format version (plain, zstd, age, chunked, standalone) under
`tests/golden/`; CI restores each with the current binary and with stock tools.
**Done when:** the suite exists and a deliberate format change fails it.

**Status report · 2026-12-24 · Implemented**

- [tests/golden/v1](tests/golden/README.md) has repositories without compression and
  encryption, with either and with both, and a standalone one. The others have whole, chunked, sparse and linked files
  and names that are not UTF-8.
- The [CLI](crates/xxbackup/tests/golden.rs) checks and reads them, the doomsday test
  restores them with stock tools, and the
  [writer](crates/xb-store/tests/restore_kit.rs) has to produce the plain one again. A pax
  key renamed as a trial failed both tests.

**FMT-8 — Standalone snapshots, export and import** · M2 · M · FMT-5
- `backup --standalone` and `export SNAPSHOT --standalone DEST` write every member fresh so plain
  `tar -x` of all parts in order restores exactly (cold archive, legal hold, tape).
- `import-tar FILE|-` turns any tar (e.g. `borg export-tar`, `restic dump`) into a snapshot.
**Done when:** a standalone snapshot restores with only `tar -xpf` per part and passes
`files.b3`; importing a `borg export-tar` stream and restoring it is byte-exact.

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux arm64**

- `backup --standalone` and `export SNAPSHOT DEST` store every file whole at its own path. A
  file and its hard links share a part, a file larger than the target gets a part alone, and
  directories come last, so tar leaves the right times. `export` makes the repository at
  DEST if there is none, with its own password.
- The [tests](crates/xb-core/tests/standalone.rs) unpack each part with `tar -xpf` and compare
  modes, times, hard links and `files.b3`. The doomsday test does it to the frozen one.
- `import-tar` reads a tar once, also from a pipe, with xc's `MemberReader`. The last of two
  members with one name counts, missing directories are made up, and a tar without its end
  gives no snapshot. [`test-import.sh`](scripts/test-import.sh) compares tars of borg and
  restic after a restore.
- **Limits:** a tar has to be decompressed first. An interrupted import or export starts
  again. Storing a file whole needs temporary space for it twice, and reading one of more
  than 64 MiB needs it once. A backup cannot be cancelled in the middle of such a file.

### Epic BAK — Backup engine

**BAK-1 — Scan and change detection** · M1 · M · XS-1
As an admin, I want unchanged files skipped without being read.
- Parallel scan via `xs-scan`; files cache per repository and source keyed by path with
  (inode, device, size, mtime ns, ctime ns); modes `ctime,size,inode` (default),
  `mtime,size,inode`, `size` (borg's `--files-cache` options); a file changed during reading is
  re-read once, then recorded with a warning.
**Done when:** no-change backup of 1M files meets §8.1; changing only ctime triggers a
metadata-only update; a file modified mid-read produces a warning, not a corrupt entry.

**Status report · 2026-12-24 · Partly implemented, verified locally on macOS**

- [`scan`](crates/xb-core/src/scan.rs) defines the `Scanner` trait and an
  `// interim until xs LIB-1` thread-pool walker on rustix `openat`, `getdents`
  and `fstatat`. It never follows symlinks, keeps filename bytes exact, supports
  one-file-system, reports unreadable entries without stopping, and stops early
  when the sink breaks.
- [`files_cache`](crates/xb-core/src/files_cache.rs) is a rebuildable SQLite cache
  keyed by source and path bytes. It has the three `--files-cache` modes. A
  ctime-only change returns `MetadataOnly`. Entries within 2 s of the backup start
  are not cached. A corrupt or old-schema database is recreated.
- `read_stable` reads a file, compares its stamp before and after, reads again
  once on change, then flags `changed_during_read` so the caller warns and skips
  the cache.
- [Tests](crates/xb-core/tests/scan.rs) cover the scan, the modes, the ctime-only
  case, cache persistence and recovery, and the mid-read case. `cargo test`,
  `clippy -D warnings` and `fmt --check` passed for `xb-core` with 20 tests.
- **Open:** the 1M-file no-change budget (§8.1) and the 10% match with `xs -an`
  (XS-1) are unmeasured. `just check`, `just test` and `just build` did not run
  (`just` is missing here). Tests ran on macOS only, so the non-UTF-8 name case
  is skipped. Nothing calls these pieces until BAK-2. The Cargo.lock change from
  the new `rusqlite` and `rustix` dependencies is uncommitted. Hosted CI is pending.

**Status report · 2026-12-24 · The engine uses it; the 1M-file scan is unmeasured**

- `backup`, the files cache and the CLI now use this scanner. The Linux tests run
  in a container, as root and as an ordinary user, and cover non-UTF-8 names.
- One read transaction covers the cache lookups of a whole backup. A lock and a
  `stat` for each file had cost a third of a no-change backup.
- **Open:** the comparison with `xs -an` waits for XS-1.

**BAK-2 — Content pipeline and dedup** · M1 · L · FMT-2, BAK-1, BAK-3
§6.2 pipeline: read, BLAKE3 + keyed id, FastCDC for large files, dedup lookup, part writers.
**Done when:** a second backup of the same tree writes no data parts; moving a 1 GiB file to
another path writes no data; inserting 1 byte at the start of a large file rewrites ≤ 2 chunks;
throughput budget met.

**Status report · 2026-12-24 · Implemented and verified locally on macOS; throughput unmeasured**

- [`backup`](crates/xb-core/src/backup.rs) runs the §6.2 pipeline for one source
  tree: scan, files-cache check, hashing on worker threads, dedup lookup, part
  writing and commit with the restore kit. Workers read and hash up to 64 files
  ahead. One thread owns the part writer and snapshot, so output is
  deterministic. Files under 1 MiB travel with their hash and are not read twice.
- Files at or above the config threshold are cut with FastCDC-2020 (`fastcdc`
  5.0.0). Chunk IDs are keyed in encrypted repositories. Whole members,
  directories and symlinks reuse an earlier member of the same type and content,
  which the restore kit's fixups make safe across names and metadata.
- [`dedup`](crates/xb-core/src/dedup.rs) defines `DedupIndex` and an in-memory
  `MemoryIndex`, loaded from snapshots with `load_snapshot`. BAK-3 replaces it
  with the on-disk index behind the same trait.
- The files cache short-circuits unchanged files when the index still knows their
  parts. Reused parts are listed in the new snapshot with `reuse_part`.
- Changes outside `xb-core`: `Repository::id_hasher` (public, no byte change),
  `Hash` on `EntryType`, and the `fastcdc` workspace pin.
- [Tests](crates/xb-core/tests/backup.rs): exact read-back from the listed parts,
  a second backup that writes no parts (also from a rebuilt index), a moved
  6 MiB file that writes no data, a 1-byte insert that stores 1 to 2 of more than 20 chunks,
  part rollover, an encrypted repository, the files cache across a restart, and
  warnings for unreadable files. A stock `restore.sh` restores a deduplicated
  second snapshot byte for byte.
- **Open:** the throughput budget is unmeasured. A file that changes between its
  hash and its chunk write is retried once, then left out with a warning, where
  BAK-1 says to record it. Hard links, sparse files, xattrs, ACLs and special
  files are BAK-7, so specials get a warning. Excludes are BAK-6. The manifest and
  scan list stay in memory, which the 10M-file RSS budget will need to revisit.
  There is no cancel or progress yet. The suite ran on macOS with `b3sum` from
  `cargo install`. Two `xb-format` stock-tar tests and one `xb-store` restore
  test fail here (BSD tar, APFS rejects non-UTF-8 names), so Linux CI must
  confirm. `just` did not run.

**Status report · 2026-12-24 · Performance work; the §8.1 budgets are not met or not proven**

- Up to four threads encode, encrypt and publish parts
  (`Repository::store_part`). The job thread fills the next part and lists the
  finished ones in order, so the result does not depend on timing. BLAKE3 uses
  several threads for large inputs. Chunks go from memory to the part with no
  staging file. Lists are written through a buffer.
- This replaces three open points above: a file that keeps changing is recorded,
  specials and links are handled (BAK-7), and jobs report progress and can be
  cancelled.
- **Measured** on an M-series Mac that other work kept busy, so these are rough.
  The corpus has 200k small files (1.5 GB) and 5.3 GB of large files.

| Run | age + zstd | zstd only |
|---|---|---|
| Initial backup | 25 s, 1320 MB RSS | 23 s, 989 MB RSS |
| No change | 4.0 s, 725 MB RSS | 6.1 s, 470 MB RSS |
| `check --read-data` | 6.0 s | 4.1 s |
| Restore | 17 s | 16 s |

  The zstd-only runs used a smaller read-ahead budget (128 MiB, was 256 MiB).
  The large files alone: 0.32 GB/s with age and zstd, 0.47 GB/s with neither. An
  earlier build restored them at 1.5 GB/s and checked them at 3 GB/s with neither.
- **Open:** throughput is below half of the 1.0 GiB/s budget here, and nothing was
  measured on the reference machine. For memory see the next report.

**Status report · 2026-12-24 · A backup no longer holds the file list in memory**

- The scan, the entries and the lists for the kit go through sorted temporary files
  ([`sort`](crates/xb-format/src/sort.rs)). `SnapshotWriter::commit` checks the
  entries against one part index at a time. It leaves out parts that no entry
  needs, where it used to refuse them.
- Kits, manifests and checksum lists are the same bytes as before, compared on two
  snapshots of this source tree. No repository bytes changed.
- **Measured** (release, busy M-series Mac, no encryption), peak RSS:

| Run, 320k small files | Now | Before |
|---|---|---|
| Initial backup | 531 MB | 1194 MB |
| No change | 195 MB | 838 MB |
| `check` | 207 MB | 498 MB |
| `check --read-data` | 629 MB | 860 MB |
| Restore | 688 MB | 602 MB |
| Restore again with `--overwrite if-changed --verify --delete` | 47 MB | not measured |

- `restore` and `check` work the same way. In a full restore each thread holds the
  index of the part it reads, which is large for parts full of small files. More
  threads now share such a part, so this restore needs more memory than before. It
  should not grow with the tree, but no larger tree was measured.
- What still grows with the tree is small: hashes of paths and of directories,
  and the names of hard-linked files. The initial backup also holds the entries of
  the parts in progress, at most about 50,000 and one part's worth.
- The temporary files need free space in `TMPDIR`, a few KB for each file.
- **Open:** 10M files are not measured, and three of the runs above are over 512 MiB
  or close to it. A dry run remembers all content it would store, and the
  first `sync` with a snapshot of another host its member names.

**Status report · 2026-12-24 · New chunks are read and hashed on several threads**

- The job thread read and hashed each new chunk again by itself. It now does this
  32 MiB at a time on several threads.
- **Measured** on the same Mac with the 5.6 GB of large files: 9.2 s without encryption
  or compression (10.5 s before), and 12 to 17 s with age and zstd (13.6 s before). That is about
  0.4 GiB/s encrypted. The job thread now waits for the threads that publish.
  Eight of those were not faster than four.
- **Open:** the 1.0 GiB/s budget needs a run on the reference machine (QA-1).

**BAK-3 — Dedup index** · M1 · M · FMT-2
On-disk index of id → (part, offset, length), loaded lazily, rebuilt from `.idx` objects;
concurrent writers from different hosts merge safely (index is a cache; parts are truth).
**Done when:** 5M-chunk index stays within the RSS budget; deleting the cache and rebuilding gives
identical results.

**Status report · 2026-12-24 · Implemented and verified locally on macOS**

- [`DiskIndex`](crates/xb-core/src/dedup/disk.rs) implements `DedupIndex` on
  SQLite with a 64 MiB page cache. Chunk IDs are 32 raw bytes and parts are
  small integers, so memory does not grow with the index. Each row keeps the
  part and the member's data offset and length. `DedupIndex` now returns
  `io::Result` and has `commit`.
- Lookups see a run's own inserts at once. Inserts stay in one transaction
  until the backup commits its snapshot and calls `commit`. A run that fails
  rolls back on drop, so the index never names a part no snapshot lists.
- `sync` reconciles the index with the committed snapshots. It drops parts no
  snapshot lists, then reads the part indexes and manifests of snapshots it
  has not seen. A deleted or damaged cache file is recreated and refilled the
  same way. Where two parts hold the same content, the smaller part ID wins, so
  any ingest order gives the same rows.
- Tests ([disk_index](crates/xb-core/tests/disk_index.rs)): backups dedup
  through the index and across a reopen. A rebuilt index has the same row
  fingerprint as the live one and a second `sync` reads nothing. Two hosts with
  separate caches converge after `sync` and each finds the other's data. A
  forgotten snapshot's parts leave the index. Damaged files are replaced.
- **Measured** (release, M-series Mac, SSD): 5M chunks peak at 84 MiB RSS
  against the 512 MiB budget. Inserts run at about 77k/s and lookups at about
  64k/s with random IDs, under the one-lookup-per-chunk the pipeline needs.
- **Open:** no in-memory filter in front of the table; lookups hit SQLite. Two
  processes sharing one cache serialize on SQLite's write lock (30 s timeout)
  until RET-8 adds repository locks. `sync` reads every part index of a new
  snapshot, so the first sync of a large repository is slow. After a snapshot
  is forgotten, members that only its manifest typed can stay until a rebuild,
  which is harmless because they still exist in live parts. `just` did not run.

**Status report · 2026-12-24 · Concurrent backups share the index**

- A backup that finds the index locked for 2 s by another one keeps its own
  additions in memory and leaves the file alone. A busy database is never taken
  for a damaged one. A test runs four backups at once.

**BAK-4 — Upload pipeline** · M2 · M · STO-1
Spool sealed parts, upload with P concurrent workers, exponential backoff with jitter, bandwidth
limits (`--limit-upload`), backpressure when the spool is full.
**Done when:** a flaky fault-injection backend (30% errors) still completes with identical results;
spool never exceeds its configured size.

**Status report · 2026-12-24 · Implemented**

- Up to four threads encode, encrypt and upload sealed parts (BAK-2), and the backup waits
  when all are busy. That bounds the spool to the parts in flight, so there is no
  setting for its size. Retries are in `RemoteStore` (STO-2).
- [`Limited`](crates/xb-store/src/limit.rs) is `--limit-upload SIZE`, per second, for all
  uploads together. It paces the data that goes into a request, so chunks of 8 MiB still go out
  at full speed with pauses between them, and data that is sent again is not counted.
- A test backs up to a store that fails 30% of its calls. The manifest matches the one
  from a store without errors, and every part verifies.

**BAK-5 — Checkpoints and resume** · M2 · M · BAK-4
Every N minutes or GiB, write a checkpoint manifest (`snapshots/<id>.<sequence>.checkpoint[.age]`) listing
uploaded parts and finished files; an interrupted backup resumes without re-reading finished files.
**Done when:** killing a 50 GiB backup at random points and re-running finishes with ≤ 1 part of
repeated upload; prune removes stale checkpoints after the grace period.

**Status report · 2026-12-24 · Implemented; removing old checkpoints is RET-2**

- [`checkpoint`](crates/xb-format/src/snapshot/checkpoint.rs) writes and reads the
  records. A backup makes one when a part has arrived and 5 seconds have passed, or 1% of
  the time spent so far, or 20 times what the last one took, whichever is longest. It
  makes one more when it is cancelled.
- An entry is in a checkpoint only when all its content is in the parts listed there.
  `DiskIndex::sync` treats the latest checkpoint of each unfinished snapshot like a
  snapshot. The files cache is written at each checkpoint too, so the next backup does not read
  finished files again. Without that cache it reads them and stores nothing twice.
- A checkpoint that cannot be read gives way to the one before it. A missing part in
  one does not stop a backup.
- Checkpoints are compressed now (`.checkpoint.zst[.age]`), which the draft format did not
  have. Nothing had written one before.
- **Tested:** the storage fails in the middle, twice; a cancelled backup; and a process
  killed again and again until it finishes, in an encrypted repository. That one stored about one
  part more than needed for each kill. A 6.8 GB encrypted backup at 100 MiB/s, killed after 50 seconds,
  ended with as many parts as one that was not interrupted.
- **Differs from the text above:** up to four parts upload at the same time, so a kill can
  cost those and what came after the last checkpoint. The bound is not one part. No 50 GiB
  backup was tried.

**BAK-6 — Selection and excludes** · M1 · M · BAK-1
`--exclude`, `--iexclude`, `--exclude-file` (gitignore syntax, `re:` prefix for regex),
`--exclude-caches` (CACHEDIR.TAG), `--exclude-if-present`, `--exclude-larger-than`,
`--one-file-system`, `--files-from` / `--files-from-raw` (NUL), per-plan default excludes for
common junk (caches, trash, `node_modules` opt-in).
**Done when:** a table-driven test covers every option against restic's documented behaviour.

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux**

- [`select`](crates/xb-core/src/select.rs) has every option of the story, with
  gitignore syntax and `re:` patterns. [Tests](crates/xb-core/tests/select.rs)
  are table-driven.
- A pattern with a slash in the middle is not anchored, unlike in gitignore,
  because the tree holds absolute paths. A leading slash anchors it.
- `--exclude-preset` leaves out common junk by name. **Open:** plans that turn it on
  by default (Epic DMN).

**BAK-7 — Metadata fidelity** · M1 · M · FMT-2, xc BKP-5
xattrs, POSIX ACLs, SELinux labels, file capabilities, sparse files, hardlinks (within and across
parts), devices, fifos, sockets (skipped with a note), `--numeric-ids`, `--read-special` (block
devices as file content), `O_NOATIME`.
**Done when:** a fixture tree with every kind restores identically (compared with `getfattr`,
`getfacl`, `stat`), including through stock tar for standalone snapshots.

**Status report · 2026-12-24 · Implemented; stock-tar recovery is proven at the format level only**

- [`attributes`](crates/xb-core/src/attributes.rs) reads xattrs, ACLs, SELinux
  labels and capabilities. Hard links, holes, devices and fifos are kept, and
  sockets are skipped with a note. [Tests](crates/xb-core/tests/fidelity.rs).
- **Open:** macOS ACLs and file flags are not stored. The xb-format suites and
  doomsday cover stock tar. The frozen standalone snapshot covers
  extended attributes with `tar` alone. ACLs there are untested.

**BAK-8 — Stdin and command sources** · M2 · S · BAK-2
`--stdin --stdin-filename NAME` and `--stdin-from-command -- CMD…` (fails the snapshot if the
command fails, as restic).
**Done when:** a failing `pg_dump` produces no snapshot and a clear error.

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux arm64**

- `backup --stdin` and `backup --stdin-from-command -- CMD…` store one file, named by
  `--stdin-filename` and readable by its owner only. The input goes into chunks
  [as it comes](crates/xb-core/src/backup/stream.rs), without a temporary copy of it.
- A command that does not start, fails or is killed prevents the snapshot, and the
  error gives its status. Cancelling the backup ends the command. A stand-in was
  tested, not `pg_dump` itself.
- **Open:** only the command itself is ended, not processes that it has started.

**BAK-9 — Filesystem snapshots and hooks** · M2 · M · BAK-2
Per-source snapshot providers: btrfs (`subvolume snapshot -r`), ZFS (`zfs snapshot`), LVM thin;
pre/post/on-error hooks with timeouts and environment (`XXB_PLAN`, `XXB_SNAPSHOT_ID`, …); paths
recorded as the original paths.
**Done when:** backing up a btrfs subvolume while a writer runs yields a consistent snapshot and
cleans up its fs snapshot on success, failure and cancel.

**Status report · 2026-12-24 · btrfs and hooks done; LVM and ZFS not tried on real volumes**

- `backup --fs-snapshot btrfs|zfs|lvm|auto` reads the sources from a
  [snapshot of their file system](crates/xb-core/src/fs_snapshot.rs), one for each subvolume,
  dataset or volume. Paths, excludes, the files cache and the repository's own place work as
  without it. `auto` reads the files as they are where there is no snapshot, with a warning and exit code 3.
- A subvolume or mount inside a source is not in its snapshot. That is a warning with exit code 3 until it
  is excluded, named as a source, or left out by `--one-file-system`.
- The snapshot is removed after success, failure and cancel. After `kill -9` it stays, and the next
  backup names it. Nothing deletes a snapshot that this run did not make.
- `--run-before`, `--run-after` and `--run-on-error` run shell commands with `--hook-timeout`. They get
  `XXB_HOOK`, `XXB_REPO`, `XXB_STATUS`, `XXB_SNAPSHOT_ID` and `XXB_ERROR`. `XXB_PLAN` comes with plans (M3).
- `scripts/test-fs-snapshot.sh` checks all of this on btrfs in an image file, with a writer running, in a
  Linux arm64 container.
- **Open:** ZFS has not run at all, and LVM only with stand-ins for its tools, since the container host
  has neither. Making a btrfs snapshot changes the modification time of the subvolume's top directory.
  The hooks take effect around the whole backup, so an application that is stopped by one waits until its end.

**BAK-10 — Application integrations** · M4 · M · BAK-8, BAK-9
Built-in recipes: PostgreSQL (`pg_basebackup` or `pg_dump -Fc` per DB), MySQL/MariaDB
(`mariadb-backup` or `mysqldump --single-transaction`), SQLite (`.backup`), container volumes
(podman/docker: pause or snapshot).
**Done when:** each recipe has an e2e test restoring into a fresh server and comparing a checksum
query.

**Status report · 2026-12-25 · Implemented; tested with real servers on macOS with Linux arm64 containers**

- `backup --app KIND[,OPTION=VALUE...]` and `[[app]]` in plans take [recipes](crates/xb-core/src/apps.rs) for
  `postgres`, `mysql` (also MariaDB), `sqlite` and `container`, together with files. [Usage and restores](docs/apps.md).
- With `container=` the server's own tools run in its container. Passwords stay in there, or in the files that
  the tools read anyway.
- A recipe that fails prevents the snapshot. A paused container goes on after success, failure and cancel.
- `scripts/test-apps.sh` fills PostgreSQL 17, MySQL 8.4 and MariaDB 11.8, backs them up while they are written to,
  restores into new servers and compares checksums. The same for the volumes of a container. SQLite is in the
  normal tests, with a writer running.
- **Open:** `pg_basebackup` and `mariadb-backup`, which copy whole servers and suit very large ones, are not
  there. Podman has not run. Dumps are read in full each time, so only what is stored is incremental.
  SQLite needs room for a copy in the temporary directory. The app shows `[[app]]` and cannot edit it.
  CI does not run the script.

**BAK-11 — Dry run and estimates** · M2 · S · BAK-2
`--dry-run` reports files and bytes that would be read, new data estimate, and dedup ratio, writing
nothing.
**Done when:** estimate is within 5% of a real run on the test corpora.

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux arm64**

- `backup -n` shows files and bytes, how much of that would be read, the new content and
  the deduplication ratio. A real run right after it had the same numbers, to the byte,
  in three rounds of changes on a small generated tree
  ([stats](crates/xb-core/tests/stats.rs)). Larger corpora wait for QA-1.
- New content is given before compression. The stored size is not estimated.

**BAK-12 — Snapshot identity** · M1 · S · FMT-4
`--host`, `--tag`, `--parent`, `--time`, description; group-by host/paths/tags for parent choice.
**Done when:** parent selection matches restic's rules in a table test.

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux**

- `--host`, `--tag`, `--parent`, `--time` and the description are stored.
  `snapshots::parent` chooses by host, paths and tags, with a table test
  ([snapshots](crates/xb-core/tests/snapshots.rs)).

### Epic RES — Restore and browse

**RES-1 — Snapshots listing** · M1 · S · FMT-4
`snapshots` with filters (host, tag, path, time range, latest N per group), `--json`, compact and
grouped output.
**Done when:** filters are table-tested; 10k snapshots list in < 1 s from the catalog.

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux**

- Filters are table-tested. 10,000 snapshots list in 36 ms from the catalog and in
  1.1 s the first time (release build, Mac).

**RES-2 — Catalog, `ls` and `find`** · M2 · M · RES-1
Local SQLite catalog of manifests (lazy per snapshot, rebuildable); `ls SNAP [PATH]`,
`find PATTERN` across snapshots with time/size filters, `find --hash B3`.
**Done when:** `find '*.odt'` over 365 snapshots of 1M files answers in < 2 s warm.

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux arm64**

- [`browse`](crates/xb-core/src/browse.rs) keeps `files.db` in the cache directory.
  Snapshots of the same host and paths form a chain, and a row covers all snapshots of
  the chain in which an entry stayed the same. Only manifests that are new are read.
- `find '*.odt'` over 365 snapshots of 1M files, of which 500 change each day, took
  0.9 s, warm (release build, Mac, synthetic entries). Filling the catalog took 6.4
  minutes, about 1 s per snapshot, without the time to fetch and decode manifests.
- `find` also takes `--hash`, `--type`, `--min-size`, `--max-size`, `--newer` and
  `--older`. A test compares the catalog with the manifests through random changes
  and removed snapshots ([browse](crates/xb-core/tests/browse.rs)).
- **Open:** the first `find` in a repository with many snapshots reads all of their
  manifests. Backups do not add theirs to the catalog yet.

**RES-3 — Diff** · M2 · S · RES-2
`diff A B [PATH]`: added, removed, modified (content vs metadata), with sizes; `--json`.
**Done when:** diffs are correct on a scripted change set including renames-as-remove+add.

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux arm64**

- `diff OLD NEW [PATH]` shows `+`, `-`, `M` (content) and `T` (type). Entries with only
  another time, owner, mode or attribute are counted, and `--metadata` lists them as `U`.

**RES-4 — Restore** · M1 · L · FMT-3, xc BKP-4
`restore SNAP[:PATH] --target DIR` with `--include/--exclude`, `--overwrite always|if-changed|if-newer|never`,
`--delete` (remove extras in target), `--verify` (BLAKE3 every file), `--sparse`, `--dry-run`,
ownership only as root, parallel range fetch, all writes through xc's confined extractor.
**Done when:** malicious manifests (`../../`, absolute paths, symlink-then-file tricks) cannot write
outside the target (fuzzed); restore throughput budget met; interrupted restore can be resumed with
`--overwrite if-changed`.

**Status report · 2026-12-24 · Implemented; the throughput budget is not proven**

- [`restore`](crates/xb-core/src/restore.rs) has the options of the story except
  `--sparse`, because holes always come back. The default is `--overwrite never`.
- Property tests feed it hostile manifests, and symlinks already in the target lead
  nowhere ([restore](crates/xb-core/tests/restore.rs)). Damaged content is
  never left in place.
- `check` and `check --read-data` ([check](crates/xb-core/src/check.rs)) came with
  this work.
- **Open:** see the numbers under BAK-2. Many small files restore well below the
  budget.
- 2026-12-25: `--delete` also cleans the top of the target when the path to restore is a directory that the
  backup covered, before it only cleaned the folders below. It leaves a repository in the target alone. A dry
  run says what would be replaced and removed.

**RES-5 — Dump** · M2 · S · RES-4
`dump SNAP PATH` streams one file; for directories `--archive tar|tar.zst|zip|7z` via xc
`Request::Create` streaming to stdout.
**Done when:** dumps open in 7-Zip and GNU tar; one file dumps without fetching unrelated parts.

**Status report · 2026-12-24 · Implemented; not opened with 7-Zip itself**

- [`dump`](crates/xb-core/src/dump.rs) checks a small file before it writes it and a
  large one chunk by chunk. Damage is an error and leaves an archive without an end.
- Tar and tar.zst are written as the content is read. xc writes ZIP and 7z only from
  files, so those go through a private temporary directory. They need libarchive, so
  they are in the cargo feature `zip`, which is off by default.
- Tests extract the tars with the system's tar, and ZIP and 7z with bsdtar on macOS.
- **Open:** for a large file the index of each part is read until all its chunks are
  found. That costs a request per part on a remote repository (RES-7).

**RES-6 — FUSE mount** · M4 · M · RES-2
`mount DIR` with `snapshots/<id>/`, `hosts/<host>/<time>/`, `tags/…`, `latest/`, and
`versions/<path>/` (every distinct version of a file, borg/restic parity); read-only, lazy,
cached range reads.
**Done when:** `rsync -a` out of the mount equals `restore`; `ls` of a 100k-entry directory in
< 1 s.

**Status report · 2026-12-25 · Implemented and verified on Linux arm64**

- `mount DIR` shows the [view](crates/xb-core/src/view.rs) of the engine with [fuser](crates/xb-fuse/src/linux.rs),
  which needs no library. It runs until Ctrl-C or `umount`, and prune waits for it. `--allow-other` lets other
  users in as far as the modes of the files allow.
- `snapshots/ID/` has the files. `hosts/HOST/TIME`, `tags/TAG/TIME` and `latest` are links to it, and so are the
  files in `versions/PATH/`, one for each content that the file had.
- A manifest goes into a temporary database when somebody first looks into its snapshot. Chunks that were read stay
  in memory, up to 128 MiB.
- `scripts/test-mount.sh` compares `rsync -aHX` out of a mount with a restore, as root in a container: modes, owners,
  times, hard links, devices, attributes and contents are the same. The first `ls` of 100 000 names took 0.7 s in
  a release build.
- **Open:** `ls -l` of the same took 10 s and rsync 91 s, about 1 ms for each file. Nothing reads ahead, so a large file
  from slow storage comes chunk by chunk. New snapshots show up only in a new mount. ACLs are not shown. macOS
  has no mounts.

**RES-7 — Remote partial restore** · M2 · M · FMT-3, STO-2
Range reads planned from the seek table and age STREAM offsets; coalesce nearby ranges; cold
storage aware (STO-8).
**Done when:** single-file budget of §8.1 is met against MinIO with emulated 40 ms RTT.

**Status report · 2026-12-24 · Implemented; measured on a small repository**

- One file of 1 MiB comes back in 1.8 to 1.9 s from a repository of 2.1 GB with 30,000 files, on
  Versity Gateway behind a proxy with 40 ms there and back (Mac, release build, without TLS). 0.6 s of
  that is the password. It took 6 to 9 s before, and more after every command.
- Listings give sizes and times, so commands read only the lock records of the last 30 minutes, 16 at
  a time. New snapshots are read in the same way. Objects that are read whole take one
  request, and reads in order grow by four.
- Only `check` reads `files.b3` and `parts.b3`. The commit has the digest of the manifest, and the
  lists are for stock tools.
- Reads go through the seek table and the age STREAM offsets since FMT-3. There is no
  plan for ranges near each other beyond reading on.
- **Open:** a repository of 1 TiB, whose manifest is larger, a run on AWS, and cold storage (STO-8).

**RES-8 — Restore drills** · M4 · M · RES-4, DMN-3
Scheduled verification: per plan, restore a random sample (N files / X GiB) or a full snapshot to a
scratch location, compare against `files.b3`, optionally run a user script (e.g. start the DB),
report pass/fail and time-to-restore (measured RTO).
**Done when:** a drill on a deliberately corrupted repository fails loudly and alerts; drill
results feed the "0 errors" of 3-2-1-1-0.

**Status report · 2026-12-25 · Implemented and verified on macOS and Linux arm64**

- `xxbackup drill` restores up to 100 random files with at most 1 GiB (`--files`, `--size`), or everything with
  `--full`, to a private temporary folder. It reads them back, compares them with the snapshot, whose `files.b3`
  was checked first, and deletes them. `--command` runs a script on them, which decides too.
- It says how long the restore took. From a sample of 16 MiB or more it also guesses how long all would take.
- `[drill]` in a plan has its own times. A drill takes the newest snapshot of the plan from each destination, waits for
  the plan's conditions and never runs beside its backup. One that was missed or stopped is made up for.
- A drill that fails is a failure for all channels of `notify.toml`. A good one is a success, except for a `ping`,
  which only hears of good backups. The "0" of 3-2-1-1-0 needs a good last check or drill, and no bad one.
- **Tests:** a flipped byte and a lost part make the drill fail, and nothing stays behind
  ([local.rs](crates/xxbackup/tests/local.rs)); the daemon starts one on its own and tells a webhook
  ([daemon.rs](crates/xxbackupd/tests/daemon.rs)).
- **Open:** the plan editor of the app keeps `[drill]` and cannot change it. A drill as another user than the one who
  made the backup can fail on files that this user may not read. The guess was not compared with a real large restore.

### Epic STO — Storage backends

**STO-1 — Backend trait and local filesystem** · M1 · M · FD-1
`Backend`: `put_once` (fails if exists), `get`, `get_range`, `list(prefix)`, `delete`,
`stat`, capabilities (atomic create, range read, object lock, storage classes). Local fs with
temp+fsync+rename+dir fsync, `O_EXCL`.
**Done when:** a conformance test suite runs against every backend; crash tests pass on local.

**Status report · 2026-12-19 · Implemented and verified locally**

- [`Backend`](crates/xb-store/src/lib.rs) builds on the publication contract
  used by the snapshot writer. It provides whole-object and bounded range
  reads, sorted prefix listings, object metadata, deletion for prune, and
  capability flags. [`LocalStore`](crates/xb-store/src/local.rs) supplies the
  local implementation.
- Local writes stage an exclusive sibling file, sync it, publish with
  Linux's no-replace rename, and sync the containing directory. The hard-link
  fallback provides no-replace publication when the rename flag is unavailable.
  Prefix listings exclude staging files.
- The [conformance suite](crates/xb-store/tests/backend.rs) runs against the
  local backend and is reusable for future backends. Process interruption tests
  kill a writer midway through the copy and after success. The first leaves no
  visible object and allows retry. The second leaves the exact acknowledged
  bytes. Conformance passed with the rename path and with a forced fallback.
- On Rust 1.100.1, `just check`, `just build` and `just test` passed with
  49 tests. The Debian and Alpine stock recovery suites also passed locally.
  Hosted verification for this change is pending.

**STO-2 — S3 and compatibles (OpenDAL)** · M2 · M · STO-1
AWS S3, MinIO, Ceph RGW, Wasabi, Cloudflare R2, Backblaze B2 S3; `If-None-Match: *` for
write-once, checksum headers, multipart for big parts, IAM role/profile/static credentials,
custom endpoints, path-style.
**Done when:** conformance suite passes on MinIO in CI and on AWS in a manual run.

**Status report · 2026-12-24 · Implemented and verified against Versity Gateway**

- [`RemoteStore`](crates/xb-store/src/remote.rs) uses OpenDAL 0.60. A repository is
  `s3://BUCKET/PREFIX`, with `?endpoint=`, `?region=` and `?style=path|virtual` for other
  servers. Credentials come from where the AWS tools look; an address that holds some is refused.
- Every write sends `If-None-Match: *`. `init` first tests that the server obeys it, because
  some compatible servers ignore it. If a retried write finds the object there, the stored
  bytes are compared, since the first attempt can have succeeded without an answer.
- Requests are retried up to eight times with growing, random waits. Large objects go up in
  8 MiB chunks. Reads fetch a window that grows while the reading is sequential.
- [`test-s3.sh`](scripts/test-s3.sh) runs the conformance suite and a whole backup and restore
  against a server in a container. The suite also passes in memory with 30% of the calls failing.
- A server can refuse an object that is there before it has read the new one, and close the connection. The
  client then sees only a broken connection. So after each failed attempt `put_once` looks whether the object is
  there (found on 2026-12-26 by `test-s3.sh` on GitHub, [test](crates/xb-store/tests/refused.rs)).
- **Decision:** the test server is Versity Gateway. MinIO's repository is archived and
  its images are gone from the registries.
- **Open:** checksum headers, a CI job for the script, and a manual run on AWS, which needs an
  account.

**STO-3 — Immutability (Object Lock / WORM)** · M2 · M · STO-2
`init --object-lock governance|compliance --retain 30d`: every object written with a retention
date; prune skips locked objects and records them in the deferred-delete ledger.
**Done when:** a client with full credentials cannot delete or overwrite a locked part (tested
on MinIO); prune completes correctly with deferred deletes.

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux arm64**

- The [layer for S3](crates/xb-store/src/object_lock.rs) adds the date to the request that
  uploads an object and signs it again, because OpenDAL cannot ask for it. `init` fails if
  the storage does not confirm the lock.
- `prune` deletes exact versions, counts what is locked and tries again next time. It also
  extends the locks of what snapshots still use once a quarter of the time is over.
- `scripts/test-s3.sh` shows on Versity Gateway that full credentials can hide a locked part
  and not delete it, and that backup, prune, check and restore work.
- **Open:** a run on AWS, which needs an account, and compliance mode, which the tests do not
  use. Bringing back hidden versions has no command of its own.

**STO-4 — SFTP** · M2 · S · STO-1
Via OpenDAL or `russh-sftp`, with known-hosts checking and ssh-agent.
**Done when:** conformance suite passes against OpenSSH in CI.

**Status report · 2026-12-24 · Implemented and verified against OpenSSH**

- [`SftpStore`](crates/xb-store/src/sftp.rs) runs the system's `ssh` (or `XXB_SSH`) and speaks SFTP
  over it with `russh-sftp`. A repository is `sftp://[USER@]HOST[:PORT]/PATH`, or `/~/PATH` below
  the home directory. An address with a password is refused.
- **Decision:** not OpenDAL. Its SFTP client reads no ssh configuration and knows no jump
  hosts, and its rename replaces files.
- An object is written under a temporary name, synced if the server can, and renamed with the
  rename that fails for a taken name. `init` tests that. The server has no way to sync the
  directory, so a power failure on it can undo the newest renames.
- A lost connection is made again up to eight times, and the current 4 MiB are sent
  again. Only the very first connection is not retried.
- The conformance suite runs against the machine's own `sftp-server`, also one that is killed
  every half second. [`test-ssh.sh`](scripts/test-ssh.sh) runs it and a whole backup and
  restore over ssh, and checks that an unknown host key is refused.
- **Open:** a CI job for the script. Temporary files of killed backups stay until prune (RET-2).

**STO-5 — `xxbackup serve` repository server** · M2 · L · STO-1, XS-2
Server over ssh stdio (`command=` in `authorized_keys`, like `borg serve`), iroh (XS-3) and
HTTPS (rest-server-like); options `--append-only`, `--restrict-to-path`, per-key quotas,
storage checks on upload (BLAKE3 of part = name), Prometheus metrics.
**Done when:** an append-only client cannot delete or overwrite (tests); a part whose bytes do
not hash to its name is rejected.

**Status report · 2026-12-25 · Implemented over ssh and iroh (XS-3); HTTPS and metrics are open**

- `xxbackup serve` ([server](crates/xb-store/src/serve/server.rs)) takes `--append-only`,
  `--read-only`, `--restrict-to-path DIR` and `--quota SIZE`. A line in `authorized_keys` with
  these options gives each key its own rights and quota. A repository is
  `ssh://[USER@]HOST[:PORT]/PATH`, or `/~/PATH` below the home directory.
- An append-only server also refuses ledgers in `pending-deletes/`, so a client cannot mark
  snapshots that someone else's prune would delete.
- The server compares every upload with its digest, and a part with its name.
- [`test-ssh.sh`](scripts/test-ssh.sh) runs backups and each role through OpenSSH, with a server on
  Linux arm64 and a client on a Mac.
- **Open:** HTTPS and Prometheus metrics. A quota counts what is there when the
  first upload of a connection comes, so clients at the same time can pass it together.
  An upload that a lost connection cut off can leave a file until prune.

**STO-6 — Azure, GCS, B2 native, WebDAV, Swift** · M4 · M · STO-1
Via OpenDAL with the same conformance suite.
**Done when:** suite passes on each emulator available (Azurite, fake-gcs-server).

**Status report · 2026-12-25 · Implemented; B2 is untested**

- The addresses are `azure://`, `gs://`, `b2://`, `swift://` and `webdav+https://`. [docs/storage.md](docs/storage.md)
  has them all, with the credentials of each.
- [`RemoteStore`](crates/xb-store/src/remote.rs) publishes in three ways: with a condition (S3, Azure, Google),
  under another name that a move without overwriting changes (WebDAV), or after a look (B2 and Swift, which have no
  condition). `Capabilities::atomic_create` is false for the last.
- `scripts/test-cloud.sh` passed the conformance suite and a backup, prune and restore with Azurite, fake-gcs-server,
  Swift's all-in-one image and Apache's WebDAV, on macOS arm64 with the servers in containers.
- **Open:** no run on a real cloud. B2 has no emulator. Keystone logins are untested. There are no roles for Azure and Google,
  and no Object Lock.

**STO-7 — rclone backend** · M4 · S · STO-1
Spawn `rclone serve restic`-style or `rclone rcat`/`cat` for anything else.
**Done when:** conformance suite passes through rclone to a local remote.

**Status report · 2026-12-25 · Implemented and verified on macOS arm64**

- `rclone://REMOTE/PATH` starts [`rclone serve webdav`](crates/xb-store/src/rclone.rs) on a free port of this computer with a
  random password, and stops it with the store, also when xxbackup is killed.
- `scripts/test-cloud.sh rclone` passed the conformance suite and a backup, prune and restore in a directory.
- **Open:** no run with a remote in a cloud.

**STO-8 — Cost-aware and cold storage** · M4 · M · STO-2
Storage class per object kind (metadata hot, parts cold: Glacier IR / Deep Archive / Azure
Archive); restore requests and wait for thaw; retries, timeouts, `--limit-download`;
request-count accounting.
**Done when:** a restore from a cold-tier repository issues thaw requests only for needed parts and
reports the expected wait.

**Status report · 2026-12-25 · Implemented and verified on macOS arm64**

- `?class=NAME` holds for the content of parts only ([docs/storage.md](docs/storage.md)). `restore` looks at the parts it
  needs, says how many are cold and how long they take, and asks for them only with `--thaw bulk|standard|expedited`.
  It asks once, waits, and can be run again.
- `--limit-download`, and `--requests` for the number of requests and bytes. OpenDAL has timeouts and retries (STO-2).
- `cargo test -p xb-core --test restore` restores one file and sees one request for the only part it needs.
  `cargo test -p xb-store --test cold` checks the requests to S3 with a small imitation, and
  `scripts/test-cloud.sh azure` those to Azure with Azurite.
- **Open:** no run on AWS or Azure. `check --read-data`, `dump`, `mount` and `replicate` cannot ask for parts.

**STO-9 — Tape export** · M5 · M · FMT-8
`export --standalone --to-tape /dev/nst0` using xc's Linux tape support, with a label and a
catalog entry; restore from tape with stock `tar`.
**Done when:** export and restore work against `mhvtl` in CI.

**Status report · 2026-12-26 · Implemented, tested with an imitated drive**

- `export SNAPSHOT --to-tape /dev/nst0` writes one tar with a volume label and a standalone repository that has a
  password of its own ([tape](crates/xb-core/src/tape.rs), over `stream::tape` of xc). Parts go to the drive as they
  are made. It goes behind the last file unless `--overwrite-tape` is given, and is read back.
- The catalog is `tapes.jsonl` on the computer with the drive, and `xxbackup tapes` shows it.
- [`test-tape.sh`](scripts/test-tape.sh) uses the `st` driver of the kernel with a drive of `tgt` over iSCSI and one of
  `scsi_debug` instead of `mhvtl`, which would need a kernel module built from source. GNU tar restores two files of
  one tape. The test fills the tape too, and finds a tape that lost its contents.
- **Open:** a real drive, more than one tape for a copy, and a way to keep the drive running if parts come slowly.

### Epic SEC — Security and cryptography

**SEC-1 — Encrypted repositories** · M2 · M · FMT-3
age layer on all objects except `XXBACKUP-FORMAT.md`, `RECOVERY.md`, `config.json`, `parts.b3`
and lock files; keyed BLAKE3 ids.
**Done when:** grep of an encrypted repository finds no plaintext path or content from the corpus;
a known-file test cannot locate a file by its plain BLAKE3.

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux arm64**

- The layer itself came with FMT-3. A [test](crates/xxbackup/tests/local.rs) now looks for
  names, link targets, tags, content and the plain digests of known files in the names and
  bytes of all objects. It finds none, also without compression, and all of them in the
  same repository without encryption.
- Sizes and times of objects, and hosts in lock files, stay visible.

**SEC-2 — Key management and recovery kit** · M2 · M · SEC-1
`key add|list|remove|passwd`, recipients: passphrase (scrypt, work factor tuned to 1 s), X25519,
SSH keys, age plugins (YubiKey, TPM). Recovery kit: a printable PDF/HTML with the repository id,
a paper key (age identity as text + QR), the restore commands and a checksum; generated at `init`
and on demand.
**Done when:** a repository is restorable from the printed paper key alone via stock `age` (in a
doomsday test).

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux arm64**

- `key list|add|remove|passwd|export` and the global `--identity FILE`. A repository
  opens with any of its passwords, with the age key of a person (X25519, post-quantum or
  a plugin's) or with the key from its recovery kit. The envelope is xc's.
- `init --recovery-kit FILE` and `key export FILE` write the kit, one HTML page to print
  with the key as text and QR code, its checksum and the commands
  ([recovery](crates/xb-format/src/recovery.rs)). The doomsday test now takes the key from
  that page, and restores with stock tools on Alpine and Debian.
- `remove` refuses the last key. Removing a key or changing the password does not
  revoke what someone copied before. Rotation is SEC-7.
- An identity that no wrapper confirms has to open an object of the repository first,
  so a wrong one cannot mix two keys in one repository.
- **Open:** SSH keys, which xc refuses as recipients. The QR code was not scanned from
  paper, and no hardware plugin was tried.

**SEC-3 — Threat model** · M2 · S · SEC-1
`docs/threat-model.md`: assets, adversaries (storage, network, compromised client, insider,
ransomware), what each mechanism defends, known limits (size/timing leaks, compression oracles).
**Done when:** reviewed by the owner; every mitigation names its story and test.

**Status report · 2026-12-24 · Written, the owner's review is outstanding**

- [docs/threat-model.md](docs/threat-model.md) names stories and tests, and what is
  planned or has no test yet. The largest gap is that a compromised client can delete
  until SEC-5 and STO-3 are done.

**SEC-4 — Signed snapshots** · M2 · S · FMT-4
Per-host minisign key, `snapshot.sig[.age]` over the stored `snapshot.json[.age]`, `check --signatures` with a trust
list; GUI shows signer.
**Done when:** a tampered or re-signed-by-unknown snapshot fails `check`; stock `minisign -V`
verifies a signature.

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux arm64**

- `key signing FILE` makes the key of a computer and shows the public half.
  `backup --sign FILE` or `XXB_SIGNING_KEY` signs, and `check --signatures FILE` wants one
  of the public keys in FILE on every snapshot. The files are those of minisign.
- Tests change a commit, replace, remove and transplant signatures, and drop the word
  that a snapshot is signed. Stock `minisign -V` accepts a signature and refuses it after
  a change ([tests](crates/xb-core/tests/signatures.rs)).
- `prune` does not pack parts of signed snapshots again, because it cannot sign for
  another computer. Their unused data goes with the last snapshot that uses the part.
- **Open:** keys with a password, a trust list for `restore`, and the signer in the GUI.

**SEC-5 — Least-privilege roles** · M2 · M · STO-3, STO-5
Documented and generated policies: backup role (put + get + list, no delete), maintenance role
(prune/delete, run from a trusted host), read-only auditor; IAM policy JSON and `authorized_keys`
lines generated by `xxbackup role print`.
**Done when:** each generated policy is tested on MinIO / `serve` to allow exactly its role.

**Status report · 2026-12-24 · Implemented; not tried on AWS**

- `xxbackup role print backup|maintenance|auditor` ([role](crates/xb-core/src/role.rs)) prints an IAM
  policy for `s3://` or a line for `authorized_keys` for `ssh://`. SFTP cannot tell adding from
  deleting, so it has no roles.
- On S3, PutObject alone could replace objects. The policies deny it without `If-None-Match`, as
  AWS describes, and deny `backup` the ledgers.
- [`test-s3.sh`](scripts/test-s3.sh) puts the policies on a bucket of Versity Gateway and tries what
  each role may and may not do. [`test-ssh.sh`](scripts/test-ssh.sh) does so over ssh. MinIO is archived.
- **Open:** a run on AWS. Versity Gateway does not know `s3:ObjectCreationOperation`, which lets
  large uploads start on AWS, so the ban on replacing was tested without large files. An
  auditor needs `--no-lock`, and prune does not wait for one.

**SEC-6 — Secret handling** · M1 · S · FD-7
`Secret` type (zeroize, no Debug), `--password-file`, `--password-command`, env `XXB_PASSWORD_FILE`,
systemd credentials (`LoadCredential=`), keyring for the desktop; no secrets in argv of child
processes.
**Done when:** a test greps logs, `/proc/<pid>/cmdline` of children and crash dumps for a canary
secret and finds nothing.

**Status report · 2026-12-24 · Implemented for the CLI**

- Passwords come from the terminal, `--password-file`, `--password-command`,
  `XXB_PASSWORD_FILE` or systemd credentials. A test looks for a canary in output,
  repository, caches and the arguments and environment of the password command.
- The scrypt work factor is fixed at 18, as `age -p` uses. A fast computer would
  otherwise pick a value that needs more memory than others have.
- **Open:** the keyring comes with the desktop app. Crash dumps are not tested.

**SEC-7 — Key rotation** · M4 · M · SEC-2
New repository identity for new objects; `--rewrite` re-encrypts old parts (repack) under the new
key.
**Done when:** after rotation and rewrite, the old identity decrypts nothing new and the doomsday
suite passes with the new key.

**Status report · 2026-12-25 · Implemented and verified on macOS and Linux arm64**

- `key rotate` gives the repository a new identity and removes all other ways in, after
  `--remove-others` if there are more than are given anew. The old identity stays in `keys/`,
  wrapped for the new one, so old backups stay readable for whoever has the new key
  ([keys](crates/xb-core/src/keys.rs)). A second new object, the new identity wrapped for itself,
  tells the key of a recovery kit from the key of a person.
- `key rewrite`, or `key rotate --rewrite`, writes parts and snapshots again for the new key, member
  for member ([rekey](crates/xb-core/src/rekey.rs)). Standalone snapshots stay standalone. Signed ones
  need `--sign`. An interrupted run goes on with the parts of the snapshots that it had finished.
- Content IDs depend on the key. So between rotation and rewrite, changed files are stored without
  looking at what the old key had stored, and after it the next backup reads every file once.
- Prune and repair read parts of both keys and write only for the new one.
- `scripts/doomsday.sh` has the mode `rotated`, whose repository was written with another key. It passed on
  Debian, with the page of the new recovery kit.
- **Open:** an unfinished backup keeps its parts for the old key until it is complete. Old key wrappers
  stay in replicas until somebody removes them there. An old recovery kit is accepted until the
  first backup after a rotation. The IDs of all chunks are in memory during a rewrite, 64 bytes for each.

**SEC-8 — KMS and Vault** · M5 · M · SEC-2
age plugin recipients wrapping the identity with AWS KMS, GCP KMS, Azure Key Vault, HashiCorp
Vault Transit; documented break-glass procedure.
**Done when:** daemon unattended start fetches the identity via Vault in an e2e test; revoking the
Vault policy stops new backups with a clear error.

**Status report · 2026-12-25 · Implemented for Vault with password commands; the clouds are only described**

- No plugin of our own: the password command asks the key service with its own program, and [the
  guide](docs/daemon.md#from-a-key-service) says how. The computer has a password of its own, wrapped by a key that never
  leaves the service. The password opens the identity. Age plugins still work with `--identity`.
- The error of a job has the end of what the command said ([password](crates/xb-core/src/password.rs)). Before, the service only
  gave the exit code and let the text into its log, whose format it broke.
- [test-vault.sh](scripts/test-vault.sh) runs OpenBao, which speaks as Vault does, and the service. A backup gets its password from there.
  Without the policy the next one fails with "permission denied" and saves nothing, the password is in no file, and
  a person restores without the key service. It passed on Linux arm64 and runs nightly in CI.
- **Open:** the commands for AWS, Google and Azure are from their documentation and were not run. The nightly run is new.

**SEC-9 — Supply chain** · M5 · M · FD-1
cargo-deny/vet in CI, `cargo-auditable` binaries, CycloneDX SBOM, reproducible builds verified by
a second builder, minisign-signed releases.
**Done when:** two independent builds of a tag are bit-identical; release artifacts verify.

**Status report · 2026-12-26 · In progress: signatures are open**

- [package-linux.sh](scripts/package-linux.sh) gives the same `.deb`, `.rpm` and tar for the same commit and tools: paths
  of the computer are taken out of the programs, times are that of the commit, lists are sorted, and the
  random numbers that a library puts in the app while it is built have a fixed seed.
- [test-reproducible.sh](scripts/test-reproducible.sh) builds twice in different folders and compares. It passed on
  Linux arm64 for all packages. The [workflow](../../.github/workflows/xxbackup-packages.yml) builds again on a second
  machine, for x86-64.
- cargo-deny checks the suite in CI, with the root `deny.toml`.
- The programs carry the list of their libraries (`cargo-auditable`), and a CycloneDX SBOM of each is beside the
  packages. [check-lists.py](scripts/check-lists.py) compares the two in the workflow.
- [vet.sh](scripts/vet.sh) runs cargo-vet for the four programs, with the public reviews of Mozilla, Google, the
  Bytecode Alliance, ISRG and Zcash. Of 1,129 libraries for all systems, 164 have full reviews there. The other
  963 are exemptions, and 2 are partly reviewed: [nobody we know of has reviewed them](supply-chain/README.md). The check notices what is new.
- **Open:** signatures. They need a key of the owner, and there is no release with xxbackup yet.

### Epic RET — Retention, integrity and replication

**RET-1 — Forget policies** · M2 · M · RES-1
`forget` with `--keep-last/-hourly/-daily/-weekly/-monthly/-yearly/-within/-tag`,
`--group-by host,paths,tags`, `--dry-run`, explanation of why each snapshot is kept (restic
parity).
**Done when:** table tests reproduce restic's documented examples exactly.

**Status report · 2026-12-24 · Implemented**

- [`retention`](crates/xb-core/src/retention.rs) has restic's rules, with `--keep-within-hourly`
  to `-yearly` as well. [Tests](crates/xb-core/tests/retention.rs) reproduce the two tables and the 100-year
  example of restic's manual, also with the reasons.
- `forget` deletes nothing. It writes a [ledger](crates/xb-core/src/ledger.rs) in
  `pending-deletes/` that names the commits. Commands treat these snapshots as gone, and prune
  (RET-2) deletes them after 24 hours. There is no command to take a `forget` back.
- Rules that would leave nothing of a group are refused, also where restic refuses only
  `--keep-tag`. `--unsafe-allow-remove-all` needs a filter, as in restic.
- **Differs:** a month before March 31 is the end of February here and March 3 in
  restic, so `--keep-within` can keep a few days more.

**RET-2 — Prune and repack** · M2 · L · RET-1, BAK-3
Two-phase: mark unreferenced parts and parts below `--max-unused` live ratio, repack live members
into new parts, write a `pending-deletes` ledger, delete after a grace period (default 24 h) once no
lock or checkpoint references them; object-lock aware.
**Done when:** a backup running concurrently with prune never loses data (randomised concurrency
test); `--max-unused 10%` is honoured; prune is resumable after a crash.

**Status report · 2026-12-24 · Implemented**

- [`prune`](crates/xb-core/src/prune.rs) holds the exclusive lock. It marks what no snapshot and no
  recent checkpoint needs in a ledger, and deletes what was marked 24 hours ago (`--grace`). Every run
  works out anew what is needed. If any commit cannot be read, nothing is deleted.
- [Repacking](crates/xb-core/src/prune/repack.rs) starts with the parts that waste most and stops at
  `--max-unused` (10% unless given) of all data, as restic counts it. Snapshots that used such a part
  get a successor with a **new ID**, since commits never change. `forget --prune` does both steps.
- [Tests](crates/xb-core/tests/prune.rs): prune stopped after each single change to the storage
  loses nothing, and the next run finishes. Three writers that back up and forget beside prunes keep the
  content of every snapshot. The limit is checked at 90%, 30%, 10% and 0%.
- Prune also removes checkpoints that are superseded, committed or a week old, lock records and
  temporary files older than a day, and empty snapshot directories.
- Objects that the storage refuses to delete (object lock) are reported and tried again next time.
- New backups do not reuse what only forgotten snapshots hold.
- **Open:** small parts are not joined unless they waste space. Prune waits for a moment without
  backups, and backups that overlap all the time can hold it off (`--retry-lock` sets how long it
  tries). Reading every manifest takes long with many large snapshots. Unfinished S3 uploads of killed
  backups need a lifecycle rule in the bucket.

**RET-3 — Check and scrubbing** · M2 · M · FMT-4
`check` (structure: every reference resolves, index agrees with `.idx`, signatures),
`--read-data`, `--read-data-subset 1/12` or `5%` for rolling scrubs, keyless `check --storage`
(`parts.b3` only).
**Done when:** each injected corruption type (bit flip, truncated part, missing part, missing idx,
bad manifest hash) is detected and named.

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux arm64**

- `check` finds and names each of the listed kinds of damage
  ([tests](crates/xb-core/tests/check.rs)), with `--read-data` or `--read-data-subset`
  for the content of parts.
- `check --storage` needs no password. It compares every stored part with the `parts.b3`
  lists. These are not signed, so it finds decay and not someone who changed both.
- `check --signatures` came with SEC-4.

**RET-4 — Repair** · M3 · M · RET-3
`repair index` (from `.idx`, or by scanning parts' trailers, or by scanning tar headers),
`repair snapshots` (drop or mark damaged files, write a new snapshot, keep the old), salvage report
listing exactly which files are lost.
**Done when:** after deleting one part and all idx files, repair yields restorable snapshots
missing only that part's files, and reports them.

**Status report · 2026-12-25 · Implemented**

- [`repair snapshots`](crates/xb-core/src/repair.rs) commits a successor for each snapshot that needs
  lost data, as prune does when it packs again. It names every file that is lost. Nothing that is
  stored changes, and the damaged snapshot stays unless `--forget` retires it.
- Before a file counts as lost, its content is looked for in all other parts and, with
  `--read-data`, in what can still be read of a damaged part. Directories, links and empty files are
  written anew from the manifest. A successor also gets new lists and a new restore kit.
- `repair index` publishes lost indexes again, from the copy in the part or from its headers. Reading
  no longer stops at a damaged index, because the copy in the part serves instead.
- [Tests](crates/xxbackup/tests/local.rs): the case of the story, with and without encryption, a
  flipped bit in a part, content that another part has, a lost restore kit of a signed snapshot, and
  that backup, prune and `check --read-data` work afterwards.
- **Open:** the lost index of an encrypted part cannot come back with the bytes that the snapshots
  name, so `check` warns of it until prune packs the part again. A damaged index has to be deleted by
  hand first, since objects are written once. Nothing repairs a snapshot whose commit or manifest is
  damaged. Backups fail while a snapshot needs a lost part, and say to run `repair snapshots --forget`.

**RET-5 — Copy and replication** · M3 · M · STO-1, XS-4
`copy --from-repo A --to-repo B [snapshots]` (re-encrypts if keys differ, dedups against B);
continuous replication of a repository to a second location (parts are immutable, so it is a
name-diff + transfer, via xs for ssh/iroh targets).
**Done when:** replicating 100 GiB to an xs target saturates a 1 Gb/s link; B passes `check
--read-data` independently.

**Status report · 2026-12-25 · Implemented (XS-4 for other computers)**

- `copy DEST [SNAPSHOT...]` reads snapshots and writes them into another repository, which has its
  own keys and shares what it has already. Snapshots that are there with the same time, host, paths
  and contents are skipped. It is the code of `export` without `--standalone`.
- [`replicate DEST`](crates/xb-core/src/replicate.rs) copies objects by name, eight at a time, and
  needs no password. Each part is compared with the digest in its name before the copy gets it. A
  snapshot goes after its parts and its commit goes last, so the copy is whole at any time and an
  interrupted run goes on where it was. `--every 10m` goes on until it is stopped.
- [Tests](crates/xxbackup/tests/local.rs): the copies pass `check --read-data` and restore the same
  files, a damaged part does not get across, and a server that only appends can hold the replica.
- On the Mac, 3 GiB went between two folders in 5.8 s, which is 4 times what a 1 Gb/s link carries.
- **Open:** no run of 100 GiB over a real link. The replica has its own retention, and what is
  forgotten only there comes back. Removed keys are reported and not removed. Signatures do not go
  along with `copy`. Plans of the daemon cannot replicate yet, only single jobs can. `replicate` does not
  notice when the replica has lost a part of a snapshot that it has: `check` there does.

**RET-6 — Stats** · M2 · S · RES-2
`stats` modes: restore size, raw data, dedup ratio, compression ratio, per snapshot/host/plan;
growth history for the GUI chart.
**Done when:** numbers match a brute-force computation on test repositories.

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux arm64**

- [`stats`](crates/xb-core/src/stats.rs) shows the size of the files, of their different
  content and of the stored parts, with both ratios, in total and `--by host` or
  `--by snapshot`. The JSON has the growth history.
- It reads commits and part indexes only. Each name of a hard-linked file counts, and
  content that `prune` could free counts as long as its part is needed.
- **Open:** numbers per plan wait for plans (DMN).

**RET-7 — Rewrite** · M4 · M · RET-2
`rewrite SNAP --exclude …` writes new snapshots without the excluded files (secrets committed by
accident, GDPR erasure), optionally forgetting the originals; prune then removes the data.
**Done when:** after rewrite + prune, no part contains the excluded content (grep with plain
BLAKE3 of the file).

**Status report · 2026-12-25 · Implemented and verified on macOS and Linux arm64**

- [`rewrite [SNAPSHOT...] -e PATTERN`](crates/xb-core/src/rewrite.rs) gives each snapshot that has such
  files a successor without them. It takes the patterns of `backup`, `--exclude-larger-than` and `-n`. If the
  first of several hard links goes, the next one takes its place.
- `--forget` forgets the old snapshots, and `prune --max-unused 0% --grace 0s` then packs all parts again that
  held the files. A [test](crates/xxbackup/tests/local.rs) looks for content, digests and names in what is left.
- **Open:** prune does not pack the parts of signed snapshots again, so what was taken out of these stays in
  parts that they share. The same content under a name that was not excluded stays, and so does everything
  in copies and replicas until it is taken out there. A rewrite cannot change the host or tags.

**RET-8 — Locks** · M1 · S · STO-1
Shared (backup) and exclusive (prune) lock objects with host, pid, time, refreshed every 5 min,
stale after 30 min; `unlock`, `unlock --remove-all`, `--retry-lock 10m`.
**Done when:** concurrency tests show prune never runs with an active backup; stale locks are
detected across hosts.

**Status report · 2026-12-24 · Implemented and verified on macOS and Linux**

- [`lock`](crates/xb-core/src/lock.rs) has shared and exclusive locks, renewal,
  `--retry-lock`, `unlock` and `unlock --remove-all`.
  [Tests](crates/xb-core/tests/locks.rs) cover both kinds and stale locks.
- `unlock` also removes a lock of this host whose process is gone.
- **Open:** prune (Epic RET) is the first command that will need the exclusive lock.

### Epic XS — xs integration

**XS-1 — Adopt the xs scanner** · M1 · M · xs LIB-1
Use `xs-scan` for BAK-1; until it exists, `// interim until xs LIB-1` walker using `rustix`
getdents64/statx in the same shape.
**Done when:** scan of 1M files is within 10% of `xs -an` on the same tree.

**Status report · 2026-12-25 · Implemented and measured on Linux arm64**

- [scan](crates/xb-core/src/scan.rs) hands the tree to `xs_scan::Scan`, with the filters of the backup, and gives its entries
  to the engine as before. The walker of xb-core is gone. Stamps are the same, so the files cache stays valid.
- 1,010,101 entries, a million of them empty files, on the disk of a container with 6 processors: 1.1 s, with a warm cache.
  `xs -an` to an empty folder took 2.6 to 2.9 s, and does more, such as sorting out what to send. To repeat it:
  `how_long_a_scan_takes` in the [tests](crates/xb-core/tests/scan.rs).
- **Open:** x86-64, a cold cache, and the budget for a whole backup without changes (§8.1) on the reference PC.

**XS-2 — Server protocol on xs-wire** · M2 · M · xs LIB-2
`xxbackup serve` frame types on xs-wire framing over ssh stdio: HELLO with protocol id and feature
bits, PUT_ONCE (streamed, BLAKE3 verified), GET/GET_RANGE, LIST, DELETE (refused when append-only),
LOCK. Pipelined: many requests in flight, as xs does.
**Done when:** conformance suite passes over a pipe with 40 ms injected RTT at ≥ 80% of line rate.

**Status report · 2026-12-24 · Implemented**

- The [protocol](crates/xb-store/src/serve/mod.rs) uses the frames and the codec of xs-wire, which
  are public already, with its own HELLO. xs LIB-2 only has to keep them stable.
- Requests have numbers and are answered in any order. Large objects go in chunks of 1 MiB,
  16 at a time, and reads in order ask for the next chunks early.
- There is no LOCK frame. A lease is a write-once object, as on every other storage, and its time
  is the one of the server.
- After a lost connection the client connects again and repeats what had no answer.
- [Tests](crates/xb-store/tests/serve.rs): the conformance suite over a socket and over a line of
  50 MB/s with 40 ms there and back, which uploads use to 92% and downloads to 99% (Mac,
  `XXB_QUIET=1`), and work over a line that breaks every 40 to 100 ms.
- **Open:** measurements on a real network.

**XS-3 — iroh transport** · M3 · M · XS-2, xs LIB-3
Reach a `serve` instance by node id through NATs (relay then direct UDP, QUIC/TLS 1.3); allow-list
of client node ids; used later by fleet agents (FLT-2).
**Done when:** a laptop behind NAT backs up to a home server behind another NAT with no port
forwarding.

**Status report · 2026-12-26 · Implemented; without a direct way it is too slow for backups**

- `xxbackup serve --listen --allow ID --restrict-to-path DIR` lets in the computers with these IDs, and
  `serve --id` prints that of this one. A repository is `iroh://ID/PATH`, or `iroh://ID@HOST:PORT/PATH` with
  `--direct`, which uses no lookup and no relay ([iroh](crates/xb-store/src/iroh.rs), over `xs_helper::session`).
- All computers that a server lets in have the same rights. The program ends no connection of its own when a computer
  is taken off the list; start the server again.
- Tested on a Mac: backup, a server that goes away and comes back, restore, append-only, the limit to a folder, and
  a computer that the server does not know ([test](crates/xxbackup/tests/iroh.rs)).
- [`test-iroh.sh`](scripts/test-iroh.sh) backs up between two container networks with address translation, on GitHub.
  They mostly find no direct way there. The public relays then let through about 55 KB/s, with up to 15 s there and
  back, so 50 MB took longer than 15 minutes. The client warns of it, and the server tells which way is used.
- A private relay on the Mac carried 50 MB in 3 to 7 s, and in 15 s with a limit of 4 MB/s.
- **Open:** a relay of one's own as an option, a direct way through two real routers, and measurements over a real line.

**XS-4 — Replication via xs** · M3 · S · RET-5, xs LIB-5
RET-5's transfer step uses xs's engine to ssh/iroh targets (parallel, verified-prefix resume).
**Done when:** an interrupted replication resumes without resending completed parts.

**Status report · 2026-12-25 · Done with xxbackup's own transport**

- `replicate` compares names and sends what is missing, eight objects at a time, with a digest check at both ends.
  `ssh://` and `iroh://` targets go through `serve`, which survives lost connections (XS-2, XS-3).
- xs has `--immutable` for this (LIB-5), but its transfer would go past the rules of `serve`: append-only, one folder,
  a quota, and part names that match their content. So it is not used.
- A [test](crates/xxbackup/tests/iroh.rs) kills a replication and counts that the next one sends only what is missing.
- **Open:** parts that were on their way when the command was killed start again, at most eight of 128 MiB.

**XS-5 — xs-blast for long fat links** · M5 · M · XS-4, xs LIB-4
Optional UDP rate-based transport for replication over high-BDP WAN links.
**Done when:** ≥ 3× TCP throughput at 100 ms RTT / 0.5% loss in the netem lab, with BLAKE3
verification.

**Status report · 2026-12-26 · Implemented and measured on Linux x86-64**

- `ssh+udp://` and `iroh+udp://` send the data of objects of 1 MiB and more with `xs-blast`, for `replicate` and for
  backups ([fast](crates/xb-store/src/serve/fast.rs)). `serve --udp-ports` allows it. Requests, answers, the key of the
  stream and all rules of the server stay on the SSH or iroh connection.
- If the port does not answer, or the stream breaks off three times, the data goes over the connection, and the user is
  told. [Tests](crates/xb-store/tests/udp.rs) do this, and lose datagrams.
- [`test-udp.sh`](scripts/test-udp.sh) copies 200 MB between two network namespaces at 1 Gbit/s with netem, on GitHub:
  25 MB/s, against 0.33 MB/s for SSH with CUBIC and 11 MB/s with BBR. `check --read-data` then reads every part.
- The test found that `xs-blast` slowed itself down below about 56 Mbit/s. That is fixed in `xs/`.
- **Open:** a real long line, restores over UDP, `iroh+udp://` without a host, and lines that lose more than 2 %,
  where `xs-blast` slows down to 1 Mbit/s.

### Epic DMN — Daemon and automation

**DMN-1 — `xxbackupd` service** · M3 · M · FD-2
System and user instances; systemd units with sandboxing (§6.5), `sd_notify`, watchdog, logind
sleep inhibitor during jobs, graceful stop that checkpoints.
**Done when:** `systemctl stop` during a backup leaves a resumable checkpoint; `systemd-analyze
security` exposure ≤ 3.0.

**Status report · 2026-12-25 · Implemented**

- `xxbackupd` serves its user, and with `--system` the whole computer. It runs on threads. The units
  are in [assets/systemd](assets/systemd/xxbackupd.service). It speaks `sd_notify` and the watchdog, and holds a
  sleep lock through `systemd-inhibit` (`caffeinate` on a Mac) while jobs run.
- A stop cancels all jobs, and backups write a checkpoint. For this a cancelled backup no longer waits for
  parts on their way, nor for a large file to be read or stored to its end. That holds for `xxbackup backup` too.
- [`test-systemd.sh`](scripts/test-systemd.sh) runs the service under systemd 257 in a container (Linux arm64):
  the exposure is 2.4, a password comes from a systemd credential, a stop during a backup of 700 MB took up
  to 3 s and the next backup went on from there, the sleep lock is there, and a hung service is started again.
- **Open:** the unit does not allow snapshots of file systems, which need `CAP_SYS_ADMIN`. A comment
  in it says what to add, which is not tested. `xxbackupd` has no man page yet.

**DMN-2 — IPC protocol** · M3 · M · DMN-1
JSON Lines over the Unix socket (`xb-proto`), versioned HELLO, subscribe to events, start/cancel
jobs, CRUD plans/repositories, answer questions; polkit actions for system-level changes.
**Done when:** the CLI's `xxbackup daemon …` subcommands and the GUI both use it; protocol fuzzed.

**Status report · 2026-12-25 · Implemented for the CLI; plans come with DMN-3, the GUI with GUI-1**

- [`xb-proto`](crates/xb-proto/src/lib.rs) has the messages and a blocking client, without the engine. A client
  reads fields and states that it does not know, so a newer daemon can add some.
- `xxbackup daemon status|repositories|add|remove|backup|jobs|watch|cancel`. `add` saves the repository of
  `--repo` and where its password comes from. A password itself never goes over the socket.
- The socket of a user is for that user and root. On that of the computer polkit decides for others, with one
  action to read and one to manage ([policy](assets/polkit/dev.xxbackup.daemon.policy)). Both need an administrator
  unless a rule says otherwise, because jobs name files of all users and can run commands as root.
- A client that does not read is disconnected and can ask for the state again. Progress comes ten times a second.
- **Open:** jobs that ended are kept in memory only (DMN-4).

**DMN-3 — Plans and scheduler** · M3 · M · DMN-2
Plan TOML: sources, excludes, destinations (with role: primary/offsite/immutable), schedule (cron
or interval, windows, jitter), conditions (on AC power, not metered, idle), retention, hooks,
drills, RPO. Missed runs catch up after sleep/boot.
**Done when:** a plan file round-trips through the GUI editor unchanged; catch-up and conditions
are tested with a fake clock.

**Status report · 2026-12-25 · Implemented; the editor comes with GUI-3**

- A plan is [`xb_proto::Plan`](crates/xb-proto/src/plan.rs), a file in `plans/`; [docs/daemon.md](docs/daemon.md)
  describes it. When a client saves a plan, only what is different changes in the file, so comments stay.
- The [scheduler](crates/xxbackupd/src/scheduler.rs) looks at the clock and the files every ten seconds. Its
  tests set the clock, the battery, the network and the idle time: missed runs, a run that was stopped or cut
  off, windows, summer time, and a clock that was set back.
- AC power comes from `/sys` or `pmset`, a metered network from NetworkManager, idle time from logind or
  `ioreg`. What cannot be found out does not hold up a backup.
- `Request::Retain` forgets and prunes as one job after each good backup of a plan.
- **Open:** the conditions were not tried on a laptop with Linux. A failed run waits
  for the next time in the schedule. Destinations are all backed up directly; copies between repositories are not
  in the plan yet.

**DMN-4 — Job queue** · M3 · S · DMN-3
Per-repository serialisation, global concurrency, priorities (manual > scheduled), cancel, history
with retention.
**Done when:** two plans to the same repository never run prune concurrently with backup.

**Status report · 2026-12-25 · Implemented**

- One job at a time writes to a repository, and a prune has it alone. Restores and checks may run beside a
  backup, and do not count for the limit of two writing jobs (`concurrent-jobs`). What people ask for comes first.
- Jobs that ended are lines in `history.jsonl`, for 365 days unless `history-days` says otherwise.
- **Open:** a job that a power cut ended is not in the history.

**DMN-5 — Notifications** · M3 · M · DMN-4
Desktop (freedesktop), email (SMTP via `lettre`), webhooks (JSON, Slack/Teams/Discord formats),
ntfy, Healthchecks.io-style start/success/fail pings; per-plan rules (on failure, on warning,
digest).
**Done when:** each channel has an integration test against a local stub.

**Status report · 2026-12-25 · Implemented**

- [`notify.rs`](crates/xxbackupd/src/notify.rs) reads `notify.toml` ([docs/daemon.md](docs/daemon.md)). Channels
  choose plans and events, or get one message a day. `xxbackup daemon notify CHANNEL` sends a test.
- Tests run the real `curl` against HTTP and SMTP stubs on this computer. An address goes to curl on
  its standard input, and errors do not repeat it.
- **Open:** nothing was sent to the real services, and TLS, a login at a mail server and desktop messages
  were not tried. The form for Teams follows Microsoft's examples for webhooks.

**DMN-6 — Metrics and logs** · M4 · S · DMN-1
Prometheus endpoint (last success time, duration, bytes, dedup, errors per plan), OTLP traces,
JSON logs to journald with structured fields; Grafana dashboard JSON in `docs/`.
**Done when:** the dashboard renders from a test Prometheus scrape.

**Status report · 2026-12-25 · Implemented; the dashboard was not opened in Grafana yet**

- `metrics`, `traces` and `log` in `daemon.toml`. All are off without it, and metrics on an address that other computers
  reach log a warning. A port that is taken stops the metrics and not the backups.
- Each job gets an OTLP trace with a span for each phase. `curl` sends it, as it does messages.
- Entries in the journal have fields, over its own socket. Values cannot add fields.
- [grafana-dashboard.json](docs/grafana-dashboard.json) asks only for what the daemon has, which a
  [test](crates/xxbackupd/tests/daemon.rs) with a real daemon checks.
- **Open:** Prometheus and Grafana themselves have not read any of it, and neither has an OpenTelemetry collector.

**DMN-7 — Policy as code** · M4 · S · DMN-3
`xxbackup plan validate|import|export|diff`; schema published; works with config management
(Ansible example).
**Done when:** invalid plans fail validation with line/column errors.

**Status report · 2026-12-25 · Implemented and verified on macOS and Linux arm64**

- `xxbackup plan validate FILE...` needs no daemon and says `FILE:LINE:COLUMN: what is wrong`, also for settings
  that parse and make no sense. `--json` has the same as a list.
- `plan import`, `plan export` and `plan diff` speak to the daemon. `diff` compares what the plans say and not
  their text, and exits with 3 if an import would change something. `export` keeps comments, and `import` checks
  all files before the first goes in.
- The [schema](docs/plan.schema.json) is for editors. A [test](crates/xb-plan/src/file.rs) fails if it lacks a setting.
- What a plan may say moved from the daemon to [`xb-plan`](crates/xb-plan/src/lib.rs), so both programs find the same mistakes.
- [docs/daemon.md](docs/daemon.md) has an example for Ansible. **Open:** it was not run with a real Ansible, and an import does not carry
  comments into the daemon's files. Copying the file does.

**DMN-8 — RPO monitoring** · M3 · S · DMN-3
Each plan has an RPO; the daemon (and console) alert when the last successful snapshot is older,
regardless of whether a job ran.
**Done when:** stopping the scheduler for longer than the RPO raises an alert.

**Status report · 2026-12-25 · Implemented for the daemon; the console comes with its own epic**

- The scheduler compares each destination with the `rpo` of its plan every ten seconds, whether or not a job
  ran, tells people once a day while it is too old, and shows it in `xxbackup daemon plans`. Before the first
  good backup the time counts from when the daemon first saw the plan.

### Epic GUI — Desktop app

**GUI-1 — Shell and navigation** · M3 · M · FD-5, FD-6, DMN-2
Sidebar, title bar search, status bar (§5.3), connection to the local daemon (or console),
reconnect and "daemon not running" empty state with a start button (polkit).
**Done when:** matches the frame of `Main.dc.html`; works with the daemon restarted under it.

**Status report · 2026-12-25 · Implemented; only tried on macOS so far**

- [`link.rs`](crates/xb-ui/src/link.rs) follows the daemon and connects again every second. Tests take the
  service away under the window and bring it back. In a dialog the Tab key stays inside.
- **Open:** Linux with Wayland and X11, and the start button with systemd and polkit. The search in the title
  bar came with GUI-11.

**GUI-2 — Overview dashboard** · M3 · M · GUI-1, RET-6
Stat cards, 3-2-1-1-0 checklist per plan (copies, media, offsite, immutable, last verification),
plans table with status/RPO, storage growth chart, recent activity.
**Done when:** matches `Main.dc.html`; each checklist item links to what fixes it.

**Status report · 2026-12-25 · Implemented**

- The daemon measures a repository after a job that writes, at most every six hours for backups, so the page
  opens no repository. A copy counts for the rule only after a good backup. Pictures of the window with a real
  daemon were compared with the artboard on macOS.

**GUI-3 — Plans list and editor** · M3 · L · GUI-1, DMN-3
Editor tabs Sources / Schedule / Retention / Destinations / Hooks / Advanced, with live
validation, exclude preview (files matched), retention preview (which existing snapshots a policy
keeps), schedule preview (next 5 runs).
**Done when:** matches `PlanEditor.dc.html`; every plan TOML field is editable; round-trip test.

**Status report · 2026-12-25 · Implemented; differences from the artboard below**

- [`form.rs`](crates/xb-ui/src/form.rs) has every field. Tests check that none is missing and that a plan with
  all of them comes back the same. The daemon checks the plan 200 ms after the last key, and counts what each
  pattern leaves out for up to ten seconds.
- Saving is refused when somebody else changed the plan meanwhile, when a new plan has the name of another, and
  when the file has a mistake. Before, the daemon replaced such a file.
- **Not as in the artboard:** folders are lines of text without sizes and without a folder dialog. There is no
  dry run against the repository, no kind of next run, and no tag that is never forgotten. Databases, command
  output, copies between repositories, part sizes and upload limits are not in a plan yet.
- **Open:** a plan cannot be removed or renamed here, and repositories are added with `xxbackup daemon add`.

**GUI-4 — Jobs and progress** · M3 · M · GUI-1
Job list (running, queued, history) and a progress view: phase, stat grid, upload sparkline, part
uploads, log with filters, cancel, "run in background".
**Done when:** matches `JobProgress.dc.html`; UI updates ≤ once per frame; cancel reflects within
250 ms.

**Status report · 2026-12-25 · Implemented**

- Updates are drawn at most every 16 ms. Cancel shows before the daemon answers, which a test checks.
- Stored parts are lines of the log, not rows with their own progress. The log has what came while the window
  was open.

**GUI-5 — Snapshot browser** · M4 · L · GUI-1, RES-2
Timeline (by plan/host, zoomable), tree of a snapshot from the catalog, file versions panel
(every version of the selected file across snapshots), diff against previous, actions Restore /
Mount / Download as archive / Copy path.
**Done when:** matches `Snapshots.dc.html`; 1M-entry snapshot browsable within budget.

**Status report · 2026-12-25 · Implemented; mounting from the app is not tried yet**

- [`snapshots.rs`](crates/xb-ui/src/snapshots.rs) shows the timeline, the folders, what changed and the versions
  of a file. The daemon ([`browse.rs`](crates/xxbackupd/src/browse.rs)) reads them from the catalog and keeps a
  repository open for ten minutes after the last question.
- In a snapshot with a million files a folder opens in 5 ms and its changes take 140 ms at most (Apple silicon,
  release build). Versions are searched for two seconds at a time, the newest first, and appear as they are found.
- **Not as in the artboard:** the panel does not name the part and member that have a file, because the catalog
  does not know them, and it has no Compare. A list ends after 200,000 rows.
- **Open:** the Mount button on a Linux desktop. It runs `xxbackup mount` under `$XDG_RUNTIME_DIR/xxbackup`, also
  after the window closes, and is not there for the repositories of the computer's service, whose passwords only
  root can read. macOS has no mount yet.

**GUI-6 — Restore wizard** · M4 · M · GUI-5, RES-4
What (selection), where (original location / other folder / download as archive), conflicts (xc
policies), verify, dry-run summary, then progress (GUI-4). Questions from xc's conflict model
appear as dialogs.
**Done when:** matches `Restore.dc.html`; restore to original location requires an explicit
confirmation naming how many files will be replaced.

**Status report · 2026-12-25 · Implemented; differences from the artboard below**

- [`restore.rs`](crates/xb-ui/src/restore.rs) asks the daemon for a dry run after every change, and cannot start
  before its answer. When files would be replaced or deleted, in any place, a second question names how many.
  A test checks both, and Escape at each step.
- `only` in the options of a restore names files byte for byte, so that no name is taken for a pattern. The new
  job `dump` writes an archive, or one file as it is, and never replaces a file. A dry run also finds how much
  has to be read from the repository.
- **Not as in the artboard:** there is no Ask each time, because the second question takes its place, and no
  choice about owners and attributes, which are always restored as far as the daemon may. It shows no signature.
- **Open:** ZIP and 7z need a daemon built with the feature `zip`, and the wizard says so when it was not. Folders
  are typed, without a dialog to choose one. It cannot ask for parts in cold storage.

**GUI-7 — Repositories** · M4 · M · GUI-1, SEC-2
List with backend, encryption, immutability window, size, dedup, last check, health; add/init
wizard per backend with connection test; keys tab (add/remove, print recovery kit); actions
check, prune, unlock, replicate.
**Done when:** matches `Repositories.dc.html`; init wizard creates S3 + object lock on MinIO.

**Status report · 2026-12-25 · Implemented; differences from the artboard below**

- [`storage.rs`](crates/xb-ui/src/storage.rs) is the page and [`storage_dialog.rs`](crates/xb-ui/src/storage_dialog.rs)
  has its dialogs. The daemon opens a repository once to tell its keys and its lock. The commands to restore
  without xxbackup are those that restored an encrypted test repository in a Debian container.
- [`manage.rs`](crates/xxbackupd/src/manage.rs) of the daemon tests a place, makes or adds a repository, adds and
  removes keys, gives out the recovery kit and ends locks that were left behind. `scripts/test-s3.sh` makes a
  repository with Object Lock this way on Versity Gateway, which took the place of MinIO.
- A new repository needs a connection test first. Compliance mode asks a second time. After an encrypted
  repository is made the dialog goes on to its recovery kit, which it saves in a new file with mode 0600.
- The daemon refuses to remove the key that it uses itself, and to replace a password file.
- **Not as in the artboard:** keys have no names, since the format stores none. In place of the last full read and
  unused space are the last check and the last restore drill, because the daemon measures neither. The location
  of a tape is missing with the tape itself.
- **Open:** key rotation is only in the command line. Settings of a repository, such as limits, cannot be edited.
  Replication needs both ends in the list, and a new copy cannot be added there first. Credentials of storage
  services stay in the environment of the daemon. The text field of mkit does not erase a typed password from
  memory.

**GUI-8 — Settings** · M4 · S · GUI-1
Daemon, notifications, bandwidth, appearance (UI scale), about (versions of xc, xs, format).
**Done when:** every setting persists and applies without restart where possible.

**Status 2026-12-25: done.** The page changes `daemon.toml` and `notify.toml` through the daemon, which
keeps the comments in them. All settings count at once, but for the address for metrics, and the page says
so. Channels can be added, changed, tested and removed, and the list shows no more of an address than its
host. Limits are per repository and count from the next job. The size of text is kept in
`~/.config/xcalibur/xxbackup/desktop.json`, or comes from `XCAL_XXBACKUP_SCALE`. A daemon test and a
window test cover saving. Checked on the Mac (arm64) with pictures at 80, 100 and 130%. Open: About says
that xc and xs are of the same build and not their versions, because they have no numbers of their own yet.

**GUI-9 — Onboarding (3-2-1 in five minutes)** · M4 · M · GUI-3, GUI-7
First run: pick what to protect (suggested: home, /etc, databases detected), pick a local disk and
an offsite target, turn on encryption, print the recovery kit (cannot continue without confirming
it was saved), run the first backup and a first drill.
**Done when:** a new user reaches a scored 3-2-1-1-0 plan without leaving the wizard (usability
test with the owner).

**Status report · 2026-12-25 · Implemented; the usability test with the owner is open**

- [`guide.rs`](crates/xb-ui/src/guide.rs) has five steps: what to protect, a copy near, a copy elsewhere,
  recovery kits, and the first backup with a drill and the score. It opens by itself when the service has no plan
  and no repository, and from the overview while there is no plan. Repositories are made in the dialog of GUI-7.
- [`suggest.rs`](crates/xxbackupd/src/suggest.rs) of the daemon looks for homes, `/etc`, other disks, and
  databases, also in containers of Docker. Only homes are chosen at first, and `/etc` for the daemon of the
  system, because a database that asks for a password would let the whole backup fail.
- For each encrypted repository somebody has to say that its kit is in a safe place. The copy elsewhere can be
  left out for now, and the guide says which rules that breaks.
- The plan runs daily, keeps 7 days, 4 weeks and 12 months, prunes, warns after 3 days, and has a drill every
  30 days. A plan that is there already is never replaced.
- Checked on the Mac (arm64) with a window test and with a real daemon that began empty: backups to two test
  folders, drills from both, 3 of 5 rules met, as neither is locked or on other media.
- **Open:** a run on a Linux desktop, a real offsite place, and detection of real databases.

**GUI-10 — Tray and notifications** · M4 · S · GUI-1, DMN-5
StatusNotifierItem with state (ok/running/warning/failed), "Back up now", open app.
**Done when:** works on KDE Plasma Wayland.

**Status report · 2026-12-25 · Implemented; not yet seen on KDE Plasma**

- [`xxbackup-tray`](crates/xxbackup-tray) is a program of its own without a window or graphics libraries. Its icon
  has a shape for each state. The menu says in words how the backups are, runs a plan, and opens the app. An error
  of a click comes as a message of the desktop. The messages about jobs are those of DMN-5.
- The Settings page of the app lets it start after each login, with an entry in `~/.config/autostart`.
- `scripts/test-tray.sh` runs it in a Debian container on a D-Bus session of its own with the real daemon and a
  stand-in for the tray: it starts before both, says each state, runs a backup, shows one that failed, opens the
  app and ends. It passes on Linux arm64.
- **Open:** a look at it in KDE Plasma on Wayland, which the story asks for, and in GNOME, which needs an
  extension for tray icons. Only the daemon of one user or of the computer is shown, not both.

**GUI-11 — Global search** · M4 · M · GUI-5, RES-2
Title bar search across all snapshots (name, path, hash), results grouped by file with version
count, open in browser or restore directly.
**Done when:** search budget of RES-2 holds through the GUI.

**Status report · 2026-12-25 · Implemented; only tried on macOS so far**

- The daemon answers `search` for one repository with `Catalog::search`: a part of the path that reaches into the
  name, a pattern with `*` or `?`, or a whole BLAKE3. Each file comes once, with its versions, its snapshots and
  the newest of them. At most 200 come, and the page says when there are more.
- [`search.rs`](crates/xb-ui/src/search.rs) asks all repositories at once, never one twice at a time. If there are
  snapshots whose lists were not read yet, it shows what is known and goes on.
- Over 365 snapshots of 1M files (synthetic, release build, Mac, warm) a search took at most 0.33 s in the
  catalog. The socket and the window add little, but that was not measured with a repository of this size.
- There is no artboard for the page.
- **Open:** Linux. The first search in a repository reads the lists of all snapshots. Matches come in the order of
  their paths and not by how well they fit.

**GUI-12 — Accessibility and keyboard** · M4 · S · GUI-*
§8.3 walkthrough; shortcuts sheet.
**Done when:** every screen is usable by keyboard only; contrast test passes.

**Status report · 2026-12-25 · Implemented; screen readers and Linux are open**

- [`keys.rs`](crates/xb-ui/src/keys.rs): a page or dialog scrolls to the control that the Tab key gets to. The files,
  the timeline and the matches are one stop each, and arrow keys go through all rows, also those that are not
  drawn. Page Up and Page Down scroll any page.
- F1, or the button at the bottom, opens a sheet with the shortcuts. Ctrl and a digit opens a section, Ctrl+F the
  search, and Ctrl+B starts a backup.
- Tests do without the mouse: the snapshot browser, the search, the sections, the sheet, and a page that is longer
  than its window. The contrast test of GUI-1 passes at 4.5:1.
- **Open:** nobody has used it with a screen reader. The rows of these lists do not tell it which one has the
  keyboard. Hosts and Reports have only a text so far.

### Epic FLT — Enterprise fleet

**FLT-1 — Console server** · M5 · L · DMN-2
`xb-console` (axum, Postgres): hosts, plans, repositories, jobs, alerts, reports; REST/OpenAPI;
agents push state; console never holds repository keys unless escrow is configured.
**Done when:** 1,000 simulated agents report every minute with p99 API latency < 100 ms.

**FLT-2 — Agent enrollment** · M5 · M · FLT-1, XS-3
`xxbackupd enroll --token …`; agents connect outbound over iroh (node id pinned) or mTLS; token
expiry and revocation.
**Done when:** a revoked agent is refused within one heartbeat.

**FLT-3 — Central policies** · M5 · M · FLT-1, DMN-7
Host groups (labels), policies assigned to groups, local overrides allowed/forbidden per policy,
drift detection.
**Done when:** changing a group policy reaches 1,000 agents in < 2 minutes.

**FLT-4 — RBAC and SSO** · M5 · M · FLT-1
OIDC (Keycloak, Entra ID, Okta, Google), roles (admin, operator, restore-only, auditor), scoped to
host groups; restore requests can require approval (four-eyes).
**Done when:** each role is enforced on every API route (generated test from the route table).

**FLT-5 — Audit log** · M5 · M · FLT-1
Append-only, hash-chained audit events (who restored what, key changes, policy changes, deletions),
exportable to syslog/SIEM; the chain head is anchored in the repository periodically.
**Done when:** tampering with any stored event breaks verification.

**FLT-6 — Reports and compliance** · M5 · M · FLT-1, RES-8
Per group/host: success rate, RPO compliance, 3-2-1-1-0 score, drill results with measured RTO,
storage and growth; scheduled PDF/CSV.
**Done when:** a report reproduces numbers from raw job history.

**FLT-7 — Multi-tenancy and quotas** · M6 · M · FLT-4
Tenants with separate keys, repositories and admins (MSP use); quotas and usage billing export.
**Done when:** no API path returns another tenant's data (tested).

**FLT-8 — Fleet views in the desktop app** · M5 · M · FLT-1, GUI-1
Hosts and Reports sidebar sections, host detail (plans, last snapshots, alerts), console
connection profile.
**Done when:** matches the Hosts artboard (to be added to the canvas at M5).

**FLT-9 — Console resilience** · M6 · S · FLT-1
Console backs itself up with xxbackup; HA guidance (Postgres replication); agents keep running
plans when the console is down.
**Done when:** killing the console for a day loses no backups and the backlog syncs on return.

### Epic QA — Quality and release

**QA-1 — Benchmark lab** · M2 · M · BAK-2
Reproducible corpora (kernel trees, photo library, VM image, maildir, 1M small files),
`scripts/bench/` running xxbackup, restic and borg with hyperfine; results JSON and a markdown
table; CI performance gate on a fixed runner.
**Done when:** §8.1 is measured and published in `docs/performance.md`.
**Status report · 2026-12-24 · Implemented; measured at a quarter of the size, not on the reference PC**

- `scripts/bench/run.sh` makes five corpora, runs xxbackup, restic and borg with hyperfine and writes
  JSON and a table. The kernel trees are replaced by generated source files, so nothing is downloaded.
- [Results](docs/performance.md): **a first backup takes 1.4 to 1.8 times as long as restic's** (1.8 to 2.6
  before three changes to how content is hashed and encoded), where §8.1 wants 1.5 times as fast.
  Restoring small files is 1.7 to 10 times as fast as restic.
- A large file is now restored by up to eight threads when they have nothing else to do. 2 GiB took
  4.2 s instead of 6.6 s on a Mac, 1.1 s of which is scrypt, with 470 MB of memory (318 MB before).
- **Open:** a run at full size on the reference PC, a gate in CI, which needs a fixed runner, and the results
  on the `bench-data` branch. The first backup still misses its budget for time, and
  maybe the one for memory. One thread copies all new content into a temporary tar (BAK-2).

**QA-2 — Fuzzing** · M2 · M · FMT-4, DMN-2
cargo-fuzz targets (§9.2) with corpora; OSS-Fuzz-style nightly runs.
**Done when:** each target runs 1 h nightly without crashes.
**Status report · 2026-12-24 · Implemented; the first nightly run is outstanding**

- [Eleven targets](fuzz/README.md) (ten at first, `ipc` came with DMN-2) read parts, indexes, records, manifests, checkpoints, both sides of the
  server protocol, imported tars and typed keys. Two more things are checked than crashes: an entry means
  the same when it is written again, and neither restore nor the server writes beside its directory.
- `fuzz/fuzz.sh` needs only the pinned toolchain. Starting inputs come from a real repository.
- On a Mac every target ran at least 10 minutes, `restore` and `server` 15, without a failure in
  xxbackup, and 20 seconds each on Linux arm64. The starting inputs of `restore` hold `..`, absolute paths and links that lead outside.
- The [workflow](../../.github/workflows/xxbackup-nightly.yml) gives each target a minute on a pull
  request and an hour every night.
- **Open:** an hour of each target in CI, and the frames of the desktop app (DMN-2).

**QA-3 — Crash and fault injection** · M2 · M · BAK-4
Fault-injecting backend (errors, latency, partial writes, reordering, eventual list consistency),
kill -9 loops, ENOSPC, fsync failure emulation.
**Done when:** 1,000 randomised crash runs leave every repository passing `check --read-data`.
**Status report · 2026-12-24 · Implemented and verified; power loss is only checked by its system calls**

- [Failing storage](crates/xb-core/tests/faults.rs): random backups, forgets and prunes on storage that
  crashes, fails once or often, loses answers, fills up, lists late, delays requests and refuses deletion.
  After each run every committed snapshot is read whole. 40,000 runs passed, 24,973 of which failed as
  they should.
- Four bugs put in on purpose, in prune and publication, are all caught. The first version of the test
  missed all four, so its passing runs had meant little.
- [A killed program](crates/xxbackup/tests/killed.rs): `kill -9` at random moments, then `unlock`,
  `check --read-data` and a restore that must match. 1,000
  runs passed on the Mac, 844 of them killed before the command was done.
- Traced on Linux, all 30 objects of a small init, backup and prune were flushed before they got their
  name, and their directories after it.
- CI runs 100 and 24 of these runs on each change, and 40,000 and 1,000 every night.
- **Open:** real power loss with `dm-log-writes`, which the test computer's kernel does not have.

**QA-4 — Documentation** · M4 · M · —
User guide (docs site like Blackbird's), CLI reference, runbooks (restore a host, lost key,
ransomware response, rotate keys, migrate repository), and "restore without xxbackup" guide.
**Done when:** runbooks are exercised in a tabletop drill.

**Status report · 2026-12-25 · Implemented; no docs site, and no person has tried the runbooks**

- [README](README.md), a [user guide](docs/guide.md) and [runbooks](docs/runbooks.md) for a computer that is gone, a
  lost password, ransomware, a new key, new storage and a damaged repository. [RECOVERY.md](docs/RECOVERY.md) is the
  guide for a restore without xxbackup. The reference of the commands is the generated man pages.
- [`test-runbooks.py`](scripts/test-runbooks.py) stands in for the tabletop drill: it brings about each situation, runs
  the commands of the page as they are printed, and compares the files. It passes on macOS.
- Writing them found that `--help` described `copy`, `export`, `forget` and `serve` with the text of a group of
  options, and that an old recovery kit could pass for a current one right after `key rewrite`. Both are fixed.
- **Open:** the steps with systemd and with cloud services are not run by the test. The suite has no docs site, so
  these are pages in the repository.

**QA-5 — Packaging** · M4 · M · —
Static musl CLI/daemon, AUR (`-git` and release), AppImage for the desktop, deb/rpm, container
image for `serve` and the console, systemd units and polkit policy.
**Done when:** fresh installs on Arch, Debian and Fedora VMs run a backup from the packaged files.

**Status report · 2026-12-25 · Implemented for Debian, Fedora and Arch; there is no AppImage**

- [packaging/](packaging/README.md): `xxbackup` with static programs, units, polkit policy, manuals and completions,
  and `xxbackup-desktop` with the app and the tray icon. [package-linux.sh](scripts/package-linux.sh) makes `.deb`, `.rpm`
  and a tar. No package turns a service on, and removing one leaves settings and backups.
- [test-packages.sh](scripts/test-packages.sh) installs them on fresh Debian 13 and Fedora 43 with systemd, in
  containers and not in VMs, on arm64. The service makes a backup by a plan, and the restore is the same. The app was opened on
  a virtual X screen with Vulkan in software, which was its first run on Linux.
- The [server image](packaging/server/Dockerfile) takes backups over ssh from keys with a role. The console is not
  built yet (FLT-1), so it has no image.
- PKGBUILDs for the AUR, `xxbackup-git` and `xxbackup`. The [workflow](../../.github/workflows/xxbackup-packages.yml) builds the first
  one, and the other packages on x86-64 and arm64. Its first run passed.
- Trying them found that a restore refused symlinks that lead out of the target (RES-4), and that `daemon add` ignored
  `XXB_PASSWORD_FILE`. Both are fixed.
- **Open:** an AppImage needs the AppImage runtime from another project. xxbackup is not part of
  the releases of the suite, and nothing is in the AUR or a registry, which is for the owner to decide. A real
  desktop with Wayland was not tried.

**QA-6 — Format freeze and external review** · M6 · M · all FMT, SEC
Third-party cryptography and format review; fix findings; declare format v1 frozen.
**Done when:** review report is filed and every finding is resolved or accepted in §13.

---

## 11. Milestones

Current: **M5 without the fleet**. The owner skips the console and its stories (FLT-1 to FLT-6, FLT-8) for now, so what
is left are the signatures of SEC-9. SEC-8, STO-9 and XS-5 are implemented. M1 to M4 are in `main`.

**M1 state · 2026-12-24.** The stories are implemented except XS-1, which waits for
xs LIB-1. Two exit criteria are open (BAK-2): throughput within 2× of §8.1, and a
measurement of memory with 10M files. All tests pass on macOS except two in `xb-store` that
need file names APFS refuses. Doomsday passes on Debian and Alpine.

**Review deferral · 2026-12-19.** The owner asked to defer reviews and continue
implementation. M1 starts from the verified xxbackup M0 work. The M0 owner
format review and shared CI findings remain open.

**M0 review preparation · 2026-12-19.** The local `codex/xxbackup-m0`
candidate starts from `main` at `949bea8d`. It includes the xxbackup changes and
their shared workspace, documentation and CI wiring. Its lockfile retains
the existing versions and adds the packages needed by xxbackup. The shared
CI job installs b3sum 1.8.7 for the stock-tool checks. Ubuntu 24.04's b3sum
1.2.0 fails the required carriage-return escape. The format and recovery
guide specify 1.8.1 or newer.
The isolated candidate passed the locked all-targets build, formatting,
Clippy, all 46 tests under Cargo and nextest, and the Debian recovery suite.
The candidate is open as [draft PR #2](https://github.com/s4njee/xcaliburv2/pull/2).
Both the hosted xxbackup job and the Debian recovery job passed at `b1ad3437`. The
[shared CI run](https://github.com/s4njee/xcaliburv2/actions/runs/50468609255)
finished red. All 11 jobs that failed also failed on the
[baseline CI run](https://github.com/s4njee/xcaliburv2/actions/runs/49792452089).
The shared audit reported the same `ttf-parser` and `owned_ttf_parser`
findings. At follow-up `2a4e486a`, the expanded newline-path fixture passed
in the [hosted xxbackup job](https://github.com/s4njee/xcaliburv2/actions/runs/50471252829/job/155732713424)
alongside all 46 tests. The [hosted Debian recovery job](https://github.com/s4njee/xcaliburv2/actions/runs/50471252773/job/155732636829)
and the [manually dispatched Debian, Alpine and FreeBSD recovery jobs](https://github.com/s4njee/xcaliburv2/actions/runs/50471834442)
passed with the expanded fixture. The
[follow-up shared CI run](https://github.com/s4njee/xcaliburv2/actions/runs/50471252829)
finished with 13 failures. Twelve of those jobs also failed on the baseline,
including the workspace dependency audit with the same two findings. The
[xsh transfer test](https://github.com/s4njee/xcaliburv2/actions/runs/50471252829/job/155732713421)
measured 117.2 MiB on the preferred link against a 120 MiB threshold. That test
passed on the baseline and the initial PR head. The follow-up touched only
xxbackup files. At `d7232cd5`, the Debian recovery job validated the schemas
and restored the hand-built §10 vector byte for byte. The
[hosted recovery matrix](https://github.com/s4njee/xcaliburv2/actions/runs/50473309306)
passed on Debian, Alpine and FreeBSD. All 46 tests passed in the
[hosted xxbackup job](https://github.com/s4njee/xcaliburv2/actions/runs/50473173514/job/155738720835).
The [shared run](https://github.com/s4njee/xcaliburv2/actions/runs/50473173514)
finished with 12 failed jobs, each of which also failed on the baseline.
The workspace audit repeated both dependency findings. The
[xsh transfer test](https://github.com/s4njee/xcaliburv2/actions/runs/50473173514/job/155738720860)
passed on this commit. Owner format review and the workspace-wide CI gate
remain open.

| Milestone | Stories | Exit criteria |
|---|---|---|
| **M0 — Format first** (3 weeks) | FD-1, FD-2, FMT-1, FMT-2, FMT-4, FMT-5, FMT-6 | Hand-built snapshots from a test tree restore byte-exactly with stock tools in CI; spec reviewed by the owner. |
| **M1 — Local backup and restore** (4 weeks) | FD-7, FMT-3, BAK-1..3, BAK-6, BAK-7, BAK-12, RES-1, RES-4, STO-1, RET-8, SEC-6, XS-1 | `xxbackup init/backup/snapshots/restore/check` against a local repository; dedup and metadata fidelity proven; performance within 2× of §8.1. |
| **M2 — Remote, encrypted, retained** (6 weeks) | BAK-4, BAK-5, BAK-8, BAK-9, BAK-11, FMT-7, FMT-8, RES-2, RES-3, RES-5, RES-7, STO-2..5, SEC-1..5, RET-1..3, RET-6, XS-2, QA-1..3 | restic-parity CLI on S3 (object lock), SFTP and `serve`; prune safe under concurrency; §8.1 budgets met; fuzzing and crash suites green. |
| **M3 — Daemon and GUI core** (5 weeks) | FD-3..6, DMN-1..5, DMN-8, GUI-1..4, RET-4, RET-5, XS-3, XS-4 | Scheduled plans with notifications and RPO alerts; desktop app shows overview, plans, jobs; replication to a second site. |
| **M4 — Restore experience and polish** (5 weeks) | BAK-10, RES-6, RES-8, STO-6..8, SEC-7, DMN-6, DMN-7, GUI-5..12, RET-7, QA-4, QA-5 | Daily driver: browse/search/restore from the GUI, mount, drills, cold storage, packaged for Arch/Debian/Fedora. |
| **M5 — Enterprise** (8 weeks) | FLT-1..6, FLT-8, SEC-8, SEC-9, STO-9, XS-5 | 1,000-agent fleet with SSO, RBAC, audit, reports, KMS. |
| **M6 — 1.0** (4 weeks) | FLT-7, FLT-9, QA-6 | External review done, format v1 frozen, signed reproducible release. |

Parallel slices: within M0, FMT-1 (spec) runs alongside FMT-2 (writer); in M1, BAK-6/BAK-7 vs
RES-4 once FMT-3 exists; in M3, GUI (FD-3..6, GUI-1..4) vs daemon (DMN-*) once DMN-2's protocol
types are agreed. M0's dependency requests are recorded in the
[xc backlog](../../xc/backlog.md#the-library-for-xxbackup) and the
[xs backlog](../../xs/backlog.md#library-support-for-xxbackup). Interim adapters cover
the dependencies identified in the story descriptions.

---

## 12. Open questions (owner to decide; defaults in **bold** apply until then)

1. **Theme resolved 2026-12-19.** Use **xxplorer Dark** with the owner’s near-black red tint and red accent (§5.2).
2. **Compression on by default?** "Plain tar" could mean literally `.tar`. Default: **zstd
   seekable on** (stock `zstd` decodes it; storage costs drop 30–60%); `--compression=off` gives
   literal `.tar` parts.
3. **Chunking large files.** Chunk members (`.xxb/c/<id>`) need the restore kit's `cat` step.
   Default: **on above 8 MiB** (VM images and databases otherwise re-upload whole on every change).
   Alternative: whole-file only, purer but far larger incrementals.
4. **Encryption scheme.** Default: **age** (stock tool exists, public spec). Alternative: none for
   on-prem trusted storage only.
5. **Part size.** Default: **128 MiB** (fewer objects than restic's 16 MiB, cheap repacks).
6. **Name.** Default: **xxbackup** (binaries `xxbackup`, `xxbackupd`, `xxbackup-desktop`).
7. **Web console** for the fleet in addition to the desktop app. Default: **no in v1**; revisit at M5
   (Blackbird's SolidJS console is a template if yes).
8. **Windows/macOS agents.** Default: **after 1.0**.
9. **Licence.** Default: **MIT or Apache-2.0** to match the siblings; owner to confirm, since the
   console might be a commercial product.
10. **Signing on by default.** Default: **on** with a per-host key generated at enrollment.

---

## 13. Decision log

| Date | Decision |
|---|---|
| 2026-12-06 | Plan created. xc at `e176e70` (API-10), xs C++ at `8f2ed238`, xs-rs iroh lab copy from `rs/` @ `b933b37f`, xxplorer at `c53afb2`, xxtract plan of 2026-12-06 as the convention reference. |
| 2026-12-06 | Repository = independent pax tar parts + JSON Lines manifests + `b3sum`-format lists + a POSIX restore kit; stock-tool recovery proven in CI (FMT-6). |
| 2026-12-06 | Independent parts, not GNU multi-volume tar (§4.8). |
| 2026-12-06 | Part names are the BLAKE3 of their stored bytes; snapshots commit by writing `snapshot.json` last; every object write-once. |
| 2026-12-06 | Engine on threads (xc ADR 0004); tokio confined to `xb-store`, daemon IPC and the console. |
| 2026-12-06 | The GUI talks only to the daemon (or console), never links the engine. |
| 2026-12-06 | Tar records, codecs and confined extraction come from xc; scanning and transports from xs; gaps filed as xc BKP-* and xs LIB-*, bridged by tagged interim code. |
| 2026-12-19 | FD-1 follows xcalibur MONO-2/3/4. Use the shared workspace, lockfile, CI and Rust 1.100.1 toolchain with MSRV 1.100. Scope project checks to the ten xxbackup packages. |
| 2026-12-19 | FD-2 uses xc's error codes, cancellation token, status, progress counters and conflict policies. `JobPath` encodes UTF-8 paths as strings and other paths as byte arrays. Password answers stay in process. These choices do not define the repository format or daemon IPC. |
| 2026-12-19 | FD-3 and FD-4 use xxplorer’s Dark preset (`Scheme::MkitDark`) at the owner’s request. The shared kit supplies the palette and fonts. The original Blackbird indigo stylesheet remains a regression fixture for that kit. |
| 2026-12-19 | FD-5 and FD-6 follow the owner’s updated xxplorer screenshot and the red background tint in xxplorer at `2a7f19a07d`. Use the inset content panel, neutral row selections and a red accent matched visually to the screenshot. Keep Linux window controls on KWin. |
| 2026-12-19 | FD-7 exposes the simulation as `fake-job`. Repository commands fail until implemented. JSON stdout carries the existing `xb-core` events, diagnostics go to stderr and the exit code distinguishes success from partial success. |
| 2026-12-19 | FMT-1 establishes the initial unreleased v1 draft. Offsets refer to decoded tar bytes. Hash stored snapshot objects and sign the exact stored commit before publishing it last. Checkpoints and lease renewals use new names. A standalone file may exceed the part target alone. No existing repository bytes changed. |
| 2026-12-19 | Stock b3sum rejects U+FFFD and cannot represent invalid UTF-8 paths directly. Preserve original bytes in the manifest and NUL lists, and verify through temporary hard links recorded in `verify.lst0`. Use part-qualified copy sources to disambiguate historical members with identical names. |
| 2026-12-19 | FMT-2 retains draft v1. The first writer reproduces the §10 sidecar exactly. GNU tar 1.35 silently misread short nonfinal sparse extents. Store verified zeroes to reach 512-byte boundaries and merge intersecting runs, retaining logical hashes and the original manifest map. The existing v1 example is unchanged. Release fixtures remain FMT-7. |
| 2026-12-19 | FMT-4 uses the existing draft v1 byte contract. Local publication creates the commit last through a write-once store. Retrying a snapshot ID accepts only identical existing attachments. Restore-kit generation receives the exact aliases chosen for the file checksum list. |
| 2026-12-19 | FMT-5 keeps the draft v1 restore lists. GNU tar delays directory restoration to retain fractional mtime. The kit escapes bsdtar glob patterns when deriving its selection list from raw names. |
| 2026-12-19 | FMT-6 verifies a generated plain snapshot in stock environments. The Debian and Alpine runs mount the repository read-only with networking disabled. FreeBSD uses the identical verifier in QEMU. Encoded fixtures are part of FMT-3. |
| 2026-12-19 | Preserve the existing v1 carriage-return escape in checksum lists. Pin b3sum 1.8.7 in the xxbackup CI job after reproducing the failure with Ubuntu 24.04's b3sum 1.2.0. |
| 2026-12-19 | Retain the v1 list encoding and preserve directory names ending in newlines throughout stock recovery. The expanded fixture checks the entire restored tree for unintended paths. |
| 2026-12-19 | Run the hand-built §10 format example in the Debian doomsday job. Mount its docs and checker read-only and use Debian's packaged schema validator so the check runs offline. |
| 2026-12-19 | File the five xs library requests from §7.2 in the xs backlog, retaining LIB-1 through LIB-5 and their xxbackup consumers. Link the existing xc library requests from the M0 dependency handoff. |
| 2026-12-19 | Defer reviews at the owner's request and start M1 implementation. Track the M0 format review and shared CI findings as open. |
| 2026-12-19 | STO-1 reuses the FMT-4 publication contract. Use no-replace rename on Linux with a hard-link fallback, and reserve the `.pending-` prefix for staging files. |
| 2026-12-19 | FMT-3 implements the existing v1 encoding. Keep offsets in decoded tar bytes and compute part names, sizes and attachment hashes from stored bytes. Use verified detached indexes for range reads and exercise all four layer combinations in doomsday. |
| 2026-12-24 | BAK-1 adds `xb-core::scan` and `xb-core::files_cache`. The `Scanner` trait fronts an `// interim until xs LIB-1` thread-pool walker on rustix `openat`, `getdents` and `fstatat`, which never follows symlinks. The files cache is rebuildable SQLite keyed by (source, path bytes), with the three borg modes. A ctime-only change returns `MetadataOnly`. Entries within 2 s of the backup start are not cached. `read_stable` re-reads a file that changed mid-read once, then flags it. No repository bytes changed. The 1M-file budgets in §8.1 are not yet measured. |
| 2026-12-24 | BAK-2 builds before BAK-3: `xb-core::backup` talks to a `DedupIndex` trait with an in-memory implementation that BAK-3 replaced. Add the `fastcdc` 5.0.0 workspace pin (FastCDC-2020, the algorithm the config names). Add `Repository::id_hasher` so the engine computes the same content IDs the part writer records. Derive `Hash` for `EntryType`. No repository bytes changed. A file that changes between hashing and chunk writing is retried once, then omitted with a warning, because its entry could not match the stored chunks. |
| 2026-12-24 | BAK-3 keeps the dedup index in SQLite (`DiskIndex`) behind `DedupIndex`. The trait returns `io::Result` and gains `commit`, called only after the snapshot commits. The index is a cache of part indexes and manifests: `sync` rebuilds and reconciles it, and ties between equal content go to the smaller part ID so a rebuild is order-independent. No repository bytes changed. |
| 2026-12-24 | Reuse of an older part checks its size and the digest of its index, not its whole content. Reading all old data on each backup made cost grow with the repository. `check --read-data` does the full check. format.md §8 says so. |
| 2026-12-24 | Snapshots hold sources under their absolute paths with the directories above them. Encryption is on by default: `init` makes an encrypted repository unless told otherwise. |
| 2026-12-24 | Exclude patterns use gitignore syntax, but one with a slash inside is not anchored. Sockets are skipped with a note. macOS ACLs and file flags are not stored. |
| 2026-12-24 | Restore overwrites nothing by default and always restores holes, so there is no `--sparse`. |
| 2026-12-24 | `unlock` treats a lock of this host as stale when its process is gone. A second backup on the same caches falls back to memory instead of waiting. |
| 2026-12-24 | Passphrase wrappers use scrypt work factor 18. Readers accept up to 22. No repository layout changed. |
| 2026-12-24 | A commit takes its entries as an `EntryList` on disk and leaves out parts that no entry needs. The kit has one builder, inside the commit. |
| 2026-12-24 | STO-2: S3 through OpenDAL 0.60, tested with Versity Gateway because MinIO is archived. Repositories are `s3://` addresses, and credentials never go in them. |
| 2026-12-24 | RET-2: repacking gives the snapshots it touches new IDs, because commits are never changed. The IDs show which snapshot they replace. |
| 2026-12-24 | RET-1: `forget` writes a ledger that retires snapshots and deletes nothing, because only prune deletes. |
| 2026-12-24 | BAK-5: checkpoints are Zstandard-compressed, a change to the unreleased v1 draft that no repository is affected by. Each one lists all entries, so they get rarer as a backup gets longer. |
| 2026-12-24 | RES-5: `dump` writes ZIP and 7z only when built with the feature `zip`, so xxbackup stays free of libarchive by default. |
| 2026-12-24 | RES-2: the catalog of files stores versions of entries over ranges of snapshots, not a list per snapshot. It is a cache and not part of the format. |
| 2026-12-24 | STO-4: SFTP through the system's `ssh` with `russh-sftp`, not OpenDAL, so ssh's configuration applies and no rename replaces an object. |
| 2026-12-24 | SEC-4: signing keys have no password, because backups run unattended. Prune leaves signed snapshots as they are: signing them again would vouch for what nobody verified. |
| 2026-12-24 | SEC-2: `key remove` and `key passwd` delete wrapped keys, the one exception to deletion by prune only. They hold the exclusive lock and keep at least one key. |
| 2026-12-24 | FMT-8: `export` always writes standalone snapshots and accepts `--standalone` as a word for it. The manifest gives a hard link the place of its primary, so one name alone can be restored. |
| 2026-12-24 | STO-3: the config gets the optional `object_lock`, a change to the unreleased v1 draft. Leases, checkpoints and ledgers are not locked, because running commands delete them and no restore needs them. |
| 2026-12-24 | XS-2: xxbackup's protocol has no LOCK. Leases stay objects, so locks work the same on all storage. |
| 2026-12-24 | STO-5: the server accepts no ledger from an append-only client. Forgetting needs the maintenance role. |
| 2026-12-24 | SEC-5: roles are printed, not installed. The S3 policies deny every PutObject that could replace an object. |
| 2026-12-25 | `xxbackupd` and its IPC run on threads, like the engine. There are few connections, and tokio would add a second way to do things. It asks polkit through `pkcheck` and logind through `systemd-inhibit`, so it needs no D-Bus library. |
| 2026-12-25 | DMN-3: snapshots of a plan have the tag `plan:NAME`, and its retention looks only at these from this host. So it never touches snapshots that people made, and a plan can change its sources. |
| 2026-12-25 | DMN-5: `curl` and `notify-send` send messages, as in xq, in the place of `lettre` and a D-Bus library. The daemon runs as root and so links no HTTP, mail or TLS client for them. |
| 2026-12-25 | SEC-7: a rotation deletes the wrappers of the old identity, as `key remove` does, and wraps the old identity for the new one. No objects of a new kind, so format v1 stays, with a note in its specification. |
| 2026-12-25 | BAK-10: recipes store logical dumps, uncompressed so that they deduplicate, below `/xxbackup-apps`. A failed recipe prevents the whole snapshot, because one without its database looks complete. |
| 2026-12-25 | STO-6: storage without a condition for writes is allowed. A look comes first, and only `config.json` has a name that two computers could choose. |
| 2026-12-25 | STO-8: the class is part of the address and not of the config, so no format changes. Asking for cold parts costs money, so it needs `--thaw`. |
| 2026-12-25 | STO-7: rclone serves WebDAV and not restic's protocol, which has fixed names for objects. |
| 2026-12-25 | RES-6: links lead from hosts, tags and versions to one tree for each snapshot, so a file has one inode. `mount` is in every build, since fuser needs no C library. |
| 2026-12-25 | GUI-1: the app opens a connection for each request and one for events, so a slow answer holds up nothing else. |
| 2026-12-25 | RET-7: a rewrite writes only new lists. Prune alone packs parts again and deletes, so there is one place that has to be right. |
| 2026-12-25 | RET-5: a replica is the same repository, with its ID and keys, so replication needs no password and works by name alone. It deletes nothing, so that a mistake or an attack in one place does not reach the other. |
| 2026-12-25 | RET-4: a repair changes and deletes nothing. `--sign` repairs only what the same key has signed, so nobody vouches for snapshots of others. `latest` prefers a successor to what it replaces. |
| 2026-12-25 | GUI-3: previews of exclusions and retention are calls of the daemon, because the app never links the engine. They need the right to manage, since they read folders as the daemon. |
| 2026-12-25 | GUI-6: a restore from the app names files with `only` and not with patterns, and confirms the counts of a fresh dry run. Archives are a job of the daemon, which writes a new file and never replaces one. |
| 2026-12-25 | GUI-7: passwords of new repositories and keys, and the recovery kit, cross the socket of the daemon, which only its user, root and those whom polkit lets manage it can use. `Hidden` erases them and shows nothing of them in debug output. The daemon keeps the password of a repository that it makes in `passwords/NAME` beside its settings, with mode 0600. |
| 2026-12-25 | GUI-8: settings cross the socket as `Settings` and `Channel` of xb-proto, which the daemon also reads its files with, and need the right to manage, because the address of a channel can be a secret. Bandwidth stays a limit of each repository. |
| 2026-12-25 | GUI-9: the guide does not choose databases that it finds, and accepts a word of the user that the recovery kit is safe. Saving the file alone would prove less, since it is on the same computer. |
| 2026-12-25 | RET-1: a snapshot that an interrupted prune has packed again counts once, and both versions stay or go together. A test that kills commands found that the second version pushed out another snapshot. |
| 2026-12-25 | GUI-10: the tray is a program of its own, with `ksni`, since a tray that lives in the app would be gone with its window or keep all of GPUI in memory. |
| 2026-12-25 | GUI-11: a search reads the lists that the daemon has in memory, and an answer comes within two seconds even if it is not complete yet. The page then asks again. |
| 2026-12-25 | GUI-12: a long list is one stop for the Tab key with its own row, because rows that are not drawn cannot have the keyboard. |
| 2026-12-25 | QA-4: a test runs the commands of the runbooks from the page itself, so that they cannot become wrong unnoticed. |
| 2026-12-25 | QA-5: two packages, because servers need no Vulkan. The command line and the service are static musl programs, so one build runs everywhere. `dpkg-deb` and `rpmbuild` make the packages, without another tool to trust. |
| 2026-12-25 | BAK-3: a backup waits up to a second when the repository has a snapshot of the same second, because times in the format are whole seconds. `latest`, parents and `forget` could take the older of two before. There is one order of snapshots now (`snapshots::sort`), and in it a snapshot comes after a parent of the same second. |
| 2026-12-25 | DMN-6: messages go to the journal only when `JOURNAL_STREAM` names the standard error of the service. A daemon that was started by hand below a systemd service wrote nothing to the terminal before. |
| 2026-12-25 | RET-2: a prune no longer fails when a waiting backup renames the temporary file of its lock record while the prune looks for old ones. Only the job failed. That step runs after the deletions and takes nothing that is in use. |
| 2026-12-25 | RES-4: symlinks that are absolute or lead out of the target come back as they were. xc refused them, which left out much of `/etc`. Nothing is written through a link. (At first xb-core made them itself. Since LIB-12 of xc has `links_out`, the `Restorer` does.) |
| 2026-12-25 | SEC-9: a package depends on the commit and the tools alone. The size that a `.deb` states is counted from the lengths of its files, because what they take on the disk differs between file systems. |
| 2026-12-25 | XS-1: the scan is that of xs, behind the trait `Scanner`, which tests replace. |
| 2026-12-25 | M5: the owner skips the central server for companies for now (FLT-1 to FLT-6, FLT-8). Verifiable releases (SEC-9) and keys from a key service (SEC-8) go on. |
| 2026-12-25 | XS-3: the protocol of `serve` goes through one QUIC stream, with a protocol name of its own. The lookup and the relays are those that iroh comes with, and `--direct` does without them. A server that listens needs `--allow` and `--restrict-to-path`, because no ssh account limits what it can touch. |
| 2026-12-25 | XS-4: `replicate` keeps xxbackup's own protocol and does not call `xs --immutable`, which would go past the rules of `serve` and saves nothing, as finished parts are not sent again either way. |
| 2026-12-25 | SEC-8: key services are asked by the password command and not by an age plugin. Their programs know every way to sign in, and it adds no code that sees keys. Each computer gets a password of its own, so its right can be taken away while people keep theirs. |
| 2026-12-26 | STO-9: a tape gets a whole standalone repository in one tar, and not the plain files, so what leaves the house stays encrypted and can be checked. The catalog is a local file, because the format of the repository has no place for it. |
| 2026-12-26 | XS-5: the address asks for UDP (`ssh+udp://`), so plans, the service and the app need no new setting. The server has to allow it with `--udp-ports`. Only the data of large objects goes that way, so no request depends on it, and a failure costs time but no copy. |
| 2026-12-26 | SEC-9: the list of cargo-vet is xxbackup's own and is checked at night and with changes to it, not in every pull request of the suite, because other projects change shared versions. What was in use on this day is exempt and named as reviewed by nobody. The packages need fixed versions of cargo-auditable and cargo-cyclonedx, or the bytes would differ. |
