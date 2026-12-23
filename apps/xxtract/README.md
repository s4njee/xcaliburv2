# xxtract

A Linux archive manager built with GPUI, the Blackbird-red theme, and the xc
archive engine. Browse, extract, create, test, and convert archives. Desktop
integration is in local verification. Hosted CI remains deferred.

## Build on Linux

Install the Rust toolchain from the workspace's `rust-toolchain.toml`, libarchive, and the
usual GPUI Wayland/X11, Vulkan, xkbcommon, and fontconfig development packages.
See [CI](../../.github/workflows/ci.yml) for the Ubuntu package names.

```sh
./scripts/fetch-mkit.sh   # optional: mkit sources for reference and local patching
cargo build -p xxtract --locked
cargo run -p xxtract
```

xxtract is part of the [xcalibur](../../README.md) workspace. Its archive engine is `xc-core` from
[`../../xc`](../../xc), and the xxplorer code it ports from is in [`../../xxplorer`](../../xxplorer); both are
built from the same checkout, so there is nothing else to fetch.

Use `cargo run -p xxtract -- --gallery` to inspect the Blackbird components.

## Desktop installation

Run `./scripts/install-local.sh` to install xxtract and its Dolphin context
menu under your local prefix. By default it does not change your archive
associations. Pass `--bin /path/to/xxtract` to install an existing build.

`xxtract --extract-here FILE...`, `xxtract --extract-to FILE...`, and
`xxtract --compress PATH...` start standalone actions. The extraction
actions process multiple selected archives sequentially.

Open **Tools → Settings** or press **Ctrl+,** to choose the default view
and columns, extraction defaults, temporary copy limits, and whether to
use the desktop keyring.

Opening a bare gzip, bzip2, xz, or Zstandard file shows a single-file
decompression view. Unlike compressed TAR archives, these streams do
not have a member list. Decompressing keeps the compressed source.

The [plan](plan.md) and [desktop verification](docs/m4-verification.md)
record scope and milestone status.
