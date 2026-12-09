# Developing xv

## Layout

| Crate | Holds |
|---|---|
| `crates/xv` | The `xv` binary: command line, config, logging, exit codes |
| `crates/xv-server` | Server backends on Streetlight's `host-core`; only the current OS's backend is compiled |
| `crates/xv-viewer` | The viewer on Streetlight's `client-core`; builds without any server backend |
| `crates/xv-keymap` | Key code tables between evdev and each platform |
| `crates/xv-ctl` | The local control socket of a running `xv server` |

Libraries never look up directories themselves: the binary resolves them (`xv::config::Paths`) and
passes them in.

## Streetlight

xv builds on Streetlight's `master`. Changes xv needs in Streetlight are made there, as Streetlight
commits (plan.md, E1).

The xcalibur workspace's root `Cargo.toml` pins the Streetlight crates to one master commit as git
dependencies. To build against a local checkout beside `xcalibur/` while changing both, add a
git-ignored `.cargo/config.toml` at the xcalibur root (Cargo reads it from any folder in the workspace):

```toml
[patch.'https://github.com/s4njee/streetlight.git']
streetlight-proto = { path = "../streetlight/crates/proto" }
streetlight-client-core = { path = "../streetlight/crates/client-core" }
streetlight-host-core = { path = "../streetlight/crates/host-core" }
streetlight-host = { path = "../streetlight/crates/host" }
```

Cargo still fetches the pinned commit from GitHub to resolve the patch, so it must be pushed. Push
Streetlight changes before pinning them: move the pin by changing `rev` in the root `Cargo.toml`,
then run `cargo update -p streetlight-proto`.

Don't run `cargo fmt --all` with that patch in place: `--all` also formats path dependencies, and
Streetlight is not formatted with rustfmt. Use `cargo fmt` (workspace members only).

## Platforms

| OS | Toolchain | Notes |
|---|---|---|
| Linux | `rustup`, a C compiler | The default build needs no system libraries. `--features xv-server/streetlight-linux` pulls in Streetlight's Linux host and needs PipeWire, Wayland, libva, libclang and FFmpeg development packages |
| macOS | Xcode command line tools, `rustup` | Builds are signed with a self-signed code-signing certificate, not notarised (plan.md, XV-602) |
| Windows | Visual Studio 2022 Build Tools (C++ and Windows SDK), `rustup` (`x86_64-pc-windows-msvc`) | `ring` needs MSVC; cross-checking from Linux needs `cargo xwin` |

FFmpeg arrives with the viewer and server backends (E5–E8). The plan: system packages on Linux
(`ffmpeg` with x264), Homebrew on macOS, and a pinned GPL shared build on Windows found through
`FFMPEG_DIR`. `ffmpeg-sys-next` must be at least 9.1.1 to build against FFmpeg 9.1.

## Configuration and logs

| OS | Config directory |
|---|---|
| Linux | `$XDG_CONFIG_HOME/xv`, usually `~/.config/xv` |
| macOS | `~/Library/Application Support/xv` |
| Windows | `%APPDATA%\xv` |

`--config-dir DIR` or `XV_CONFIG_DIR` replaces it; use a scratch directory in tests and the lab so
identities stay apart. The directory is owner-only (0700), and secrets in it are 0600 on Unix.
`config.toml` takes `[viewer]`, `[server]` and `[hosts.NAME]` sections; unknown keys are errors, so
typos don't pass silently.

Diagnostics go to stderr: `-v` info, `-vv` debug, `-vvv` trace, `-q` errors only, or a full filter in
`XV_LOG` (`XV_LOG=streetlight_client_core=trace`). Results go to stdout.

## Checks

```bash
cargo fmt --check
```

```bash
cargo clippy --workspace --all-targets -- -D warnings
```

```bash
cargo test --workspace
```

CI runs the same three on Linux, macOS and Windows (`.github/workflows/ci.yml`).
