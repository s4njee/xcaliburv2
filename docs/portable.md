# One binary: `xcalibur`

`xcalibur` is the suite's command-line tools in one file: **xc, xct, xd, xdis, xdu, xon, xq, xrecv,
xs-rs, xsend, xsum, xt and xtop**. Copy it to a machine, make the links, and every tool is there, the same version as the
others. It runs the tool its name says, the way busybox does (plan.md CONTRACT-3).

It is optional. The tools are still built and installed one by one as before. The single binary
is for putting the suite on a machine quickly: a server you ssh into, a rescue system, a new
workstation.

GUI apps (xxplorer, xxtract, xxbackup) are never in it. Neither is xv: it builds only against a
local Streetlight checkout today (MONO-12). xs-helper (iroh addresses) stays separate too.

## Build it

```sh
cargo build --release -p xcalibur --features multicall
strip -o xcalibur target/release/xcalibur
```

Without `--features multicall` the `xcalibur` package builds only its small library (the name
dispatch and the links), so a plain `cargo build` or `cargo test` of the workspace does not
compile every tool twice.

`strip` matters: release builds keep line tables for backtraces, which makes the unstripped file
about 160 MB. Stripped, on x86_64 Linux (measured before xq joined; it adds SQLite and little else):

| | Size |
|---|---|
| `xcalibur` | 25 MB |
| xc 12.1, xdis 8.1, xd 6.2, xct 5.7, xs-rs 4.8, xtop 3.8 | 40.9 MB together |

The shared code (the async runtime, the terminal look, config, compression codecs) is in the one
file once. `--profile dist` (thin LTO) makes it a little smaller and takes longer to build.

### What the other machine needs

It is one file, not a static binary. It needs the same CPU architecture, a glibc at least as new
as the build machine's (build on the oldest system you will copy it to), and these shared libraries, which most distributions install with their
archive and compression tools:

| Library | For | Arch | Debian/Ubuntu |
|---|---|---|---|
| libarchive (and its codecs: lzma, zstd, lz4, bz2, zlib, xml2, acl) | xc | `libarchive` | `libarchive13` |
| libxxhash, libzstd | xs-rs | `xxhash`, `zstd` | `libxxhash0`, `libzstd1` |
| liblzma | xct | `xz` | `liblzma5` |

`ldd xcalibur` lists what is missing. Programs the tools run stay programs on the machine's
`PATH`: `fd` for xd, `ssh` for xs-rs and xdis, and a job's own tools (`avifenc`, `ffmpeg`) for xdis.

## Install it

Put the binary somewhere on the machine, then make a link for each tool beside it (or in any
folder on your `PATH`):

```sh
scp target/release/xcalibur host:.local/bin/
ssh host '.local/bin/xcalibur --install-links ~/.local/bin'
```

```
xc: linked
xct: linked
xd: linked
xdis: linked
xdu: linked
xon: linked
xq: linked
xs-rs: linked
xsum: linked
xt: linked
xtop: linked
```

`--install-links DIR` makes `DIR/xc`, `DIR/xs-rs` and the rest symbolic links to the binary, by
its absolute path. It is safe to run again:

- A link that already points at this binary is kept (`already linked`).
- A name that is something else, such as an `xc` installed on its own, is left alone and
  reported. `--force` replaces it. A folder is never replaced.
- The exit status is 1 if any name was skipped.

To update, replace the binary. The links point at its path, so they run the new one. To remove
the suite, delete the links and the binary.

## Use it

With the links, nothing changes: run `xc`, `xs-rs`, `xdis` as you would the separate tools.

```sh
xc create backup.tar.zst project/
xs-rs -a --progress=json photos/ nas:photos/ 2> events.ndjson
xq add -- xc create backup.tar.zst project/
xtop
```

xq starts its daemon from the same binary (`XCALIBUR_TOOL=xq`), and `xq service install` writes
that binary's path into the systemd unit.

Without links, name the tool first:

```sh
xcalibur xc list backup.tar.zst
xcalibur xs-rs -a src/ host:dst/
xcalibur --help        # the tools, and how to call them
xcalibur --help-llm    # the same for a language model
xcalibur --version     # xcalibur 0.1.0 (xc, xct, xd, xdis, xdu, xon, xq, xrecv, xs-rs, xsend, xsum, xt, xtop)
```

Each tool's `--version`, `--help`, exit codes and `--progress=json` events
([events.md](events.md)) are its own, as if it were the separate binary.

### Man pages and completions

The binary holds no man pages. Copy `man/` and `completions/` from the repository to the machine
if you want them. The completions are keyed by command name (`xc`, `xs-rs`), so they work through
the links:

```sh
install -m 644 man/*.1 ~/.local/share/man/man1/
install -m 644 completions/bash/* ~/.local/share/bash-completion/completions/
install -m 644 completions/fish/*.fish ~/.config/fish/completions/
```

## How it picks the tool

In this order:

1. **Its name.** `argv[0]`'s file name: `xc`, `xs-rs`… A copy named `xdis-0.1.0-1a2b3c4d5e6f`
   (how xdis deploys itself to a worker) is xdis.
2. **The first word**, when it runs as `xcalibur` (or any other name): `xcalibur xc list a.tar`
   runs xc with `list a.tar`. It runs itself again with the tool's name as `argv[0]`, so the tool
   reads its command line exactly as its own binary would.
3. **`XCALIBUR_TOOL`**, when neither says. The binary sets this variable to the tool it runs, and
   whatever that tool starts inherits it. A tool that runs its own executable again, such as
   xs-rs starting its local peer (`xs-rs --server`) or xdis starting a local worker, gets the
   same tool even though the executable is called `xcalibur`.

Otherwise it prints its help (no arguments, `--help`) or says the word is not a tool (exit 2).

## Tools that copy or run themselves

These work with the single binary. The one difference: an xdis worker over ssh gets the whole
suite, 25 MB where the separate xdis is 8.

- **`xs-rs --install HOST`** installs an xs-rs release file (from `$XSYNC_RELEASE_DIR`, beside
  the binary, or downloaded), as it does from the separate binary. It copies the running binary
  only when that is statically linked, which `xcalibur` is not, so it never sends the whole suite.
- **xdis workers.** xdis copies its own executable to an ssh worker (`xdis-VERSION-HASH`) and
  runs it there. With the single binary that copy is the whole suite, which runs as xdis by its
  name. A local worker is the `xdis` link beside the binary, or the binary itself with
  `XCALIBUR_TOOL=xdis`.
- **xs-rs's local copies** (`xs-rs -a src/ dst/` on one machine) run the binary again as the
  peer, which `XCALIBUR_TOOL` makes xs-rs.

A remote xs-rs that xdis or xs-rs reaches over ssh is whatever is installed on that machine:
the separate binary, or this one by its `xs-rs` link. Both speak the same protocol.
