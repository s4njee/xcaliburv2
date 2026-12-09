# xxtract

A Linux archive manager built with GPUI, the Blackbird-red theme, and the xc
archive engine. Browse, extract, create, test, and convert archives. Desktop
integration is in local verification. Hosted CI remains deferred.

## Build on Linux

Install the Rust toolchain from `rust-toolchain.toml`, libarchive, and the
usual GPUI Wayland/X11, Vulkan, xkbcommon, and fontconfig development packages.
See [CI](.github/workflows/ci.yml) for the Ubuntu package names.

```sh
./scripts/fetch-mkit.sh
./scripts/fetch-xc.sh
cargo build --workspace --locked
cargo run -p xxtract
```

The engine API used here is currently on the owner's local xc branch. The fetch
script uses a sibling `../xc` by default and checks out a committed snapshot into
`third_party/xc`. If the checkout is elsewhere, invoke the script with
`XC_REPO=/absolute/path/to/xc`. That repository must contain the commit named
`XC_DEV_REV` in the script. This path dependency will become an upstream Git pin
once xc publishes the API. The local xc checkout is not modified.

The optional `./scripts/fetch-xxplorer.sh` supplies the source reference for
ported UI code. It uses a sibling checkout when available. Without a sibling,
fetching the private reference requires access to its GitHub repository.

Use `cargo run -p xxtract -- --gallery` to inspect the Blackbird components.

## Desktop installation

Run `./scripts/install-local.sh` to install xxtract and its Dolphin context
menu under your local prefix. By default it does not change your archive
associations. Pass `--bin /path/to/xxtract` to install an existing build.

`xxtract --extract-here FILE...`, `xxtract --extract-to FILE...`, and
`xxtract --compress PATH...` start standalone actions. The extraction
actions process multiple selected archives sequentially.

Opening a bare gzip, bzip2, xz, or Zstandard file shows a single-file
decompression view. Unlike compressed TAR archives, these streams do
not have a member list. Decompressing keeps the compressed source.

The [plan](plan.md) and [desktop verification](docs/m4-verification.md)
record scope and milestone status.
