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
git-ignored `.cargo/local.toml` at the xcalibur root. The tracked `.cargo/config.toml` includes it, and Cargo reads
both from any folder in the workspace:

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
| Windows | Visual Studio 2022 Build Tools (C++, Windows SDK and the Clang component), `rustup` (`x86_64-pc-windows-msvc`), CMake | Set `FFMPEG_DIR` to a shared FFmpeg 9.1 SDK. The Linux cross-check uses the Windows GNU target and Zig |

The backends use system FFmpeg on Linux, Homebrew FFmpeg on macOS, and a shared SDK on
Windows found through `FFMPEG_DIR`. The Windows encoder probe compares working NVENC, AMF,
Quick Sync, and hardware Media Foundation encoders. Software Media Foundation and libx264
are available as fallbacks when the FFmpeg build supports them. `ffmpeg-sys-next` must be at least 9.1.1 to build
against FFmpeg 9.1. Run native OS tests using the [verification matrix](MATRIX.md).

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

## Stream benchmarks

Run `xv bench play --seconds 5` with an FFmpeg build that includes libx264. The benchmark
creates both peers on loopback with temporary identities, streams a synthetic moving pattern at
120 fps, and sends a controller stick sweep alongside relative mouse events at a target of 1000 Hz.
It prints one JSON report with frame intervals, gaps longer than two frame periods, and marker
latencies for the two input streams.

Run `xv bench input --seconds 5` for separate key, click, relative movement and controller
button figures. `cargo test -p xv --test input_latency` exercises that command without a
graphical session.

The `still`, `scroll`, `video`, `drag` and `typing` workloads generate a static desktop,
scrolling code, full-frame motion, a dragged window or typed text, respectively. Save two
reports from the same workload to compare a change.

```bash
xv bench scroll --seconds 5 > before.json
xv bench scroll --seconds 5 > after.json
python3 tools/xv/scripts/compare-bench.py before.json after.json
```

The comparison exits with status 1 if a metric worsens by more than 10%. The report measures
encoded payload bitrate and combined process CPU use on Unix. Both loopback peers use software
codecs and share one process.

The measurement starts when the client queues the input and ends when the viewer's software
decoder sees the changed marker. This endpoint is suitable for headless runs and excludes display
presentation, physical device polling, and the panel's scanout time.

## xxv session presentation

For a windowed session, `XCAL_XV_VIEWER_THEME` accepts `dark`, `light`, `blackbird`,
`blackbird-light`, `macos-dark`, `macos-light` and `high-contrast`. The viewer paints its
menu with the shared Blackbird tokens and uses the
`dev.xxv.Xxv` window ID and icon on Linux. The optional `XCAL_XV_VIEWER_BACKGROUND` accepts
`theme`, `neutral`, `blue`, `violet`, `green`, `teal`, `red` or `brown`, with Red as
the default.

```sh
XCAL_XV_VIEWER_THEME=blackbird XCAL_XV_VIEWER_BACKGROUND=red xv HOST
```

## Viewer session pipe

The xxv launcher uses the [viewer session pipe](session-pipe.md) to control a windowed xv session.
The protocol lives in `xv-ctl::viewer`. Test it against a local fake server with
`apps/xxv/spikes/session-process/verify.py` from the suite root, passing the path to a built xv.
