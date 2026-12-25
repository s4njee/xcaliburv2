# xs, the Rust engine

The `xs` program and the `xs-engine` library. It began as `xs-rs`, a port of the C++ xs that is
compatible with it on the wire, so a C++ client can push to or pull from a Rust server and the other
way round. MONO-7 retired the C++ engine on 2026-12-20 and made this the only `xs`; the release
assets keep their `xs-rs-` names, and `xs --install` links `~/.local/bin/xs-rs` to `xs` for older
clients. See the [xs README](../README.md) for an overview.

## Download files over HTTP(S)

```sh
xs https://example.org/large.iso ~/Downloads/
xs -j8 -x6 -k1M --checksum=sha256:HEX https://example.org/large.iso ~/Downloads/large.iso
xs --download --input-file=urls.txt --dir "$HOME/Downloads" --max-concurrent-downloads=4
```

XS-GET defaults to four simultaneous byte-range connections per file and four files per batch.
`-j`/`--jobs` or `-s`/`--split` sets the connection count, `-x` caps it per server for each
file, and `-k`/`--min-split-size` avoids splitting small files. A connection that finishes takes
half of the largest range left (each half at least 1 MiB, or `-k` if that is more), so one slow
connection doesn't hold up the file. A server that ignores ranges gets one stream. The command supports redirects, timeouts, retries, custom HTTP headers,
`--user-agent` and `--referer`. An input list contains one URL per line, with `#` comments.
Only HTTP(S) download mode uses these options. `rsync://` is unchanged.

A file you don't name takes the server's name (`Content-Disposition`, `filename*` first), or
else the last part of the URL. A server's name with a slash or a control character, or a leading
dash, is not used. `--dry-run` doesn't ask the server, so it lists the URLs' names.

Interrupted range downloads resume automatically when the server supplies a strong ETag or
you supply a full-file checksum. Each saved range prefix is hashed and checked before reuse.
Without a reliable identity, or if the server stops honoring ranges, the download starts again.
Use `--continue=false` to discard earlier progress. `--checksum` accepts `sha256:`, `sha512:`
and `blake3:` hex digests and the aria2-style `sha-256=HEX` spelling. The finished file is
published atomically after verification. Existing files are kept unless `--allow-overwrite`
is given. Use `--progress=json` for NDJSON instead of the live display.

## Flash or back up a Linux disk

```sh
xs --write-devices --dry-run image.iso.xz /dev/sdX
xs --write-devices image.iso.xz /dev/sdX
xs /dev/sdX backup.img.zst
```

XS-DD shows the target's model, capacity and partitions. It refuses a partition as a flash
target, and normally refuses mounted, busy or non-removable disks and disks used for active
swap. `--force-device` deliberately overrides those protections. It does not allow choosing
a partition, writing a known oversize image or overwriting the disk that holds the input.
The device must already be accessible to the process. Nothing is unmounted automatically.

Raw images and `.xz`, `.zst`, `.gz` and `.bz2` compressed images are written as a stream.
The disk is synced and read back to verify it unless `--no-verify` is set. Backups to these
same compression formats are created as new files and published only when complete. They are
byte-for-byte disk reads, not filesystem snapshots. For a consistent backup, unmount the source
or use a snapshot device. The Rust flash and backup commands use local devices only.

## Releases

A pushed `v*` tag builds xs and xxplorer and puts them on the GitHub release page
(`.github/workflows/release.yml`). Those files are unsigned, and xs built there has no release
keys (`XS_RS_ALLOW_NO_KEYS=1`), so it doesn't download releases itself. The rest of this section
is about signed releases.

Build Linux amd64 and Linux arm64 binaries and the two macOS slices with
`scripts/build-release.sh TARGET OUTPUT`, then combine the macOS slices with
`lipo`. Set `XS_RS_RELEASE_KEY_DIR` on each builder to the same directory
containing the public `ed25519.der` and `ml-dsa-65.der` keys in SubjectPublicKeyInfo format.
Export those files from release keys with `openssl pkey -in KEY -pubout -outform DER`.

After smoke-testing the binaries, stage `xs-rs-linux-amd64`, `xs-rs-linux-arm64`,
and `xs-rs-darwin-universal` on the offline signing machine. Run the signer with
the release version and the two private keys.

```sh
python3 xs/rs/scripts/sign-release.py RELEASE_DIR --version 0.1.0 \
  --public-keys PUBLIC_KEY_DIR --ed25519-key ED25519_PEM --ml-dsa-65-key ML_DSA_65_PEM
```

The signer verifies its output against the build's two public keys. Publish the
three binaries together with `SHA256SUMS`, `SHA256SUMS.ed25519.sig`, and
`SHA256SUMS.ml-dsa-65.sig`. For downloaded installs, xs verifies both signatures
and the SHA-256 of the requested asset before sending it to the peer.

### Rebuild and verify a release candidate

Use the same clean commit and public-key files on both builders. Linux uses
Zig 0.17.1, `cargo-zigbuild` 0.24.0 and CMake 4.5.1. The repository selects the
Rust toolchain. Use both musl targets when rebuilding the full Linux set. The
macOS candidates use Xcode 16.4 and its macOS 15.5 SDK.

The build records the commit, target, toolchain, public-key digests, and the
zstd, xxHash, AWS-LC and AWS-LC Rust package digests beside each slice in
`*.build.json`. On Freya, build from the same commit and compare the local
binary with the downloaded CI candidate using `cmp`. Check that their build
records identify the same inputs before signing.

The [release candidate workflow](../../.github/workflows/xs-rs-release.yml)
uses `XS_RS_ED25519_DER_B64` and `XS_RS_ML_DSA_65_DER_B64` repository variables
for the public keys. It smoke-tests and attests the candidate binaries and
their build records. Verify the attestation against the repository that ran
the workflow. [GitHub CLI attestation verification](https://cli.github.com/manual/gh_attestation_verify)

```sh
commit=$(git rev-parse HEAD)
gh attestation verify "$ci_binary" --repo "$release_repo" \
  --signer-workflow "$release_repo/.github/workflows/xs-rs-release.yml" --source-digest "$commit"
sha256sum "$freya_binary" "$ci_binary"
cmp "$freya_binary" "$ci_binary"
```

## Source and development

The protocol is defined by `xs-wire` and the engine. It began as the C++ engine's, whose source
(`legacy/xs-cpp/src/remote.cpp` and `common.h`) and wire tests (`legacy/xs-cpp/tests/*wire_test.py`)
were the reference for the port.

| Crate | What it holds |
|---|---|
| `xs-wire` | Frames, LEB128 and zigzag integers, strings, frame types, feature bits, HELLO and `F_MSG` |
| `xs-engine` | The engine: the `xs` client and `--server` (DIR/NEED/DATA transfer, source walk, destination write), and the library API below |
| `xs` | The `xs` program: `xs_engine::main()` |

### xs-engine as a library

xdis pushes and pulls with xs-engine in its own process instead of running `xs` (plan.md
XS-LIB). A [`Transfer`](xs-engine/src/api.rs) is one `xs` command line:

```rust
use xs_engine::{Cancel, Transfer};

let cancel = Cancel::new(); // cancel.cancel() from another thread stops the run
let report = Transfer::new("staging/", "worker:/scratch/in/")
    .archive()
    .rsh("ssh -F /home/me/.cache/xdis/ssh/worker.conf")
    .rsync_path("~/.local/bin/xs")
    .files(["7/tasks/3/page-001.png"]) // --files-from, in memory
    .jobs(8)
    .run(&cancel, |message| eprintln!("{}", message.text));
if !report.success() {
    eprintln!("{}", report.describe()); // xs exited 23: file has vanished: "..."
}
```

- **Several at once.** Each run keeps its own counters, exit code, messages and remote shell
  (`xs-engine/src/context.rs`), so a caller can run several on its own threads. xdis runs up to
  two per worker.
- **What it reports.** The exit code `xs` would have exited with, files and bytes moved,
  bytes on the wire, and the diagnostics it printed. Each message also goes to the callback as it
  happens.
- **Cancel.** The run's ssh gets SIGTERM, so its reads and writes fail. The far end's `xs`
  removes its temporary files, and the run returns, reporting itself cancelled.
- **The far end.** It is the `xs --server` installed on the other host, over the same
  version 4 protocol, so an engine build talks to an installed `xs` of any recent version.
- **What a library run leaves out.** It draws no progress, does not ask on a terminal, does not
  fall back to rsync, and does not install, watch or serve. Its ssh gets a process group of its
  own, so a Ctrl-C in the caller's terminal is the caller's to handle. A local copy needs the
  `xs` program as its peer (`Transfer::program`).

```sh
cargo test -p xs-engine -p xs -p xs-wire -p xs-browse         # from the repository root
XS_BIN=path/to/c++/xs cargo test -p xs-engine -p xs           # also against a C++ xs --server
cargo build -p xs                                             # target/debug/xs
```

The C++ engine for `XS_BIN` builds from `legacy/xs-cpp` (see the [xs README](../README.md#development)).

The order of the port (`benchmarks/lab/engineer.py`, `PORT_STEPS`), each step proven against the C++
binary before the next:
1. `config-frames`: the configuration frames after HELLO, in xs-wire;
2. `mvp`: one long session, planned by [HANDOFF.md](HANDOFF.md): the rest of the codec, a server that
   receives and sends, and a client, interoperating with the C++ xs and at least as fast as it;
3. features in order of value: ZSTD, IDMAP, IO_CONTROL, OUTPUT, HLINK, RESUME, DELTA, filters, xattrs,
   POSIX ACLs.
