# Working on xc

xc is one project of the xcalibur workspace. The commands here run in the repository's root folder unless
they say otherwise. [AGENTS.md](../AGENTS.md) has the rules for the whole repository.

## Set up

You need a C compiler, `pkg-config`, libarchive's headers, and Rust from [rustup](https://rustup.rs).
rustup then installs the version that [`rust-toolchain.toml`](../rust-toolchain.toml) names by itself.

| System | Command |
|---|---|
| Ubuntu, Debian | `sudo apt install build-essential pkg-config libarchive-dev git` |
| Arch | `sudo pacman -S --needed base-devel libarchive git` |
| Fedora | `sudo dnf install gcc make pkgconf-pkg-config libarchive-devel git` |
| macOS | `xcode-select --install` |

A Mac builds with the libarchive that macOS has. For the newer one, `brew install libarchive` and set
`LIBRARY_PATH="$(brew --prefix libarchive)/lib"`.

### In a container

[`.devcontainer/xc`](../.devcontainer/xc) has everything that the checks need, in the versions CI uses. Every
download is checked against a checksum. Editors that know development containers offer it as "xc". Without one:

```bash
docker build -f .devcontainer/xc/Dockerfile -t xc-dev .
```

```bash
docker run --rm -it --init -v "$PWD:/work" -w /work -v xc-dev-target:/home/ubuntu/target \
    -v xc-dev-registry:/home/ubuntu/.cargo/registry xc-dev xc/scripts/ci.sh all
```

It works on x86-64 and arm64. If the linker is killed, Docker has too little memory for so many at once: add
`-e CARGO_BUILD_JOBS=4`, which is enough for 8 GB.

RARLAB's `rar` isn't in the container, because its license doesn't let others pass it on; the few tests that
make RAR archives skip themselves without it. If you have a copy, put it in the container's `PATH`. Two more
tests depend on the computer's own kernel: one needs SELinux labels, and one needs Landlock, which Docker
Desktop's kernel lacks. [`scripts/install-tool.sh`](../scripts/install-tool.sh) holds the versions; CI
installs with it too.

Then:

```bash
git clone https://github.com/s4njee/xcaliburv2.git && cd xcaliburv2
```

```bash
cargo test -p xc-core -p xc-cli -p xct
```

Give `-p` for the packages you work on. A plain `cargo build` builds nearly every project here.
With [just](https://just.systems), the tasks in `xc/` do it for you; `just --list` names them:

| Task | What |
|---|---|
| `just test-fast` | All but the slow tests, in under half a minute once they are built |
| `just check` | Format and Clippy |
| `just test-all`, `just test` | All tests; the first is quicker and names the slow ones |
| `just ci` | Everything that CI checks, except for what needs a tool you don't have |
| `just interop` | The tests with other programs, all of which you need |
| `just docs`, `just fixtures` | Write the generated files again |
| `just bench`, `just demo`, `just fuzz`, `just release` | Speed, the README's recording, fuzzing, the Linux bundle |

`test-fast` and `test-all` need [cargo-nextest](https://nexte.st); [`nextest.toml`](nextest.toml) says which
tests are slow and which must run alone. CI lists the tests that take over 5 seconds in its summary. A new
one belongs in the `fast` profile's list. To make tests that write many files quicker on Linux, set `TMPDIR`
to a folder in memory with a few GiB free, such as one in `/dev/shm`.

`just ci` runs [`scripts/ci.sh`](scripts/ci.sh). CI runs the same script, so a change to what is checked
belongs there. Without just, run `xc/scripts/ci.sh all`, or name the steps you want.

## Where things are

| Folder | What | Change it for |
|---|---|---|
| `crates/xc-core` | The engine. It never prints or asks anything. Other apps use it | Formats, codecs, extraction, encryption, jobs |
| `crates/xc-cli` | The `xc` program | Commands, options, messages, the terminal browser |
| `crates/xct` | The `xct` program, which takes GNU tar's options | Compatibility with tar |
| `fuzz` | Fuzz targets; see its [README](fuzz/README.md) | A new reader of untrusted data |
| `docs` | Guides. [`docs/adr`](docs/adr) has the decisions and their reasons | A decision that others will ask about |

xs, xxplorer, xxtract, xxbackup and the `xcalibur` program use `xc-core`. After a change to its API, test
them too: `cargo test -p xs-engine -p xt-core -p xb-format -p xb-core -p xcalibur`.

[backlog.md](backlog.md) lists the open work. Keep a story's ID in the commit message.

## Tests

- `crates/*/tests` run the built programs. Many compare xc with other tools: GNU tar 1.35, `bsdtar`,
  7-Zip, Info-ZIP, `gzip`, `bzip2`, `xz`, `zstd`, `lz4`, `lzop`, `minisign`, `b3sum`, `age`, RARLAB's `rar`,
  Python 3 and git. Nearly all of these tests skip themselves when their tool is missing, and say so with
  `--nocapture`. CI has all but `rar`.
- A few features can only be tested on Linux: Landlock, SELinux, tape and POSIX ACLs. The tests of the
  macOS sandbox, tags and ACLs need a Mac.
- libarchive before 3.8 fails some RAR, ZIP and `ar` tests that newer versions pass. Ubuntu 24.04 and macOS
  have older ones. CI builds 3.8 from source;
  [`ci.yml`](../.github/workflows/ci.yml) shows how.
- A test must pass whatever order a folder is read in, and must stay in its own temporary folder.

Some files are made by tests. After a change that is meant to alter them, make them again, look at the
difference, and commit it with the change. `just fixtures` makes them all:

| What | Command |
|---|---|
| Man pages and shell completions | `XCAL_BLESS=1 cargo test -p xc-cli --lib docs::` |
| What `--help` prints | `XC_BLESS=1 cargo test -p xc-cli --test help short_and_long` |
| The commands and output in `docs/examples.md` | `XC_BLESS=1 cargo test -p xc-cli --test examples` |
| The table in `docs/formats.md` | `XC_BLESS=1 cargo test -p xc-core --test capabilities` |
| `docs/messages.md` | `XC_BLESS=1 cargo test -p xc-core --lib messages` |

A new command also needs a line in the lists of `tests/help.rs` and `tests/scripts.rs`, which tell you.

### Fixtures

Small archives made by other programs are in `crates/*/tests/fixtures`. The README there says where each one
came from, with what command or link, and its license. Add yours to it. Prefer an archive that the test makes
itself, and never commit one with private names or contents.

## Before you send it

```bash
xc/scripts/ci.sh all
```

It names the checks it left out because a tool is missing. CI runs those.

- Write the commit's first line as `xc: what is different now (STORY-ID)`, and the reason below it.
- Say in the pull request which platforms you tested on, and add user-visible changes to
  [CHANGELOG.md](CHANGELOG.md).
- xc writes people's files. An output appears only when it is complete, nothing is replaced unless asked,
  and paths in an archive are not trusted. Passwords and keys stay out of arguments, logs and messages.
- The terminal recording in the README comes from `python3 xc/scripts/record-demo.py`.

For a bug, `xc doctor --json` has the facts about your xc and computer that are always asked for. It has no
paths in it.
