> **Retired (MONO-7, 2026-12-20).** This is the C++ xs, kept here for one release after the Rust
> engine became the only `xs` ([xs README](../../xs/README.md)); it will then be deleted and remain in
> git history. No more work goes into it. It still builds, for the interoperability tests and as the
> benchmark lab's "last C++ release" (commit `7a8a0ff6`), from this folder:
> `cmake -S legacy/xs-cpp -B build -G Ninja -DCMAKE_BUILD_TYPE=Release && cmake --build build --target xsync`.
> `third_party` is a link to `xs/third_party`. Its GitHub workflows are in `workflows/` and no longer
> run. Paths below are as they were in `xs/`, before the move. Its file manager contract
> (`xs --app`, [docs/app-protocol.md](docs/app-protocol.md)) was retired with it: xxplorer reaches
> remote folders through its own SFTP client and `xs --browse`.

<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/xs-icon-dark.png">
  <img src="docs/assets/xs-icon-light.png" alt="xs" width="128" height="128">
</picture>

# xs

**A fast, parallel rsync work-alike.**<br>
Same command line as rsync, with a multi-threaded engine, a pipelined wire protocol and a live progress display.

[![Nightly build](https://github.com/s4njee/xsyncv4/actions/workflows/nightly.yml/badge.svg)](https://github.com/s4njee/xsyncv4/actions/workflows/nightly.yml)
[![Performance gate](https://github.com/s4njee/xsyncv4/actions/workflows/performance.yml/badge.svg)](https://github.com/s4njee/xsyncv4/actions/workflows/performance.yml)
[![Download](https://img.shields.io/badge/download-nightly-2ea44f?logo=github)](https://github.com/s4njee/xsyncv4/releases/tag/nightly)
<br>
[![C++20](https://img.shields.io/badge/C%2B%2B-20-00599C?logo=cplusplus&logoColor=white)](https://en.cppreference.com/w/cpp/20)
[![CMake](https://img.shields.io/badge/CMake-3.24%2B-064F8C?logo=cmake&logoColor=white)](CMakeLists.txt)
[![Platforms](https://img.shields.io/badge/platform-Linux%20%7C%20macOS-555?logo=linux&logoColor=white)](#installation)
[![zstd](https://img.shields.io/badge/compression-zstd-8A2BE2)](https://github.com/facebook/zstd)
[![XXH3](https://img.shields.io/badge/checksums-XXH3-c2185b)](https://github.com/Cyan4973/xxHash)
[![rsync compatible](https://img.shields.io/badge/CLI-rsync--compatible-e67e22)](#rsync-compatibility)
[![Parity tests](https://img.shields.io/badge/rsync%20parity-231%2F231%20scenarios-success)](#testing)

[Quick start](#quick-start) ·
[Why xs?](#why-xs) ·
[Benchmarks](#benchmarks) ·
[Usage](#usage) ·
[How it works](#how-it-works) ·
[Tech stack](#tech-stack) ·
[Reference](docs/reference.md)

<br>

<img src="docs/assets/xs-demo.gif" alt="Terminal recording: rsync -az takes 8.2 s to copy 77,423 files, xs -az copies the same tree in 1.1 s with a live progress display, then sends one changed file in 0.14 s" width="900">

<sub>Real, unedited recording: a 77,423-file, 2 GB tree (Python's stdlib, <code>/usr/include</code> and two large media files) sent through
<code>tests/fakessh.sh</code>, which runs both tools' real remote protocol over a pipe instead of a network. Ryzen 9 7950X, tmpfs.</sub>

</div>

---

## Why xs?

`rsync` is one of the most dependable tools in Unix, but its design dates from 1996: one
process walks the tree, one checksums, one writes, and each file is a round trip through a
single serial pipeline. On today's machines (many cores, fast SSDs, copy-on-write
filesystems, trees of hundreds of thousands of small files) most of the hardware sits idle.

`xs` keeps rsync's command line, semantics and exit codes, and replaces the engine:

|  | rsync 3.x | **xs** |
|---|---|---|
| Directory scanning | single-threaded, one `stat` per file | **thread pool**, bulk directory reads (`getattrlistbulk` on macOS, `getdents64` + `statx` on Linux) |
| File transfer | one sender and one receiver process, file by file | **parallel workers** in per-directory batches; large files can split into ranges (`-jN`) |
| Small files on the wire | per-file messages | **~1 MB blocks that pack many files**, with every stage overlapped |
| Compression | zlib/zstd at a fixed level, single-threaded | **zstd, multi-threaded, adaptive level** chosen from measured link speed; incompressible data sent raw |
| Resuming with `--partial` | delta against the partial file | **verified-prefix resume**: both sides hash the prefix with XXH3-128, then only the tail is sent |
| Local copies | always read + write bytes | **APFS `clonefile`**, Linux `FICLONE` reflinks and `copy_file_range` |
| Receiver paths | path-based | **anchored to directory descriptors** (`O_PATH`/`openat`); descendant symlinks are never followed |
| Progress | `--info=progress2` one-liner | **live multi-row display**: per-file bars, small-file rate, wire rate, compression ratio, ETA; or `--progress=json` |
| Unsupported options | n/a | **transparent fallback** to the real rsync, or `--no-fallback` for strict mode |

You can alias `rsync` to `xs`, keep your scripts, and get the speed.

## Benchmarks

**On the demo machine** (Ryzen 9 7950X, 32 threads, tmpfs; the 77,423-file / 2 GB tree from the
recording; median of 3 runs; every xs result verified with `rsync -anci --delete`):

| Scenario | rsync 3.5.2 | xs 0.1.0 | Speed-up |
|---|---:|---:|---:|
| Local copy, `-a`, fresh | 3.12 s | **0.36 s** | **8.7×** |
| Local copy, `-a`, nothing changed | 0.47 s | **0.05 s** | **9.4×** |
| Remote protocol over a pipe, `-az`, fresh | 6.96 s | **0.90 s** | **7.7×** |
| Remote protocol over a pipe, `-az`, nothing changed | 0.46 s | **0.12 s** | **3.7×** |

**Over a real 1 Gb/s LAN** (Raspberry Pi 5 ↔ Ryzen 7950X with SSH, 3 alternating samples each).
When the network is the bottleneck, both tools saturate it. xs wins where compression or
checksumming can use more cores:

| Dataset / direction | Flags | rsync | xs | Speed-up |
|---|---|---:|---:|---:|
| 10,002 files, 578 MB, Pi → Ryzen | `-az` | 3.54 s | **3.15 s** | 1.12× |
| 10,002 files, 578 MB, Ryzen → Pi | `-az` | 3.55 s | **2.78 s** | 1.28× |
| 914k files, 10.5 GB, Pi → Ryzen | `-az`, fresh | 153.6 s | **118.0 s** | 1.30× |
| 914k files, 10.5 GB, Pi → Ryzen | `-ac`, no-op | 121.7 s | **53.5 s** | 2.28× |
| 914k files, 10.5 GB, Pi → Ryzen | `-a`, fresh | 122.7 s | 125.2 s | 0.98× |
| 914k files, 10.5 GB, Pi → Ryzen | `-a`, no-op | 19.5 s | 26.4 s | 0.74× |

xs is currently slower than rsync on an uncompressed no-op pass over this very large tree (last
row). The full tables, raw JSON and methodology are in [benchmarks/](../../xs/benchmarks/README.md) and
the [reference](docs/reference.md#benchmark).

## Quick start

```bash
git clone https://github.com/s4njee/xsyncv4.git && cd xsyncv4
```

```bash
cmake -S . -B build -G Ninja && cmake --build build
```

```bash
build/xs -a --progress ~/Projects/ /mnt/backup/Projects/
```

For remote transfers, the other host needs `xs` too. See
[Put xs on a remote host](#put-xs-on-a-remote-host). Without it, xs falls back to rsync.

## Installation

### Prebuilt binaries

The [`nightly` release](https://github.com/s4njee/xsyncv4/releases/tag/nightly) has fully static
binaries with a `SHA256SUMS` manifest:

| File | Platform |
|---|---|
| `xs-linux-amd64` | Linux x86-64 (static musl, no runtime dependencies) |
| `xs-linux-arm64` | Linux ARM64, including Raspberry Pi |
| `xs-darwin-universal` | macOS, Apple silicon and Intel |

```bash
sha256sum -c SHA256SUMS --ignore-missing && chmod +x xs-linux-amd64 && mv xs-linux-amd64 ~/.local/bin/xs
```

### Build from source

Requirements: a C++20 compiler (recent clang, or gcc 12+), CMake ≥ 3.24, Ninja, Python 3, and the
zstd, xxHash and ICU development packages.

```bash
sudo apt install build-essential cmake ninja-build libzstd-dev libxxhash-dev libicu-dev
```

```bash
brew install cmake ninja zstd xxhash icu4c
```

```bash
cmake -S . -B build -G Ninja && cmake --build build
```

```bash
cmake --install build --prefix "$HOME/.local"
```

That installs `xs`, its man page and zsh completion. Archive extraction and folder packing use
the optional Rust companion [`xc`](https://github.com/s4njee/xc): run
`git submodule update --init third_party/xc` and configure with `-DXSYNC_BUILD_XC=ON`.

Static release binaries for every platform build with `cmake --preset release-static`
(Docker for the Linux targets, macOS for the universal binary).

### Put xs on a remote host

Native remote transfers need `xs` on both ends. xs looks for it on the remote `PATH`, then in
`~/.local/bin/xs`. If it isn't there, xs **falls back to the system rsync** with a one-line notice,
so transfers never break. To get it there, copy a [nightly binary](#prebuilt-binaries) to
`~/.local/bin/xs` on the host, or let xs do it:

```bash
build/xs --deploy user@host
```

`--deploy` detects the host's OS and CPU, builds the current checkout for it (Docker for Linux
targets) and installs it atomically at `~/.local/bin/xs`. If you already have release binaries in
`dist/` (from the nightly release or `cmake --preset release-static`), `xs --install user@host`
uploads the matching one without building. Both refuse to replace a newer version unless you pass
`--force`.

## Usage

If you know rsync, you know xs. Trailing-slash rules, filters, `host:path` syntax and exit codes
all behave the same way.

### Everyday sync

```bash
xs -a src/ dst/                          # local copy, preserving metadata
xs -az src/ user@host:/backup/src/       # push over SSH, compressed
xs -az host:/data/ data/                 # pull
xs -az --delete host:/data/ data/        # mirror, deleting extras
xs -an --delete src/ host:/backup/       # dry run: show what would change
xs -ai src/ dst/                         # itemize changes (rsync's %i format)
xs -ac src/ dst/                         # compare by checksum instead of size+mtime
xs -aP big.iso host:/isos/               # resumable: keeps a verified partial on interrupt
xs -a --exclude='*.tmp' --exclude=.cache/ src/ dst/
xs -a --bwlimit=20M src/ host:/dst/      # cap bandwidth at 20 MiB/s
xs -a -j 8 src/ dst/                     # pin the worker count
```

### Progress

A live display is on by default when stderr is a terminal: up to four per-file rows, a
`small files` rate row, and a total bar with throughput, compression ratio and ETA.

```text
  media/render-4k.mov                419M ━━━━━━━━━╸─── 74% 669M/s ETA 0:00
  media/session.raw                  419M ━━━━━━╸────── 46% 417M/s ETA 0:01
  small files  28,565 · 58.0k files/s
 ━━━━━━━━╸─────  66%  19,918/29,215 files · 985M/1.47G · wire 733M/s · ratio 2.0x
```

```bash
xs -a --progress=json src/ dst/ 2> events.ndjson   # the suite's events (../docs/events.md), for GUIs and scripts
xs -a --info=progress2 src/ dst/ 2> progress.log   # rsync-style progress lines when not a terminal
```

### List files

With a single source, xs lists instead of copying, locally or remotely:

```bash
xs -h dataset/          # immediate entries, human-readable sizes
xs -r host:/data/       # recursive remote listing
```

### Disk images, archives and downloads

```bash
sudo xs linux.img.xz /dev/sdX            # decompress and write an image (asks you to confirm the device)
sudo xs -19 /dev/sdX backup.img.zst      # back up a disk to a zstd image
sudo xs -9 /dev/sdX user@host:disk.img.xz   # ...or straight to a remote host
xs -9 project/ project.tar.zst           # pack a folder (needs xc)
xs https://example.com/file.iso          # parallel-range HTTP download with progress
```

Device writes refuse mounted targets, check capacity, and report success only after the data is
synced.

### Defaults

Put your usual flags in `~/.config/xsync/config` (one option per line) or `XSYNC_OPTS`.
Command-line flags win over the environment, which wins over the config file.

```text
# ~/.config/xsync/config
--progress
--jobs=8
--exclude 'node_modules/'
```

See the [reference](docs/reference.md) for every option, environment variable and edge case.

## How it works

```mermaid
flowchart LR
    subgraph S["Sender"]
        direction TB
        A["Parallel scan<br/>bulk dir reads"] --> B["Read workers"]
        B --> C["Pack ~1 MB blocks<br/>zstd + XXH3"]
    end
    subgraph R["Receiver"]
        direction TB
        D["Decompress<br/>+ verify XXH3"] --> E["Write pool<br/>temp file → rename"]
        F["Destination scan<br/>merge-join"] -.->|"NEED list"| A
    end
    C ==>|"SSH stdin/stdout<br/>framed protocol v4"| D
```

1. **Parallel scan and merge-join.** A thread pool lists source and destination directories with
   bulk syscalls (no per-file `stat` on macOS). The two listings are merge-joined to decide what
   to create, update, delete or leave alone. Scanning runs ahead of copying.
2. **Pipelined wire protocol.** Over SSH, the sender streams directory listings, the receiver
   answers with the files it needs, and data flows in ~1 MB blocks that pack many small files
   together. Listing, reading, compressing, sending, decompressing and writing all overlap, so no
   stage waits on another.
3. **Adaptive compression.** With `-z`, blocks are sampled first and incompressible data travels
   raw. The zstd level starts at 3 and moves between 1 and 6 based on measured throughput, and is
   capped when the CPU, rather than the link, is the limit.
4. **Delta transfer.** Files over 1 MiB with an existing destination are matched with a rolling
   weak checksum plus XXH3 verification, so inserted, deleted and moved data is not re-sent. On
   an edited 64 MiB or 2 GiB file, total bytes on the wire stay within 1.2× of rsync's.
5. **Safe publication.** New files are written under temporary names, verified, and renamed into
   place. All receiver operations resolve through directory descriptors, so a hostile or
   racing symlink in the destination can't redirect a write.
6. **Negotiated features.** Peers exchange feature bits in their Hello messages. Each release
   speaks protocol N and N−1, so mixed versions still interoperate. Anything the peer can't do
   is refused up front or handed to rsync, never silently dropped.

## Tech stack

| Layer | Technology | Used for |
|---|---|---|
| Engine | **C++20**, `std::thread` worker pools, `-O3` + LTO | scanner, generator, sender/receiver, progress renderer |
| Compression | [**zstd** 1.5.7](https://github.com/facebook/zstd) | wire compression, `.zst` disk images, multi-threaded decode |
| Hashing | [**xxHash** 0.8.3](https://github.com/Cyan4973/xxHash) (XXH3-64/128) | block and whole-file checksums, delta matching, resume verification |
| Unicode | [**ICU** 77](https://icu.unicode.org/) | case- and normalization-aware filename comparison (APFS/HFS+ vs ext4) |
| Linux I/O | `getdents64`, `statx`, `O_PATH`, `FICLONE`, `copy_file_range` | bulk scans, anchored paths, reflinks and in-kernel copies |
| macOS I/O | `getattrlistbulk`, `clonefile`, `F_NOCACHE` | one-call directory reads, APFS copy-on-write clones, cache bypass for huge files |
| Transport | SSH (or any `-e` command) over stdin/stdout | framed, feature-negotiated protocol v4 |
| Build | **CMake** + **Ninja**, Docker + **musl** | dev builds; fully static Linux amd64/arm64 and universal macOS releases with hash-checked vendored deps |
| Companion | [**xc**](https://github.com/s4njee/xc) (Rust) | archive and compressed-image extraction, folder packing |
| HTTP | `curl` | parallel byte-range downloads |
| Testing | **Python 3**, Docker SSH rig | differential tests against real rsync, hostile-peer protocol tests, race injection |
| Benchmarking | Python lab agents, **TypeScript** + **Vite** dashboard | multi-host performance lab and regression gate in CI |
| Docs | **VitePress** | [product page and manual](sites/xsync/README.md) |

## rsync compatibility

xs implements the options people use every day with rsync's exact meaning, including
`-a -r -l -L -p -t -g -o -D -H -X -A -E -U -N -S -R -c -u -n -z -v -i -h -P -e -f -C -F -m -0`,
the full `--delete*` family, `--exclude/--include/--filter` with merge files, `--files-from`,
`--link-dest`, `--partial`, `--inplace`, `--chmod`, `--chown`, `--bwlimit`, `--timeout`,
`--out-format`, `--log-file`, `--stats` and rsync's exit codes.

Things to know:

- **It's not wire-compatible with rsync.** Native transfers need xs on both ends. If the remote
  has no xs, or you use an option xs doesn't implement, or a daemon URL (`host::module`,
  `rsync://`), xs re-runs the real `rsync` with your original arguments. Use `--no-fallback`
  (or `XSYNC_FALLBACK=0`) to make that an error instead.
- **Atomic writes are the default.** `--no-atomic` trades crash safety for one fewer rename;
  `--inplace` writes directly.
- **xs-only options:** `-j N`/`--jobs`, `--no-clone`, `--atomic`/`--no-atomic`,
  `--progress=json`, `--install`, `--deploy`.

The [reference](docs/reference.md#compatibility-with-rsync) documents every difference.

## Testing

The core check is a **differential test**. `tests/difftest.py` runs 231 scenarios through both
rsync and xs, covering local and remote, fresh and incremental, deletions, filters, odd filenames,
permissions and type changes. It compares the resulting trees (names, types, contents, modes,
nanosecond mtimes, symlink targets) and the exit codes. All 231 pass with fallback disabled.

```bash
XSYNC_FALLBACK=0 python3 tests/difftest.py      # rsync parity
python3 tests/wire_test.py                      # hostile protocol peers
python3 tests/p0_test.py                        # trust boundaries and injected I/O races
./tests/ssh-rig.sh                              # real SSH + SIGINT in Docker
./tests/ssh-rig.sh root_test.py                 # 96 root / UID / device cases across two hosts
```

Dozens of further suites cover delta transfer, xattrs, ACLs, sparse files, `--link-dest`,
filters, the GUI protocol and more. See the [reference](docs/reference.md#tests) for the full list.

## Project layout

```text
src/            C++ engine: scan, generator, local + remote transfer, progress, filters
tests/          differential, protocol, race and SSH-rig test suites (Python)
benchmarks/     performance lab, CI regression gate and results dashboard
tools/          packaging, release and GUI reference client
third_party/    vendored zstd, xxHash, ICU archives and the xc submodule
sites/xsync/    product page and VitePress manual
docs/           reference manual, GUI subprocess protocol, weekly writeups
```

| Key file | Role |
|---|---|
| [`src/main.cpp`](src/main.cpp) | option parsing, summary output |
| [`src/fs.cpp`](src/fs.cpp) | directory listing, the generator (compare and decide), file writing |
| [`src/local.cpp`](src/local.cpp) | local engine: scan, clone, copy |
| [`src/remote.cpp`](src/remote.cpp) | wire protocol, sender, receiver, SSH glue |
| [`src/delta.cpp`](src/delta.cpp) | rolling-checksum block matching |
| [`src/destination.cpp`](src/destination.cpp) | anchored receiver paths and symlink safety |
| [`src/progress.cpp`](src/progress.cpp) | live progress display |

## Documentation

- **[Reference manual](docs/reference.md)**: every option, protocol detail, platform edge case and test suite
- **[Online manual](https://xsync-transfer.s4njee.chatgpt.site/docs/)**: command examples with captured output
- **[GUI subprocess protocol](docs/app-protocol.md)**: the `xs --app` machine interface
- **[Benchmarks](../../xs/benchmarks/README.md)**: methodology, harness and raw results
- `man xs` after `cmake --install`

<div align="center">
<sub>Built for trees of a million small files.</sub>
</div>
