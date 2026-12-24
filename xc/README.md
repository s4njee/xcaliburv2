<div align="center">

<img src="docs/assets/xc-icon-dark.png" alt="xc icon" width="128" height="128">

# xcompress

**`xc`: one archiver for tar, ZIP, 7z and RAR.**<br>
Create, list, browse and extract with one command, a live progress view, and extraction that stays inside its destination.<br>
Ships with **`xct`**, a Rust port of the GNU tar command line.

[![CI](https://github.com/s4njee/xcaliburv2/actions/workflows/ci.yml/badge.svg)](https://github.com/s4njee/xcaliburv2/actions/workflows/ci.yml)
[![Rust 2024](https://img.shields.io/badge/Rust-2024%20edition-b7410e?logo=rust&logoColor=white)](../Cargo.toml)
[![MSRV 1.100](https://img.shields.io/badge/MSRV-1.100-b7410e?logo=rust&logoColor=white)](../Cargo.toml)
[![Platform](https://img.shields.io/badge/platform-Linux%20x86--64-555?logo=linux&logoColor=white)](docs/install.md)
[![Version](https://img.shields.io/badge/version-0.1.0-DC143C)](../Cargo.toml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](../LICENSE-MIT)
<br>
[![Formats](https://img.shields.io/badge/formats-tar%20%C2%B7%20zip%20%C2%B7%207z%20%C2%B7%20rar-2ea44f)](docs/formats.md)
[![Codecs](https://img.shields.io/badge/codecs-gzip%20%C2%B7%20bzip2%20%C2%B7%20xz%20%C2%B7%20zstd%20%C2%B7%20lz4-8A2BE2)](docs/formats.md)
[![Seekable zstd](https://img.shields.io/badge/tar.zst-seekable-DC143C)](docs/browsing.md)
[![GNU tar oracle](https://img.shields.io/badge/tested%20against-GNU%20tar%201.35-e67e22)](docs/interoperability.md)
[![Tests](https://img.shields.io/badge/tests-333%20passing-success)](#testing)
[![NO_COLOR](https://img.shields.io/badge/NO__COLOR-respected-555)](https://no-color.org/)

[Motivation](#motivation) ·
[Quick start](#quick-start) ·
[Formats](#formats) ·
[Usage](#usage) ·
[xct](#xct-gnu-tar-compatibility-preview) ·
[How it works](#how-it-works) ·
[Performance](#performance) ·
[Roadmap](#roadmap)

<br>

<img src="docs/assets/xc-demo.gif" alt="Terminal recording: xc creates a tar.gz from a 240 MiB tree with a live spinner row and crimson progress bar that turns green when done, creates a seekable tar.zst, shows xc info, reads one file with xc cat, extracts and verifies it with diff, then shows an error with its cause" width="900">

<sub>Real, unedited recording of <code>xc 0.1.0</code> in a 100×24 terminal: 48 source files and a 240 MiB server log (240.8 MiB, 56 entries) on NVMe, Ryzen 9 7950X.<br>
<a href="docs/assets/xc-demo.mp4">Watch it as MP4</a> · recorded with <a href="scripts/record-demo.py"><code>scripts/record-demo.py</code></a></sub>

</div>

---

## Motivation

Archiving on Unix usually means four tools and four sets of flags: `tar` for tarballs,
`zip`/`unzip`, `7z` and `unrar`, plus `pv` if you want to see how far along you are. Each has its
own idea of what is safe. GNU tar replaces existing files when it extracts, `tar -cf` leaves a
half-written archive behind when it is interrupted, and whether an archive can write outside the
directory you extract into depends on the tool and its version.

xc started from three wishes:

- **One small command set for every format.** `xc create`, `list`, `info`, `cat` and `extract`.
  The output name chooses the format, and reading detects it from the bytes, not the extension.
- **Safe by default, honest while it works.** Extraction is confined to its destination and keeps
  existing files unless you ask otherwise. Archives are published only when complete. Progress
  counts real payload bytes and never reaches 100% before the archive is finalized.
- **An engine, not only a command.** Everything lives in `xc-core`, a library with jobs, typed
  progress events, cancellation and typed errors, and no terminal I/O, so that a GUI can browse
  and extract archives with the same code the CLI uses.

Along the way it removes a limit that tar has always had. To read one file from a `.tar.gz` you
decode everything before it. xc writes `.tar.zst` as **seekable** zstd, a stream of independent
frames with a seek table at the end, so `xc cat` and a GUI can open one member the way they
would open a ZIP entry, while `zstd -d` and GNU tar still read the file as an ordinary
`.tar.zst`.

For scripts that already speak tar, **`xct`** runs on the same engine with GNU tar 1.35's command
line, tested option by option against the real thing.

|  | The usual tools | **xc** |
|---|---|---|
| Commands | a different tool and flag set per format | **`xc create` / `list` / `extract`** for every format |
| Choosing a format | flags such as `-z`, `-j`, `-J`, `--zstd`, or a different tool | **the output suffix**, or `--format` |
| Reading | you say what the archive is | **detected from its contents**, even without an extension |
| One file from a `.tar.zst` | decode everything before it | **decode only its frames** (seekable zstd) |
| Progress | none, or `pv` on the byte stream | **current file and a total bar** with rate, time left and live compression ratio |
| Errors | one line of text | **the error and each of its causes**, crimson on a terminal, plain in logs |
| Existing files on extract | replaced by default (GNU tar) | **kept by default**; `--overwrite` to replace |
| Extraction safety | varies by tool | **confined to the destination**: unsafe paths and link targets are refused and named, and destination symlinks are not followed outside the root ([how](docs/security.md)) |
| Failed or cancelled create | `tar -cf` leaves a partial archive behind | **published only when complete**, through a same-directory temp file; an existing archive survives |
| Failed or cancelled extract | leaves what was written | **undone**, replaced files included; `--keep-partial` keeps it |
| Damaged archive | stops at the damage | **the rest is recovered** with `--salvage`, and what is lost is named |
| Pipes | tar only | every format can be read from stdin and written to stdout. ZIP, 7z and RAR input goes to a temporary file first, because their directory is at the end |

## Quick start

```bash
sudo apt install build-essential pkg-config libarchive-dev
```

```bash
cargo install --git https://github.com/s4njee/xcaliburv2 --locked xc-cli
```

```bash
xc create backup.tar.zst project/ && xc list backup.tar.zst
```

## Installation

### Build from source

You need Rust 1.100 or newer, a C toolchain, `pkg-config`, and the libarchive development headers.
ZIP, 7z and RAR also need an installed UTF-8 locale at runtime.

```bash
git clone https://github.com/s4njee/xcaliburv2.git && cd xcaliburv2
```

```bash
cargo build --release --locked -p xc-cli
```

```bash
cargo install --path xc/crates/xc-cli --locked
```

That installs both `xc` and `xct`. Man pages are in [`man/`](man), and completions for bash, zsh and fish
in [`completions/`](../completions). Tab also completes the paths in an archive, once xc has listed or opened
it: `xc cat backup.tar.zst pro<Tab>`.

### Linux bundle

`scripts/package-linux.sh` builds a checksummed x86-64 GNU/Linux bundle with both binaries, man
pages and the format and compatibility guides. The [installation guide](docs/install.md) covers
verifying and installing it, and the runtime libraries it needs.

### Optional pieces

| Feature | What you need |
|---|---|
| Creating RAR archives | RARLAB's `rar` on your `PATH`. Reading RAR never needs it. |
| bzip3 (`.bz3`, `.tar.bz3`) | Build with `--features experimental-bzip3` and shared libbzip3 1.5.5+ |
| A smaller build | `--no-default-features` drops ZIP, 7z and RAR (`libarchive`), RAR creation (`rar-create`) and Linux tape devices (`tape`); add back the ones you want with `--features` |
| Legacy tar filters in `xct` (`-Z`, `--lzip`, `--lzma`, `--lzop`) | The matching program on your `PATH` |

## Formats

| Format | Create | List and extract | Stdin / stdout |
|---|---|---|---|
| `.tar` | ✅ built in | ✅ built in | both |
| `.tar.gz` `.tar.bz2` `.tar.xz` `.tar.zst` | ✅ built in; `.tar.zst` is written seekable | ✅ built in | both |
| `.zip` (including ZIP64) | ✅ Deflate or stored, via libarchive | ✅ libarchive | write to stdout |
| `.7z` | ✅ solid LZMA2, on several threads | ✅ solid and non-solid LZMA2 | write to stdout |
| `.rar` (RAR4 and RAR5) | ✅ with RARLAB `rar` installed, verified before publishing | ✅ libarchive, no helper needed | write to stdout |
| Raw `.gz` `.bz2` `.xz` `.zst` | ✅ `xc compress` | ✅ `xc decompress` | both |
| `.tar.bz3`, raw `.bz3` | 🧪 experimental build | 🧪 experimental build | both |

ZIP and 7z archives with a password open, and xc can write an encrypted ZIP or 7z, or put a whole tar inside
[age](docs/encryption.md). [Split archives](docs/formats.md#split-archives) open from any of their volumes, and
`--volume-size` writes them. Encrypted RAR is not supported yet; see the [roadmap](#roadmap).
Formats differ in what metadata they can hold. The [format matrix](docs/formats.md) and
[container notes](docs/container-backends.md) have the details.

## Usage

For the everyday cases there is no command to remember:

```bash
xc backup.tar.zst        # what is it, and what is in it?
xc -x backup.tar.zst     # extract it
xc -c project            # make project.tar.zst
```

### Create

```bash
xc create backup.tar.zst project/            # format from the suffix
xc create backup.tar.zst project/ --manifest # write backup.tar.zst.manifest
xc create backup.7z project/ notes.txt       # several inputs
xc create release.zip dist/ --level 9        # compression level
xc create backup.tar.xz project/ --smallest  # or --fast, --balanced: a level that suits the format
xc create backup.tar.zst project/ --budget 30s  # the best level that is done in this time
xc create - --format tar.gz project/ > out   # stream to stdout
xc create backup.tar.xz project/ --overwrite # replace an existing archive
```

`--level` accepts 0–9 for gzip, xz, ZIP and 7z, 1–9 for bzip2, 0–22 for zstd and 0–5 for RAR. LZ4 has no levels.
ZIP level 0 stores entries without compression.

`--manifest` writes a BLAKE3 sidecar for each named archive or shard. Use
`--hash blake3,sha256` to select a different set and write a manifest. For
`.tar.zst`, xc also embeds the manifest in a zstd skippable frame. Tar digests
are computed during creation, and sparse file digests cover their logical
contents, including holes. For ZIP, 7z and RAR, member digests come from the
staged archive. An encrypted ZIP sidecar records only the ciphertext digest
and archive information. See the [manifest format](docs/manifest.md).

Generate a sidecar for an existing archive with
`xc manifest backup.zip > backup.zip.manifest`. The command accepts `-` for stdin.
Include exports from `xc manifest --export b3sum`, `sha256sum`, or `mtree`
alongside the sidecar so recipients can check their restored files with stock tools.
[Portable verification commands](docs/manifest.md#stock-verification-tools)

Use `xc key new --sign release --protect` to make a signing key, then
`xc sign backup.tar.zst --key release` to sign the manifest with Ed25519
and ML-DSA-65. Use `xc create backup.tar.zst project/ --sign release` to
sign during creation. Adding `--reproducible` writes `SHA256SUMS` for the
archive, manifest, and signatures. Publish the public half with
`xc key show --sign release`.
Recipients can register that bundle with `xc key trust NAME PUBKEY`
so verification recognizes the signer automatically.
[Signing and key setup](docs/manifest.md#signing-a-manifest)

Name an archive `backup.tar.zst.age` to encrypt the whole of it with
[age](https://age-encryption.org/v1), names and sizes included. `xc key new laptop` makes a
post-quantum key, `-r laptop` encrypts to it, and xc then opens the archive by itself. `-r` also
takes other people's keys, which `xc key add-recipient` saves under a name. Without a recipient, xc
asks for a passphrase. Any archive opens without xc through
`age -d -i KEY backup.tar.zst.age | tar -x --zstd`. Encryption is a preview until it has had an
outside review: see [Encryption](docs/encryption.md) for what it protects.

Add `--hash blake3 --outboard` to record range proofs for members larger than
64 MiB. Use `xc cat backup.tar.zst project/video.mp4 --range 0-4095 --verify`
to verify a range against the manifest before writing it.

Run `xc create --help` for examples and per-format defaults. `xc help formats` shows what your
build supports, `xc help levels` compares measured compression settings, and `xc help presets`
shows what `--fast`, `--balanced` and `--smallest` choose.

### List and extract

```bash
xc list backup.7z                          # detected by content, not by name
xc info backup.7z                          # format, solid, sizes, encryption, comment
xc info backup.tar.zst                     # "tar.zst, seekable (16 frames)"
xc doctor                                  # what this xc can do here, and what is missing
xc extract backup.tar.zst                  # keep its top-level folder or make backup/
xc extract backup.7z -C restored           # into a directory
xc extract backup.tar.gz --here            # directly into this directory
xc extract backup.tar.gz --strip-components 1 -C src
xc extract backup.tar.zst -C restored docs/reference.md
xc extract backup.tar.zst --re-root -C restored docs/examples
xc extract backup.zip --glob '**/*.md' -C restored
xc extract backup.zip --overwrite          # replace existing files
xc extract backup.zip --skip-existing      # keep existing files and continue
cat backup.tar.zst | xc list -             # tar from stdin
```

By default, `xc extract` keeps a lone top-level archive folder as is, puts other archives in a new
folder named after the archive, and unpacks raw compressed files next to themselves. A taken
folder name gets `-2`, `-3`, and so on. Use `-C .` or `--here` to extract directly into the current
directory. Raw compressed files lose their codec suffix or get `.out` if the suffix is unknown.
With no explicit destination, stdin is buffered to inspect its layout. Use `-C` or `--here` to
stream a whole tar from stdin. Zstd input from a pipe is buffered when xc needs to look for an
embedded manifest.

When a manifest is available, `xc extract` checks each restored file's digests before publishing it.
It prefers the `.manifest` beside the archive and falls back to an embedded tar.zst manifest.
A failed check leaves the existing file in place. Use `--no-verify` to skip these checks.
[Verification during extraction](docs/manifest.md#verifying-during-extraction)

`xc extract --salvage` takes what it can from a damaged archive. It goes on past the damage, writes
only members that are whole as far as the archive can tell, and names what is lost, with exit
status 5. Without `-C` the files go to a new folder. ZIP, 7z, `.tar.zst` files over 16 MiB and
archives with a manifest have a checksum for each file or part, so nothing wrong comes back from them.
Other archives do not, and xc says so.
[What each format gives back](docs/errors.md#damaged-archives)

An extraction that fails or is stopped is undone: the destination is as it was before, replaced
files included. `--keep-partial` keeps what was extracted. Replaced files
take up space until the extraction is complete. [How that works](docs/security.md#how-it-is-enforced)

`xc extract` stops archive bombs by default. The files may be at most 1,000 times the archive's
size once past 1 GiB, and no more than the destination has free; the archive may hold at most
1,000,000 members, 256 levels deep. Declared sizes are counted before anything is written, so a
bomb is refused before it fills the disk. A member that holds more than its header says stops
at the stated size, and an xz or LZMA stream may not ask for more than 256 MiB of memory. On a
terminal xc asks before going past a limit; elsewhere it fails and names the flag that raises
it: `--max-ratio`, `--max-entries`, `--max-depth`, `--max-size` (0 turns one off), or
`--no-limits` for archives you trust. `xc info` shows the limits and the first one an archive
would pass.

Pass archive member names after the archive to extract, list or test files or subtrees. Repeat
`--glob` to combine path patterns, leave members out with `--exclude`, and use `-i` to ignore case.
An exclusion without a `/` matches at any depth, and one that starts with `/` only at the top.
`xc extract --re-root` drops the parent of each named selection. Selections from stdin are buffered
so the extractor can resolve names and hard-link targets.

When both stdin and stderr are terminals, conflicts prompt for overwrite, skip, rename, or quit.
Press `a` to overwrite all later conflicts of the same kind, `n` to skip them, or `d` for a
bounded text diff. In scripts, conflicts fail unless you choose a policy with `--overwrite`,
`--skip-existing`, `--keep-newer`, `--rename`, or `--backup`. `--no-input` disables prompting even
on a terminal. `--skip-identical` works with any policy and leaves matching files untouched.

`--sync` also removes what the archive doesn't have, for setup scripts that extract a new version over
an old one:

```bash
xc extract tool.tar.zst -C /opt --sync --overwrite --skip-identical
```

It looks only in folders that the archive holds: here, `/opt/tool` and not the rest of `/opt`. When the
archive has more than one thing at its top, or with `--strip-components`, that is the whole destination.
With member names, globs or `--exclude`, it removes only what they select. It starts after everything was
extracted, never asks, and leaves the archive itself, the home folder and `/` alone. Add `--dry-run` to
see what it would remove. What it removed can't be brought back.

### Leaving files out

`xc create` archives everything it is given unless you say otherwise:

```bash
xc create src.tar.zst project/ --exclude target --exclude '*.tmp'
xc create src.tar.zst project/ --gitignore --exclude-vcs
```

`--gitignore` reads the `.gitignore` files in the inputs, and those above them up to the top of the
repository. It does not read `.git/info/exclude` or your personal git settings; `--git` archives
exactly the files that git tracks. A `.xcignore` file has the same form and counts without an
option, unless you pass `--no-xcignore`. It has the last word over `.gitignore`. An input that you
name goes in whatever these files say, and a file of rules that cannot be read stops the command.
xc says how many files and folders it left out, and `-vv` names them.

### Trying it first

`xc create --dry-run` lists what would go into the archive and asks for no password. For a compressed
tar of 1 MiB or more it then compresses samples for a few seconds, and says about how large the archive
will be, between which sizes that is likely to be, and how long it takes on this machine. `xc extract
--dry-run` lists what would be written, replaced, skipped or refused, and where, by the conflict
policy you give. It ends with the exit status that the extraction would have, so a script can use
it as a check. Neither writes anything. A dry run reads the names and sizes in the archive and
applies the limits; it does not check the contents against a manifest. It needs an archive file,
not a pipe, and cannot be combined with `--skip-identical`.

### Raw streams

```bash
xc cat backup.tar.zst project/README.md    # one member, without decoding the rest
xc compress trace.log                      # writes trace.log.zst
xc compress --format xz first.log next.log # writes one .xz beside each input
xc decompress trace.log.zst -o trace-copy.log
xc decompress -c trace.log.zst | head
```

Without `-o`, decompression removes the known compression suffix. If the name has no known
suffix, it appends `.out` and warns. Inputs are kept by default. `--rm` verifies each named
output before removing its input. Prefer `-o` for one explicit output, and use `--` before paths
to force all of them to be inputs when a pair might look like the old `INPUT OUTPUT` form.

Use `xc c`, `xc x`, `xc l` or `xc ls`, and `xc i` as short forms. `xc test` (or `xc t`)
checks an archive without extracting it. Add a member, subtree, or `--glob`
to verify a selection, as in `xc test backup.tar.zst project/report.txt`.
For traditional tar flag bundles such as `-xzf`, use `xct`.

`xc create` stores a relative input under its own path, and an absolute one under its last
component, so `/srv/data/p` becomes `p/`. `--absolute-names` keeps the whole path, `-C DIR` finds the
inputs in another directory, and `--as SRC=DST` stores one under a name you choose:

```sh
xc create app.tar.zst -C build --as out=app-1.2 LICENSE
```

A tar keeps each file's permissions, owner, exact time, hard links and holes, and the extended
attributes that you or a program gave it, such as Finder tags. The address a file was downloaded from
stays out of it. On Linux it also stores ACLs. `xc extract` puts them back, ACLs only with `--acls`.
`--no-xattrs` leaves attributes and ACLs out, in either command. A `--reproducible` archive has none of
them, and one time for all files. ZIP and 7z don't store them.

`--files-from` reads the names from a file, or with `-` from standard input: one on each line, or with
`-0` separated by NUL bytes, as `find -print0` and `git ls-files -z` write them. `--no-recursion` adds
folders without what is in them, so the archive holds exactly what the list says:

```sh
find project -newer last-backup -print0 | xc create new.tar.zst --files-from - -0 --no-recursion
```

See [Backing up with xc](docs/backups.md) for dated archives, verification, scheduling, and restore drills.
See [Reproducible release archives](docs/release-archives.md) for tracked files and release prefixes,
and [Send and inspect archives across hosts](docs/remote-archives-xc.md) for SSH streams and HTTPS ranges.

### Look inside an archive

```bash
xc list -l backup.tar.zst             # metadata, sizes, and ratio
xc list --tree --sort=size backup.zip  # folders and their contents
xc info backup.zip                    # safety checks and space breakdown
xc view backup.zip project/README.md   # a text preview in your pager
xc browse backup.zip -C restored/      # preview and extract marked paths
```

In the browser, press Enter to open a folder or nested archive, `/` to search, Space to mark,
and `x` to extract the marked paths. Long terminal listings and reports use `XC_PAGER` or `PAGER`.
Use `--no-pager` to show them directly. Piped output is never paged.

### Compare and find

`xc diff` says what was added, removed, renamed and changed between two archives, in any two formats, or
between an archive and a folder. `--content` shows the lines of text that changed:

```bash
xc diff monday.tar.zst tuesday.zip --content
```

`xc find` says which archives hold a file, by its contents or its name. It reads only their
[manifests](docs/manifest.md), which `xc create --manifest` writes:

```bash
xc find --hash photo.jpg ~/backups
```

`xc sum` writes checksums of the files in an archive, for `sha256sum -c`, `sha512sum -c` or `b3sum -c`:

```bash
xc sum backup.tar.zst project/README.md --hash sha512
```

[More about these](docs/compare.md).

### Progress

Progress and summaries go to stderr, never into archive data, listings, or JSON. The default
`--progress=auto` draws live rows on a terminal. The scan counts discovered files and bytes before
totals are known. Extraction shows completed entries and a total when it already has an index.
An ETA appears only once recent throughput is consistent. For compression, `~` marks a provisional
ratio while the encoder is buffering, and `—` means the ratio is not available yet.

Use `--progress=always` for redirected stderr, `--progress=plain` for periodic sentences without
redraws, or `--progress=never` to turn progress and routine summaries off. `--progress=json`
writes the suite's NDJSON events to stderr instead ([docs/events.md](../docs/events.md)). CI uses plain progress
and caps periodic updates. On a dumb terminal, enabled progress is also plain. On a shared terminal,
commands such as `xc list` and `xc cat` wait until after the data before showing a summary.

`-q` leaves only errors and grouped warning totals on stderr. Use `-v` to show processed entries
and `-vv` to explain decisions such as skips and renames, independently of the progress mode.
`--warnings-file FILE` writes every warning to a new file. With `--strict`, warnings fail the
command. For create, the existing named archive is preserved when a warning prevents publication.
For scripts, `create`, `extract`, `test` and `convert` take `--json` and `--jsonl`, and `list` also
`--format` and `-0`. See [JSON for scripts](docs/json.md).
[Exit statuses](docs/errors.md#exit-status) tell a missing file, a damaged archive and a conflict
apart. An interrupt exits with status 130 and reports what was left in place when known. A second interrupt
exits immediately without waiting for cleanup. Already written stdout bytes cannot be recalled.

`--color=always` and `--color=never` override the environment. In `auto`, `CLICOLOR_FORCE` forces
colour, while `NO_COLOR` and `CLICOLOR=0` usually turn it off. `COLORFGBG` selects dark or light
colours from the background index (`XCAL_THEME=light` or `dark` overrides it), and
`COLORTERM=truecolor` selects RGB; a `TERM` naming 256 colours gets those, any other the basic 16.
The colours are the suite's, from `x-term`. `XCAL_COLORS` changes them for every xcalibur tool, then
`XC_COLORS='bar=#9b1732,muted=240'` for xc alone. The roles are `accent`, `bar`, `done`, `track`,
`muted`, `size`, `rate`, `time`, `percent`, `strong`, `error` and `warning`; a value is `#rrggbb` or
a 256-colour index. Plain progress never redraws or uses colour. Bars and marks fall back to ASCII
outside UTF-8 locales.

### Configuration

Defaults live in `~/.config/xcalibur/xc.toml`, the suite's settings folder (an existing
`~/.config/xc/config.toml` is read until that file exists). Each setting can be overridden by its
`XCAL_XC_*` variable (or the older `XC_*` name), and both by flags:

```toml
[create]
format = "tar.zst"     # for names without a known suffix
verify = true          # --no-verify turns it off
manifest = true        # --no-manifest turns it off

[extract]
on-conflict = "skip"   # ask, overwrite, skip, keep-newer, rename, backup
max-ratio = 1000       # also max-entries, max-depth, max-size ("free"); 0 for no limit

[level]
zstd = 19              # XC_LEVEL_ZSTD; also gzip, bzip2, xz, zip, 7z, rar
```

`xc config` shows every setting, its value, and where it came from (a flag, a variable, a line of
the file, or the default). `xc config --example` prints a commented file, and `--no-config`
ignores yours. Variables that other tools already read also apply, below the file: `ZSTD_CLEVEL`,
`ZSTD_NBTHREADS`, `XZ_DEFAULTS` and `XZ_OPT` (level only), and `PAGER`. `SOURCE_DATE_EPOCH` dates
reproducible archives, and `TMPDIR` holds staging files.

`-T/--threads` and `--memory-limit` bound the seekable tar.zst writer. Without them it uses every
processor the process may run on and at most 2 GiB, or half the cgroup memory limit in a
container, choosing fewer threads and then smaller frames to fit. `-v` prints the choice, such as
`zstd level 3: 8 threads, 16 MiB frames, 1.5 GiB budget`.

## xct: GNU tar compatibility preview

`xct` reimplements GNU tar 1.35's command line on the same engine, without calling `tar` at
runtime. It is a compatibility preview, not yet a drop-in replacement for every invocation.

```bash
xct cvf backup.tar project/
xct -tvf backup.tar
xct --extract --file=backup.tar -C existing-directory project/README
xct -xf backup.tar --one-top-level=restored --backup=numbered
xct -rf backup.tar added.txt
xct --delete -f backup.tar added.txt
xct -cf backup.tar.gz -I 'gzip -9' project/
xct -cf clean.tar --sort=name --exclude-vcs --exclude-caches-all project/
xct -tf backup.tar.gz --checkpoint=1 --totals
xct -c -g project.snar -f full.tar project/
xct -c -g project.snar -f delta.tar project/
```

| Area | Current support |
| --- | --- |
| Invocation | GNU old-style, clustered short options, long options and supported unambiguous prefixes |
| Operations | Create, list, extract, compare, append, update, concatenate, delete, and verify for ordinary archives |
| Selection | Positional `-C` and matching flags, file lists, `--null`, VCS and cache exclusions, `--strip-components`, `--occurrence`, and `--starting-file`. See [selection and traversal](docs/member-selection.md). |
| Interactive selection | `-w` asks before adding or extracting entries. Prompts stay separate from binary streams. See [confirmation behavior](docs/interactive.md), including the GNU tar 1.35 behavior of `--delete`. |
| Dates and cutoffs | Set archive times with `--mtime`, limit them with `--clamp-mtime`, or select newer files with `-N` and `--newer-mtime`. Dates can be textual, Unix timestamps, or taken from a reference file. See [date options](docs/date-options.md). |
| Removing sources | `--remove-files` removes successfully archived inputs after create, append, or update finishes. Excluded files and unchanged update inputs stay on disk. See [source removal](docs/remove-files.md). |
| Restore policies | Keep, skip, or back up existing files, control directory metadata restoration, and extract into a dedicated top-level directory. See [restore policies](docs/restore-policies.md). |
| Name transformations | Rename members or link targets on write or read with `--transform`. Preview effective names with `--show-transformed-names`. See [syntax and examples](docs/name-transformations.md). |
| Traversal | `--sort=none\|name\|inode`, `--one-file-system`, `--dereference`, `--hard-dereference`, and `--check-links` |
| Compression | `-z`, `-j`, `-J`, `--zstd`, `-a` and compression detection on named reads. `-I` streams through an external command. The legacy `-Z`, `--lzip`, `--lzma`, and `--lzop` switches need suitable helpers on `PATH`. |
| Hooks and reporting | `--to-command` streams regular members to a shell command. `--checkpoint`, `--checkpoint-action`, and `--totals` report archive records, including volume changes, label checks, and single-volume mutation. [Record reporting](docs/record-reporting.md). |
| Block positions and seeking | `-R` reports member positions and end markers. Regular uncompressed archives can skip unwanted payload unless you use `--no-seek`. See [record reporting](docs/record-reporting.md). |
| Report files | `--index-file=FILE` redirects member listings, block markers, and other archive reports. Standard output can still carry the archive or extracted bytes. See [report files](docs/index-file.md). |
| Warnings | Use `--warning=KEYWORD`, `--warning=no-KEYWORD`, or `--warning=none` to control [mapped diagnostics](docs/warning-controls.md) without changing the exit status. |
| Tar records | GNU, ustar, v7 and POSIX/PAX output for ordinary files, directories and links. Record padding and blocking-factor controls. `--sparse` supports old GNU and PAX 0.0, 0.1 and 1.0 layouts, including named volumes. |
| Linux metadata | `--xattrs` and `--acls` use PAX for regular files and directories. Xattrs restore only the `user.*` namespace by default, with explicit include and exclude patterns. `--selinux` preserves [SELinux file contexts](docs/selinux.md), including on symlinks. Ownership restoration depends on privileges. PAX can preserve subsecond timestamps. `--mode` accepts symbolic and octal values. See [ownership maps and permission overrides](docs/metadata-overrides.md). |
| Mutation | Named, seekable, uncompressed files, including local files and remote RMT files. `--delete -f -` also rewrites a single archive through pipes. See [delete-as-filter behavior](docs/delete-filter.md) and [remote mutation limits](docs/remote-archives.md). |
| PAX keyword controls | Use `--pax-option` to set global defaults, override per-file fields, delete keywords, or name extended headers. See [PAX options](docs/pax-options.md). |
| Incremental backups | `-g` reads GNU snapshot versions 0–2 and writes version 2. `--level=0` starts a new series. GNU and PAX dump directories support restoring deletions and directory moves with `-G`. |
| Multiple volumes | Create, list, extract, compare, append, update, and concatenate uncompressed GNU/PAX volumes using local files, seekable RMT files, or Linux tape. `-L` sets the volume size, repeated `-f` names the parts, and `-F` or an interactive prompt can supply more paths. See [multi-volume examples](docs/multi-volume.md). |
| Archive labels | Write or require a label with `-V`, or inspect the first label without reading payloads with `--test-label`. See [label examples](docs/archive-labels.md). |
| Environment | `TAPE` and `TAR_OPTIONS` for supported options |
| Remote archives | Create, list, extract, compare, and check labels on single-volume GNU RMT archives with built-in or external filters. See [remote configuration](docs/remote-archives.md). |
| Linux tape | Named Linux tape devices support physical-record I/O, mutation, and single-volume same-descriptor verification. Deletion is limited to one volume. [Usage and limits](docs/linux-tape.md). |
| Remaining parity | Complex incremental and multi-volume combinations, physical tape over RMT, some PAX block positions during multi-volume creation, GNU's full date grammar, and exact behavior for many GNU options and diagnostics. |

To restore an incremental series, run `xct -xGf` for the full backup and then for each delta in
order, against the same initially empty destination. For multi-volume backups, use `-M` and supply
each backup's volume paths in order with repeated `-f`. No snapshot file is needed for restore.
Incremental extraction can delete files not present at backup time under archived directories.

Extraction is confined to the selected destination by default. Some path and link behavior
intentionally differs from GNU tar in this preview. Before swapping binaries in existing scripts,
check the supported flags in `xct --help` and validate the workflow against GNU tar 1.35. The
[GNU tar compatibility inventory](docs/xct-compatibility.md) lists per-option status, mode
restrictions and test evidence.

## How it works

```mermaid
flowchart LR
    subgraph F["Frontends"]
        direction TB
        XC["xc<br/>create · list · extract<br/>compress · decompress"]
        XCT["xct<br/>GNU tar 1.35 CLI"]
    end
    subgraph E["Shared engine"]
        direction TB
        W["Source walk<br/>+ change detection"]
        X["Confined extractor<br/>cap-std, no symlink escapes"]
        P["Progress events<br/>entry · bytes · phase"]
        O["Atomic publication<br/>temp file → rename"]
    end
    subgraph B["Backends"]
        direction TB
        T["tar records<br/>GNU · PAX · ustar · v7 · sparse"]
        C["Filters<br/>gzip · bzip2 · xz · LZ4<br/>seekable zstd"]
        L["libarchive FFI<br/>ZIP · 7z · RAR read"]
        R["RARLAB rar<br/>RAR create, staged"]
    end
    F --> E --> B
```

The two programs are thin. `xc` and `xct` parse a command line, turn it into a job request, and
render what the engine reports. Everything that touches an archive is in `xc-core`.

- **Containers and filters are separate.** Tar is a container; gzip, bzip2, xz, zstd and LZ4 are byte
  filters that wrap it, and `xc compress` uses them on their own. ZIP, 7z and RAR handle their own
  entry codecs. Each backend advertises what it can do (stream or seek, write staging, metadata,
  progress), so neither frontend assumes every format supports stdout or a known size.
- **Streaming with bounded memory.** Entries are visited as borrowed byte streams, so listing and
  extraction never load a whole archive or member into memory. Native paths stay within about
  0.4 MiB of memory growth as payloads grow from 16 to 64 MiB.
- **Safe extraction.** Paths and link targets are checked before anything is written, and writes go
  through capability-confined directory handles (`cap-std`), so an archive cannot place files
  outside the destination, and existing destination symlinks are never followed out of it.
- **All or nothing publication.** A named archive is written to a temporary file in the same
  directory and renamed into place only after the encoder, the container writer and any helper
  verification succeed. Cancellation or failure leaves the previous file untouched.

### Seekable tar.zst

```mermaid
flowchart LR
    A["frame 1<br/>tar bytes 0 – 32 MiB"] --> B["frame 2<br/>32 – 64 MiB"] --> C["…"] --> D["frame n<br/>last bytes"] --> S["skippable frame<br/>seek table"]
```

`xc create` cuts the tar stream into independent zstd frames and compresses them in parallel.
Frames are 16 MiB at levels 0–5, 32 MiB at 6–12 and 64 MiB above, and the number of threads is
held to a memory budget: 2 GiB, or half a container's memory limit. After the last frame comes the
seek table, in the [zstd seekable format](https://github.com/facebook/zstd/blob/dev/contrib/seekable_format/zstd_seekable_compression_format.md):
one entry per frame with its compressed and decompressed size, inside a skippable frame that other
zstd readers pass over. To read a member, xc maps its tar offset to the frames that hold it and
decodes only those. `xc info` reports the frame count, and the [browsing guide](docs/browsing.md)
covers the index and its cache.

### Progress and the terminal view

The engine never draws. A job sends typed events (totals, an entry started or finished, bytes in
and out, a phase change, the final summary) to an observer, and a `Meter` turns them into a rate,
time left and a live compression ratio. The rules keep the numbers honest: bars count source
payload bytes actually scheduled for encoding, totals only grow, nothing reaches 100% before the
archive is finalized, and backends that cannot report per-file bytes (solid 7z output, the RARLAB
helper) show their real phase instead.

The CLI draws those numbers in the manner of later pip: a spinner row for the current entry, and a
heavy-line bar for the whole job in crimson that turns green and stays when the job is done, above
a one-line summary. Fields drop one by one on narrow terminals, but the rate and ratio stay. Colour
follows the terminal (24-bit with `COLORTERM=truecolor`, 256 colours otherwise, none with
`NO_COLOR` or `TERM=dumb`), glyphs fall back to ASCII outside a UTF-8 locale, and redirected
stderr gets plain log lines instead.

## Performance

From the [progress benchmark](docs/performance.md) on Linux x86-64, with stderr on a real
pseudo-terminal:

| Corpus | Payload | Throughput, progress off → on | Peak memory | First progress frame |
|---|---:|---:|---:|---:|
| One repetitive file, tar.zst | 256 MiB | 3894 → 3836 MiB/s | 11.2 MiB | 2.9 ms |
| Repetitive and random files, tar.zst | 256 MiB | 2509 → 2493 MiB/s | 11.0 MiB | 3.4 ms |
| 4096 small files, tar.zst | 16 MiB | 15.4 → 15.4 MiB/s | 12.6 MiB | 3.2 ms |

The live display costs at most about 1.6% of wall time. Every tar compression runs on all
processors ([how much that gives](docs/performance.md#compression-on-several-threads)). The
table is older than a fix that made [trees of many small files](docs/performance.md#many-small-files)
faster.

## Tech stack

| Layer | Technology | Used for |
|---|---|---|
| Language | **Rust** (2024 edition, MSRV 1.100) | both binaries and the shared engine |
| Tar | [`tar`](https://crates.io/crates/tar) plus xc's own GNU, PAX, sparse and volume record code | reading and writing every tar dialect |
| Compression | [`flate2`](https://crates.io/crates/flate2), [`bzip2`](https://crates.io/crates/bzip2), [`xz2`](https://crates.io/crates/xz2) (liblzma), [`zstd`](https://crates.io/crates/zstd), [`lz4_flex`](https://crates.io/crates/lz4_flex) | gzip, bzip2, xz, Zstandard and LZ4 filters |
| Other containers | [**libarchive**](https://libarchive.org/) through a thin FFI adapter | ZIP/ZIP64, 7z, RAR4 and RAR5 |
| RAR creation | RARLAB `rar`, run without a shell | optional RAR5 writer, verified with `rar t` |
| Filesystem safety | [`cap-std`](https://crates.io/crates/cap-std), [`rustix`](https://crates.io/crates/rustix), `libc` | confined extraction, metadata, sparse writes |
| Metadata | [`xattr`](https://crates.io/crates/xattr), [`filetime`](https://crates.io/crates/filetime) | extended attributes, ACLs, SELinux contexts, timestamps |
| CLI and display | [`clap`](https://crates.io/crates/clap), [`indicatif`](https://crates.io/crates/indicatif), [`console`](https://crates.io/crates/console) | argument parsing, progress bars |
| Dates | [`parse_datetime`](https://crates.io/crates/parse_datetime) | `xct --mtime`, `-N` and friends |
| System shims | small C files built with `cc` | POSIX regex subexpressions, locale character classes, Linux tape ioctls |
| Testing | GNU tar 1.35, 7-Zip, Python `zipfile`, RARLAB, reference compressors | independent interoperability oracles |

## Testing

```bash
cargo fmt -p xc-core -p xc-cli -p xct -- --check
cargo clippy --locked --all-targets -p xc-core -p xc-cli -p xct -- -D warnings
cargo test --locked -p xc-core -p xc-cli -p xct
```

The tests cover the CLI end to end, progress on real pseudo-terminals at 36 and 104 columns, and
differential runs against GNU tar 1.35 for `xct`. Every advertised format and action is exchanged
in both directions with an independent tool: GNU tar and the reference compressors, Python's
`zipfile` (including a 65,536-entry ZIP64), official 7-Zip, and RARLAB when installed. Fixtures
cover empty archives, large files, many tiny files, long and non-ASCII names, truncation, bad
checksums and metadata. See the [interoperability matrix](docs/interoperability.md).

## Roadmap

- **[backlog.md](backlog.md): all open work, in order.** Encrypted archives with post-quantum
  keys, faster extraction and compression, the engine for a Rust
  GUI, the library for xxbackup, releases and more platforms. It replaces five earlier backlogs,
  kept with their full reasoning in [docs/legacy/xc](../docs/legacy/xc/).
- **[Manifest format](docs/manifest.md).** Version 1 wire format, canonical examples, and the parser fuzz target.
- **[plan.md](plan.md): `xct` parity.** The road from compatibility preview to a drop-in GNU tar
  1.35 replacement.

## Project layout

```text
crates/xc-core/   the engine library: no terminal output, signals or exit
  archive.rs      format selection, create and visit
  capabilities.rs what each format can do in this build, for GUIs and validation
  job.rs          job requests, the engine's job threads, handles and results
  questions.rs    questions a job asks its caller, and conflict policies
  worker.rs       jobs in an `xc worker` process, and its protocol
  error.rs        typed errors with stable kinds and codes
  codec*          gzip, bzip2, xz, zstd, LZ4 and bzip3 filters
  native.rs       libarchive adapter for ZIP, 7z and RAR, and the RARLAB helper
  entry*          source walk, confined extraction, backups, restore policies
  tarball*        tar records: GNU, PAX, sparse, volumes, metadata
  progress.rs     progress observers; diagnostics.rs, engine warnings
crates/xct/       the GNU tar command line behind xct, tape and RMT, C shims
crates/xc-cli/    the xc and xct programs and the terminal progress display
  tests/          CLI, pseudo-terminal and interoperability tests, fixtures
docs/             format matrix, backend contracts, xct behaviour guides
docs/adr/         architecture decisions for the embeddable engine
bench/            progress and streaming benchmarks
```

## Documentation

- **[Format matrix](docs/formats.md)** and **[container backends](docs/container-backends.md)**
- **[Shared archive interface](docs/archive-engine.md)**, **[jobs](docs/jobs.md)**, **[progress events](docs/events.md)**, **[JSON for scripts](docs/json.md)**, **[errors](docs/errors.md)** and the **[worker protocol](docs/worker.md)**
- **[Architecture decisions](docs/adr/README.md)** for the embeddable engine and the GUI
- **[Extracting safely](docs/security.md)**: what is refused, and what is not protected
- **[What xc prints](docs/examples.md)**: commands with their output, checked by a test
- **[Comparing and finding](docs/compare.md)**: `xc diff`, `xc find` and `xc sum`
- **[Browsing archives](docs/browsing.md)** without extracting them
- **[Embedding xc-core](docs/integration.md)** and its **[API stability policy](docs/api-stability.md)**
- **[Installation](docs/install.md)**
- **[Archives in the file manager](docs/desktop.md)**
- **[Interoperability matrix](docs/interoperability.md)** and **[performance](docs/performance.md)**
- **[GNU tar compatibility inventory](docs/xct-compatibility.md)** for `xct`
- **[Working on xc](CONTRIBUTING.md)**: building, tests and conventions
- `man xc` and `man xct`

## License

xc is dual-licensed under [MIT](../LICENSE-MIT) or [Apache-2.0](../LICENSE-APACHE), at your option, like the rest of the xcalibur suite. The test fixtures include files from libarchive under
[its own license](crates/xc-cli/tests/fixtures/libarchive-COPYING).

<div align="center">
<sub>The original xc codebase lives on the <a href="https://github.com/s4njee/xc/tree/legacy"><code>legacy</code></a> branch of <a href="https://github.com/s4njee/xc">s4njee/xc</a>.</sub>
</div>
