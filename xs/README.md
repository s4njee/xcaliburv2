<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/xs-icon-dark.png">
  <img src="docs/assets/xs-icon-light.png" alt="xs" width="128" height="128">
</picture>

# xs

**A fast, parallel rsync work-alike.**<br>
Same command line as rsync, with a multi-threaded engine, a pipelined wire protocol and a live progress display.

</div>

---

`xs` keeps rsync's command line, semantics and exit codes and replaces the engine. It is written in
Rust, in [`rs/`](rs/README.md): the `xs-engine` library, which xdis, xsh and xxplorer also use, and
the `xs` program over it. Everything it does, and what is still being built, is in
[docs/features.md](docs/features.md).

Until 2026-12-20 the program was called `xs-rs`, beside a C++ `xs`. MONO-7 in the
[suite plan](../plan.md) retired the C++ engine; its sources are in
[`legacy/xs-cpp/`](../legacy/xs-cpp/README.md) for one more release.

## Quick start

```sh
xs -a --progress ~/Projects/ /mnt/backup/Projects/      # local copy
xs -az ~/Projects/ host:backup/Projects/                 # push over ssh
xs -a --delete host:photos/ ~/photos/                    # pull, removing what the source lacks
xs mirror ~/photos/ /mnt/backup/photos/                  # -aHAX --delete, with guards against a mass delete
xs backup ~/photos/ /mnt/backup/photos/                  # a dated folder each time, sharing unchanged files
xs mv ~/photos/2019 nas:archive/                          # move: the source goes once its copy is checked
xs import --then-delete /media/card/DCIM ~/photos/         # new photos into folders by date, then off the card
xs -a --delete --trash src/ dst/                          # keep what is replaced or deleted; xs undo dst/ takes it back
xs pack project nas:project.tar.zst                       # one archive, straight onto another host; xs unpack for the way back
xs --plan=p -a --delete src/ host:dst/                    # save what it would change; then: xs --apply=p
xs --install host                                        # put xs on a remote host
xs https://example.org/large.iso ~/Downloads/            # download over HTTP(S)
```

[docs/commands.md](docs/commands.md) explains each command with examples. Run `xs --help` or `man xs`
for every option.

## Install

Build it with the suite's workspace: `cargo build --release -p xs` writes `target/release/xs`. The
`xcalibur` multicall binary also runs it, as `xs`, from a link of that name. Signed release builds
for Linux (amd64, arm64) and macOS are described in [rs/README.md](rs/README.md#releases).

### On a remote host

A transfer over ssh starts `xs --server` on the other host. `xs --install HOST` puts the release that
matches the host at `~/.local/bin/xs`, refusing to replace a newer version without `--force`. It
replaces a C++ `xs` found there, and links `~/.local/bin/xs-rs` to the new `xs`, so older clients
and xdis, which look for `xs-rs`, find it too.

Without `--rsync-path`, the client looks on the remote host for `xs-rs`, then
`$XSYNC_REMOTE_PATH`, then `xs`, each on the PATH and in `~/.local/bin`. A host with none of them
gets rsync instead, unless `--no-fallback` is given. A host that still has only the C++ `xs` works,
as the protocol is the same.

## Compatibility with rsync

`tests/difftest.py` runs the same command lines through rsync and xs on identical trees and
compares the trees, the itemized output and the exit codes: 374 cases, locally and through a
stand-in ssh (`tests/fakessh.sh`). All 374 pass against rsync 3.5.2, and CI runs every case against
Ubuntu's rsync on each change to xs.

```sh
cargo build -p xs
python3 tests/difftest.py --rsync "$(command -v rsync)"   # tests target/debug/xs
```

`tests/options_test.py` gives both of them every option rsync has, one at a time and in combination, 464
in all, and compares the exit code and the result. What differs on purpose is listed in it, with why.

## Development

```sh
just test                                     # the xs crates' tests
XS_BIN=path/to/c++/xs just test               # also against the C++ engine as the peer
just run -a src/ dst/                         # the debug build
```

The interoperability tests (`XS_BIN`) need a C++ build, from
`cmake -S legacy/xs-cpp -B build && cmake --build build --target xsync`, run from the repository
root. They check that xs still talks to hosts that have not been upgraded.

## Documentation

- **[Commands](docs/commands.md)**: how to copy, mirror, back up, move, undo and more, with examples
- **[Features](docs/features.md)**: what xs does today and what is planned, by topic
- **[Architecture](ARCHITECTURE.md)**: how the Rust engine moves a tree, what each file costs, and why
- **[Differences from rsync](docs/differences.md)**: where the same command does something else
- **[The wire protocol](docs/protocol.md)**: what two copies of xs say to each other
- **[Transports](docs/transports.md)** and **[cryptography](docs/crypto.md)**: what protects a transfer
- **[Folders for media players](docs/media-source.md)**: `xs-helper serve`
- **[The engine as a library](rs/README.md#xs-engine-as-a-library)**: running transfers in-process
- **[Benchmarks](benchmarks/README.md)**: the lab, its harness and how results are recorded
- **[Backlog](backlog.md)**: open work, in order
- **[Backlog 2](backlog-2.md)**: new work since 2026-12-27, in order
- `man xs`: the man page, in [`../man/xs.1`](../man/xs.1)
