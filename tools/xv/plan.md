# xv plan

## Product goal

`xv` is a small command-line remote desktop tool written in Rust. One binary does both jobs:

```bash
xv server              # share this desktop
xv 192.168.1.20        # open a window showing that desktop, with keyboard, mouse and audio
```

Linux, macOS and Windows can each run the server and the viewer, in any combination. Video, audio,
pairing and transport come from **Streetlight** (`~/Projects/streetlight`). xv is the thin, portable
shell around it: a CLI, a capture and input backend per OS, and a plain viewer window.

**v1 is CLI only.** The viewer is still a window (it has to show the remote screen), but it has no
menus, launcher, settings screens or tray icon. Everything is chosen with flags, config files and
keyboard shortcuts, and status goes to the terminal. A GUI is v2 (see [v2 and later](#v2-and-later)).

### What "done" means for v1

| Area | v1 commitment | Epic |
|---|---|---|
| Start and connect | `xv server` and `xv HOST[:PORT]`, LAN discovery (`xv list`), saved hosts, a direct address over a routed network or VPN | E2, E3 |
| Trust | PIN pairing from the terminal, pinned identities, a device list, revoke, view-only guests | E3 |
| See and control | One display or all displays, keyboard, mouse, scroll, held keys released on focus loss, view-only mode | E4–E9 |
| Hear | Stereo system audio from the server, mute | E9 |
| Exchange | Plain-text clipboard both ways; send and receive a file or folder | E10 |
| Stay up | Reconnect after a dropout, loss recovery, adaptive bitrate | E11 |
| Install | One binary per OS, a user agent/service that starts the server at sign-in, `xv install user@host` | E12 |
| Every pair works | All nine server × viewer OS combinations pass the same checklist | E13 |

**Out of scope for v1:** any GUI chrome, the login screen and lock screen, Windows UAC/secure desktop,
running as a system service, relays or accounts, automatic port forwarding, internet access without a
VPN, recording, printing, and compatibility with VNC/RFB clients.

---

## Building on Streetlight

Streetlight already has almost everything below the window and the capture backend. Observed
2026-12-08 on its `master` (7aa422c, where the `codex/p0-security-recovery` work was merged that day):

| Streetlight piece | What it gives xv | Gap xv has to close |
|---|---|---|
| `crates/proto` | Media packet format, Reed-Solomon FEC, AES-128-GCM per packet, control messages (`InputEvent` with evdev key codes, `Codec`, `ClientCaps`, displays), SPAKE2 pairing, QUIC/rustls config | None for v1 |
| `crates/client-core` | `Client` (connect, pair, list displays, start, stop), `MediaSink` trait receiving Annex-B access units and Opus packets, input worker, stats, mDNS discovery, known-hosts store | Builds and tests on Windows (key-file permissions are `#[cfg(unix)]` only; `file-io` is Unix/Apple only) |
| `crates/host-core` | Portable host: QUIC control server, `Host` trait, pairing, per-device permissions, adaptive bitrate, media send, chat, session file transfer. `desktop::Service` wraps all of it and takes encoded video and PCM from a platform backend | The backend boundary is a C ABI (`sl_host_open`, `sl_host_video`, `sl_host_pcm`, callbacks for start/stop/input/clipboard) built for the Swift Mac host. xv needs the same boundary as a Rust trait |
| `crates/host` (has a `lib.rs`) | Linux host: KWin virtual outputs, PipeWire DMA-BUF capture, the XDG portal capture path, VA-API encode, uinput and libei input, PipeWire audio | Only reachable as the `streetlight-host` daemon today; xv needs its capture/encode/input pieces as a library behind a feature |
| `clients/macos` (Swift) | Proof that ScreenCaptureKit + VideoToolbox + CGEvent input work against host-core | Swift, not Rust. xv reimplements this backend in Rust with `objc2` bindings |
| `backlog-windows.md` | Researched choices for a Windows viewer (D3D11VA decode, scan code → evdev table, raw input, `ClipCursor`) | xv uses the research; it builds a portable viewer, not a Win32-only one |
| `plan-desktop.md` DT-401/DT-402 | Researched choices for a Windows host (Desktop Duplication, Media Foundation, WASAPI loopback, `SendInput`) | Deferred in Streetlight; xv does it |

**Decisions**

- **xv speaks Streetlight's protocol (`streetlight/4` ALPN) unchanged.** An `xv server` is a Streetlight
  host, and `xv HOST` is a Streetlight viewer. The existing Mac app, iPad, and Pi clients can view an
  `xv server`, and `xv` can view a `streetlight-host`. Protocol changes happen in Streetlight first.
- **Its own ports and mDNS service** (decided 2026-12-08): UDP **47810** (QUIC control) and **47811**
  (media), advertised as `_xv._udp`. `xv server` and `streetlight-host` can run on one machine without
  `--port`. Streetlight clients reach an xv server by typing `host:47810`; they won't discover it.
- **Streetlight crates are git dependencies on Streetlight's `master`, pinned to a commit**, not
  `path = "../streetlight"`. During development, a `[patch]` section in a git-ignored
  `.cargo/local.toml` can point at the local checkout.
- **Changes xv needs in Streetlight are made there, as commits on Streetlight's `master`** (E1), so
  Streetlight's own Mac host and clients keep working and benefit.
- **The software encoder is x264** (decided 2026-12-08), through FFmpeg's `libx264`. xv's own source
  stays `MIT OR Apache-2.0` like Streetlight, but any binary that links x264 is distributed under
  GPL-2.0-or-later, with the corresponding source offer. Release builds use GPL FFmpeg builds.
- **No paid Apple developer account** (decided 2026-12-08): there is a free Apple ID only, so no
  Developer ID signing and no notarisation. macOS builds are signed with a self-signed code-signing
  certificate kept in the login keychain, which gives `xv.app` a stable code identity so Screen Recording
  and Accessibility grants survive rebuilds on the machines where it's installed (XV-602, XV-1201).
- **xv has its own identity and trust store** (`~/.config/xv/`, `~/Library/Application Support/xv/`,
  `%APPDATA%\xv\`), separate from Streetlight's, so pairing one never pairs the other.

## What we take from xsyncv4

xsyncv4 (`xs`, and its Rust port `xs-rs` in `rs/` on `main`) is a fast rsync work-alike. It is not
part of the media path, but several of its pieces fit xv directly:

| From xsyncv4 | Use in xv | Story |
|---|---|---|
| `xs-rs --install HOST`: copy the right build to a remote over ssh, check it against `SHA256SUMS` | `xv install user@host` puts a matching `xv` on another machine | XV-1204 |
| ssh as the trust anchor (`-e`, `ControlMaster`, `BatchMode`) | `xv ssh user@host` starts a one-shot server over ssh and pins its fingerprint without a PIN | XV-305 |
| Release workflow: Linux amd64/arm64 and universal macOS, smoke-tested on each platform, published with `SHA256SUMS` | xv's release workflow, plus Windows x86-64 | XV-1201 |
| rsync-style CLI discipline: documented exit codes, `--progress=json`, shell completions | `xv` exit codes, `--json` on `status`/`list`/`devices`, completions | XV-205, XV-206 |
| `docs/crypto.md`: one page saying what protects each layer and what doesn't | `docs/security.md` for xv | XV-1303 |
| Lab hosts and the Mac at 192.168.1.133 reachable over ssh | The test matrix in E13 | XV-1301 |
| xs-rs for bulk tree sync, iroh (`xs-helper`) for NAT traversal | Not in v1. Candidates for large folder transfer and for connecting without a VPN | v2 and later |

---

## Architecture

```
                     xv server (one per signed-in desktop)                    xv HOST (viewer)
 ┌────────────────────────────────────────────────────────────┐   ┌───────────────────────────────────────────┐
 │ xv CLI  ── local control socket ── `xv server status|pair` │   │ xv CLI: args, saved hosts, PIN prompt      │
 │   │                                                        │   │   │                                        │
 │ host-core desktop::Service (Streetlight)                   │   │ client-core Client (Streetlight)           │
 │   QUIC control, pairing, permissions, FEC/AES/UDP media ───┼──►│   QUIC, reassembly, FEC, decrypt           │
 │   ▲ encoded AUs + PCM          │ input/clipboard callbacks │   │   │ MediaSink: Annex-B AUs + Opus          │
 │ ServerBackend (per OS)         ▼                           │   │ decode (FFmpeg hwaccel per OS)             │
 │   Linux:   portal/KWin → PipeWire → VA-API | libei/uinput  │   │ present: winit window + wgpu (NV12 → RGB)  │
 │   macOS:   ScreenCaptureKit → VideoToolbox | CGEvent       │   │ audio: Opus → cpal                         │
 │   Windows: DXGI Duplication → MF/FFmpeg    | SendInput     │◄──┼─ input: winit keys → evdev, mouse, scroll  │
 └────────────────────────────────────────────────────────────┘   └───────────────────────────────────────────┘
```

### Workspace layout

```
xv/
  Cargo.toml              workspace, pinned Streetlight git deps
  crates/
    xv/                   the binary: clap CLI, subcommand dispatch, terminal output, exit codes
    xv-server/            ServerBackend trait and backends: linux/, macos/, windows/ (cfg-gated)
    xv-viewer/            window, decode, render, input capture, audio out
    xv-keymap/            evdev ⇄ winit KeyCode, Windows scan codes, macOS virtual key codes
    xv-ctl/               local control socket protocol (Unix socket / named pipe), JSON lines
  docs/
  packaging/              systemd user unit, launchd agent, Windows logon task, completions
```

### Key technology choices

| Concern | Choice | Why |
|---|---|---|
| CLI | `clap` (derive), `clap_complete` | Standard, generates completions and help |
| Viewer window and input | `winit` | One event loop on all three OSes, physical key codes, DPI events, fullscreen |
| Rendering | `wgpu`, NV12/P010 planes uploaded as textures, one shader for YUV → RGB | One renderer over Vulkan, Metal and D3D12. Zero-copy import per OS is a later optimisation (XV-805) |
| Decode | FFmpeg via `ffmpeg-sys-next`: VA-API (Linux), VideoToolbox (macOS), D3D11VA (Windows), software fallback | One decode path in Rust, matching Streetlight's Linux client; hardware decode everywhere without per-OS decoders |
| Viewer audio | `opus` + `cpal` | Same as Streetlight's Linux client |
| Linux capture | Streetlight's KWin path on KDE; XDG ScreenCast + RemoteDesktop portals elsewhere; X11 later | KDE is already zero-copy and measured; the portal covers GNOME and wlroots |
| Linux encode/input | Streetlight's VA-API encoder; libei (portal) or uinput | Already measured in Streetlight |
| macOS capture/encode/input | `objc2-screen-capture-kit`, `objc2-video-toolbox`, CoreGraphics `CGEvent` | Same APIs as Streetlight's Swift Mac host, from Rust |
| Windows capture/encode/input | `windows` crate: DXGI Desktop Duplication, Media Foundation H.264 (or FFmpeg `h264_nvenc`/`h264_amf`/`h264_qsv`), WASAPI loopback, `SendInput` | The Streetlight DT-402 choices |
| Interchange codec | H.264 SDR first; HEVC and AV1 when both ends support them (`Codec::Auto`) | H.264 encodes and decodes in hardware on everything; matches Streetlight's desktop plan |
| Local control | Unix domain socket / Windows named pipe, owner-only, JSON lines | Lets `xv server pair 1234` work from a second terminal or when the server runs as an agent |

### CLI at a glance

```text
xv HOST[:PORT] [options]          connect and open a viewer window
    --display N | --display all   which display to show (default: the server's primary)
    --view-only                   send no input
    --fullscreen
    --codec auto|h264|hevc|av1    --bitrate 20M   --fps 60   --no-audio
    --scale fit|1:1
xv list [--json]                  servers on the LAN (mDNS)
xv hosts [--json]                 saved hosts; `xv hosts rename|rm`
xv server [options]               share this desktop until Ctrl+C
    --port 47810   --bind ADDR   --name NAME   --view-only   --no-audio   --no-clipboard
    --display N|all   --once      (accept one session, then exit)
xv server status|pair PIN|devices|revoke ID|kick|stop [--json]
xv server agent install|uninstall|status      start at sign-in (systemd --user, launchd, logon task)
xv send HOST PATH... / xv recv HOST [DIR]     file transfer inside a session's grant
xv ssh user@host [viewer options]             one-shot server over ssh, then view it
xv install user@host                          copy a matching xv to another machine
xv doctor                                     check capture, encode, decode, input and permissions here
xv completions bash|zsh|fish|powershell
```

Viewer shortcuts use **Ctrl+Alt+Shift** (Ctrl+Option+Shift on macOS) so they never collide with the
remote desktop: **Q** quit, **F** fullscreen, **G** grab/release the keyboard, **V** toggle view-only,
**1–9** switch display, **0** all displays, **S** print stats to the terminal, **M** mute.

---

## Milestones

| Gate | Deliverable | Exit check |
|---|---|---|
| M0 | Foundation | Workspace builds on Linux, macOS and Windows in CI. Streetlight pinned. E1 Rust backend trait merged in Streetlight |
| M1 | **Linux → Linux** | `xv server` on KDE, `xv HOST` on a second Linux box: pair by PIN, 1080p60 H.264, keyboard, mouse, audio, 10 minutes with 0 decode errors |
| M2 | **Linux ⇄ macOS** | The Mac at 192.168.1.133 views the KDE desktop with `xv`, and the KDE box views the Mac. Screen Recording and Accessibility permission handling verified on the Mac |
| M3 | **Windows both ways** | Windows server viewed from Linux and macOS; Windows viewer of Linux and macOS servers |
| M4 | Daily use | Clipboard, files, reconnect, multi-monitor, agents, `xv ssh`, `xv install`, release binaries with checksums |
| M5 | v1 release | All nine OS pairs pass the E13 checklist; docs complete; a Streetlight client can view an `xv server` |

M1 is the critical path. The macOS viewer (E7 on macOS) can start as soon as M1's viewer works on Linux,
before the macOS server.

M1 status 2026-12-09: every piece is built. Server and window were checked together on this KDE
machine only (`xv server`, then `xv 127.0.0.1 --view-only --stats-json`): 1080p60 H.264, VA-API
encode and decode, 2,410 frames in 40 s with 0 decode errors and 0 lost. Still open:
- The run on a second Linux box (the Pi 5, neo.local) was not done: neo.local did not resolve during
  this work.
- Keyboard, mouse and audio across two machines are unchecked: a viewer on its own desktop can only
  run view-only.
- The 10-minute soak waits on that second box.

M2 status 2026-12-09: done. The Mac is mbp.local (now 192.168.1.84 on Avalon2), not 192.168.1.133.
- Keyboard and mouse were confirmed by hand both ways: the Mac's window controlled KDE, and KDE's
  window controlled the Mac once xv.app had Accessibility.
- xv.app signed with the Apple Development identity kept its Screen Recording and Accessibility
  grants across a rebuild (XV-602).
- Signing has to run from Terminal on the Mac, where the login keychain is unlocked.
- **Mac views KDE: works.** 1080p60 H.264 decoded with VideoToolbox: 2,696 frames in 45 s with 0
  decode errors and 0 lost. Both machines were on Wi-Fi, so the round trip was 86–272 ms and audio
  had 233 underruns.
- **KDE views the Mac: works.** xv.app, with Screen Recording granted, captured the 3456×2234
  display and sent it as 1670×1080: 422 frames in 45 s with 0 decode errors, 0 lost, 20 ms round
  trip.
  - About 6 fps on a mostly still screen: ScreenCaptureKit only sends changes, plus a refresh every
    250 ms.
  - Keyframes were 1.3–1.8 a second, because of a one-second maximum keyframe interval copied
    from the Swift host. Now, like Streetlight's Linux encoder, the Mac sends keyframes only when
    host-core asks: 11 in 40 s instead of 72, and 0.17 Mbit/s instead of about 2 on a mostly
    still screen.
  - This run was view only. After Accessibility was granted, a second run had control and input
    worked.
- Keyboard and mouse from the Mac's window are not verified yet.

---

## E0 · Foundation

Status 2026-12-08: workspace, crates, `config.toml`, private file helpers, logging, exit codes,
`--version` and completions are in. The Streetlight crates are git dependencies pinned to
master `7aa422cd`, pushed 2026-12-08. The CI workflow is written but has never run, because xv has no
GitHub remote yet, so the macOS and Windows builds are unverified.

**XV-001 — As a developer, I can build xv on Linux, macOS and Windows from a clean checkout.**
Acceptance:
- Cargo workspace with the crates above, edition 2024, `MIT OR Apache-2.0` like Streetlight.
- Streetlight crates (`streetlight-proto`, `streetlight-client-core`, `streetlight-host-core`, and on
  Linux `streetlight-host` behind a feature) come from a pinned git commit. A documented
  `.cargo/local.toml` `[patch]` points at a local checkout for joint development.
- Platform dependencies are `cfg`-gated: a macOS build pulls in no PipeWire or Wayland, a Windows build
  no Unix-only crates. `cargo build -p xv-viewer` does not build any server backend.
- FFmpeg discovery documented per OS (system packages on Linux, Homebrew on macOS, a pinned LGPL
  shared build with `FFMPEG_DIR` on Windows).
- `README.md` states requirements and the one-line build per OS.

**XV-002 — As a maintainer, every push is built and tested on all three OSes.**
Acceptance: GitHub Actions matrix (ubuntu-24.04, macos-14, windows-2022) runs `cargo fmt --check`,
`clippy -D warnings`, and `cargo test`. Tests that need a GPU, a display or permissions are marked
`#[ignore]` and run in the lab (E13), not CI.

**XV-003 — As a user, xv behaves the same way on every OS where it can.**
Acceptance: Config, identity and saved hosts live in the OS's per-user config directory (`directories`
crate), created with owner-only permissions (POSIX mode 0600/0700; on Windows the per-user profile
ACL). Logging goes to stderr through `tracing` with `-v`/`-vv` and `XV_LOG`. Human output goes to
stdout; `--json` output is stable and documented.

## E1 · Streetlight changes xv depends on

These are Streetlight commits, reviewed and tested in that repository, so its Mac host and clients
keep working.

Status 2026-12-09: done in Streetlight `f81be3f`, `31f34a9` and `dde44c1` on master (local, not yet
pushed). XV-101: `desktop::Service` takes `Arc<dyn DesktopPlatform>`, with the C ABI as a wrapper whose
symbols and status JSON are unchanged; a loopback test drives it with client-core. The Swift Mac host
was not rebuilt. XV-102: proto, client-core and host-core (`desktop-ffi`) type-check for Windows and
macOS through zig, but nothing has been built or tested on those OSes; on Windows the key files rely
on the per-user profile ACL (`%APPDATA%`), which is documented. Session file transfer is unavailable on
Windows. XV-103: `streetlight-host` was already a library with public capture, encode and input; only
audio was missing, and it now has `AudioCapture::start_pcm`. No feature flag was needed. XV-104: done,
including client-core `discovery::browse_service` with TXT records.

**XV-101 — As an xv server backend, I can plug into host-core's desktop service from Rust.**
Acceptance:
- Add a Rust trait to `host-core` (for example `DesktopPlatform`: `start(epoch, format)`,
  `stop(epoch)`, `input(epoch, InputEvent)`, `clipboard(epoch, request)`, `displays()`) and a
  `Service::open(config, Arc<dyn DesktopPlatform>)` constructor with a typed `Config`, plus Rust
  methods for `video`, `pcm`, `force_idr`, `status`, `respond` (pairing), `device_policy`, `disconnect`.
- Re-express the existing `sl_host_*` C ABI as a thin wrapper over the trait. The Swift Mac host builds
  and passes its existing tests unchanged.
- Input reaches the backend as typed `InputEvent`s, not the C ABI's `(kind, a, b)` integers.
- `Service` exposes pairing prompts and status changes as a channel or callback, so a CLI can print
  them and answer them without polling.

**XV-102 — As an xv viewer on Windows, I can use client-core.**
Acceptance: `streetlight-proto` and `streetlight-client-core` build and pass their tests on
`x86_64-pc-windows-msvc` (Streetlight WIN-1xx). Identity and known-hosts files get a private location on
Windows instead of relying on `#[cfg(unix)]` permissions. The file-transfer receiver either supports
Windows or reports "file transfer unavailable" in capabilities instead of failing to build.

**XV-103 — As the Linux xv server, I can reuse Streetlight's Linux capture, encode and input.**
Acceptance: `streetlight-host` exposes, behind a `lib` feature, the KWin virtual/mirrored output
capture, the portal capture, the VA-API encoder, PipeWire audio capture and the uinput/libei injectors as
library calls that produce encoded access units and PCM and consume `InputEvent`s. The
`streetlight-host` daemon uses the same calls, and its existing tests and `capture-test` still pass.

**XV-104 — As an xv server, I use my own ports and mDNS service through host-core.**
Acceptance: host-core's desktop `Config` takes the mDNS service type and extra TXT records instead of
always using `streetlight_proto::control::MDNS_SERVICE` (`_streetlight._udp`); the control and media
ports are already configurable. client-core discovery takes the service type to browse. xv uses
`_xv._udp` on 47810/47811 with TXT `impl=xv` and its version. Streetlight's defaults are unchanged.

## E2 · The command line

Status 2026-12-09: done for the terminal; the window is E8 and capture is E5–E7. `xv HOST` resolves
addresses, saved names and mDNS names, pairs by PIN, pins the server, and reports the stream, then
counts frames until Ctrl+C. `xv server` refuses to start without a capture backend (exit 10); the
hidden `--fake-capture` runs the full service with placeholder frames, prompts for PINs on stdin and
prints pairings, sessions and disconnects. `xv list` groups each server's addresses and prefers the
LAN. `xv hosts` lists, renames, re-addresses and forgets (`rm`). The man page is the hidden `xv man`.
`crates/xv/tests/e2e.rs` runs the binaries on loopback and checks exit codes 0, 2, 3, 4 and 10, PIN
pairing, Streetlight's 5-second limit between pairing attempts, reconnecting by saved name without a
PIN, and stopping on SIGINT within 2 s. Codes 5, 6 and 7 are mapped from Streetlight's error text and
unit-tested only. Needs Streetlight `73ffa8c` (local, not pushed): the desktop `Config` sets new
devices' permissions, so viewers of `xv server` get control unless `--view-only`. Not done here:
`xv server pair/status/stop` (XV-302), devices and grants (XV-303), the old and new fingerprints in the
identity-changed message (XV-304; client-core does not return the new one).

**XV-201 — As a user, `xv HOST` connects to a server and opens a window on its desktop.**
Acceptance: `HOST` is an IPv4 or IPv6 address, a hostname, `host:port`, `[v6]:port`, or the name of a
saved host or an mDNS-discovered server. The terminal shows progress (`connecting…`, `paired`,
`streaming 1920×1080@60 H.264`) and the reason on failure. Exit 0 when the user quits, non-zero on
failure (XV-205).

**XV-202 — As a user, `xv server` shares this desktop until I stop it.**
Acceptance: Prints the name, addresses, ports, capture backend, encoder and what is allowed (control,
audio, clipboard, files). Prints each connection, disconnection, and pairing request as it happens.
Ctrl+C (or SIGTERM, or closing the console on Windows) stops capture, releases held input, closes
listeners and exits within one second.

**XV-203 — As a user, I can find servers on my LAN.**
Acceptance: `xv list` browses mDNS for two seconds (`--wait` to change) and prints name, address, port,
`xv`/Streetlight, and whether it is already paired. `--json` gives the same as JSON lines.

**XV-204 — As a user, I can save and name the hosts I use.**
Acceptance: A successful connection saves the host with its pinned fingerprint. `xv hosts` lists them,
most recent first; `xv hosts rename OLD NEW`, `xv hosts rm NAME`, `xv hosts set-address NAME ADDR`.
Changing an address never changes the pinned fingerprint. Per-host defaults (display, codec, bitrate,
view-only) can be set in `config.toml` under `[hosts.NAME]`.

**XV-205 — As a script author, I can rely on xv's exit codes.**
Acceptance: Documented, stable codes: 0 normal exit, 1 usage or a failure with no more specific code, 2 cannot reach host,
3 pairing refused or PIN wrong, 4 identity changed, 5 permission denied by the server or OS,
6 no compatible codec, 7 lost connection and gave up, 10 server could not capture or encode.
Tested per code where a test can force it.

**XV-206 — As a user, the CLI is easy to learn.**
Acceptance: `--help` on every subcommand with examples, `xv completions SHELL`, a man page generated from
clap (`xv.1`), and `xv --version` printing the xv version, git commit, Streetlight commit and protocol.

## E3 · Pairing and trust from a terminal

Status 2026-12-09: done, tested on Linux only. Needs Streetlight `92b4f35` (local, not pushed), which
says why pairing failed and puts both fingerprints in the identity error.
- XV-301: the viewer shows the PIN and waits 60 s. Wrong PIN, refusal, no answer and Streetlight's
  5 s limit between attempts each give their own message and exit 3. The server prints wrong PINs,
  refusals, viewers that gave up, and requests it refused after 62 s unanswered. A pairing continues
  on the same connection, which is what lets guests work.
- XV-302: the control channel is `control.sock` in the server's data directory (0700, socket 0600),
  not under `$XDG_RUNTIME_DIR`, so `--config-dir` keeps test servers apart. On Windows it is a loopback
  TCP port plus a random token in `control.json` in that per-user directory, instead of a named pipe
  with a DACL. That path is type-checked only. Subcommands: `pair [--guest]`, `refuse`, `status`,
  `stop`. A second `xv server` names the running one and exits 1.
- XV-303: `devices`, `allow`/`deny ID PERM…` (view, control, audio, clipboard, files, chat, all;
  ID is the 8-digit id, a fingerprint prefix or the name), `revoke`, `kick`. A guest is `pair --guest`
  or `g PIN` at the prompt. `--view-only`, `--no-audio` and `--no-clipboard` cap every device. The fake
  backend offers no audio, clipboard or files, so only view and control are exercised.
- XV-304: exit 4 shows the saved and presented fingerprints in full and how to `xv hosts forget`.
- XV-305: `xv ssh [-e CMD] [--xv PATH] DEST [view flags] [-- server flags]`. The remote server only
  accepts the viewer certificate named over ssh, with a PIN that travels only over ssh. It stops with
  `--once` when ssh closes or the viewer leaves. Tested with a stand-in for ssh on loopback, not
  against a real sshd. Remote desktops on macOS and Windows still need the agent (XV-1202).

**XV-301 — As a viewer, I pair with a new server using a PIN.**
Acceptance: On first contact the viewer prints a 4-digit PIN and waits. The server's terminal prints
`"name" at 192.168.1.133 wants to connect. Enter the PIN shown on the viewer:` and reads it. A wrong
PIN, a timeout (60 s), or a refusal gives a distinct message and exit code on both sides. Pairing is
Streetlight's SPAKE2 exchange, so certificates are pinned on both sides afterwards and later
connections need no PIN.

**XV-302 — As a server owner, I can approve pairings when the server has no terminal.**
Acceptance: `xv server` listens on an owner-only local control socket (Unix socket under
`$XDG_RUNTIME_DIR`/`~/Library/…`, named pipe on Windows with an owner-only DACL).
`xv server pair 1234`, `xv server status`, `xv server stop` talk to it. A second `xv server` on the same
account reports the running one instead of starting.

**XV-303 — As a server owner, I control who may connect and what they may do.**
Acceptance: `xv server devices` lists paired viewers with their permissions (view, control, audio,
clipboard read/write, file send/receive). `xv server allow ID control` / `deny ID clipboard` edits them;
`xv server revoke ID` removes the device and ends its session; `xv server kick` ends the current session
without revoking. When pairing, `--guest` (or answering `g` at the prompt) grants this connection only,
view-only, like Streetlight's pair-once guests. Server flags (`--view-only`, `--no-clipboard`,
`--no-audio`) cap what any device gets.

**XV-304 — As a viewer, I am protected from a server whose identity changed.**
Acceptance: A changed fingerprint for a saved host stops the connection with exit 4, shows the old and
new fingerprints, and explains `xv hosts forget NAME` to pair again. It is never accepted silently or by
a flag on the same command.

**XV-305 — As a user with ssh access to a machine, I can view it without a PIN.**
Acceptance: `xv ssh user@host` runs `ssh user@host xv server --once --print-pairing` (respecting
`~/.ssh/config`, `-e` for a custom ssh command like xs-rs). The remote prints its fingerprint and a
one-time pairing secret over the ssh channel; the viewer connects over UDP, pins that fingerprint and
pairs with the secret. When the viewer exits, the remote server exits. Documented limits: works when the
remote user's graphical session is reachable from ssh (Linux with `XDG_RUNTIME_DIR`/`WAYLAND_DISPLAY`
found, or a running agent); on macOS and Windows it uses an already-running agent (XV-1202) because
ssh sessions cannot capture the screen there. UDP must be reachable; ssh is used for trust only.

## E4 · Server backend interface

Status 2026-12-09: partly done. Backends implement Streetlight's `DesktopPlatform` directly
(`xv-server::platform::Kde`, `xv-server::fake::FakePlatform`), not a separate `ServerBackend` trait.
XV-403 is done (`held.rs` releases keys and buttons on stop). Open: the test-pattern backend, XV-404
`xv doctor` checks.

**XV-401 — As a backend author, I implement one trait per OS.**
Acceptance: `xv-server` defines `ServerBackend` on top of XV-101: `probe() -> Capabilities` (codecs,
displays, audio, input, clipboard), `start(display, format) -> Stream`, where a stream pushes encoded
access units (Annex-B H.264/HEVC or AV1 OBUs) with keyframe flag and capture timestamp, and handles
`force_keyframe`, `set_bitrate` and `stop`. Separate `AudioSource`, `InputSink` and `Clipboard` traits.
A fake backend (test pattern + logged input) runs on every OS for tests and for `xv server --test-pattern`.

**XV-402 — As a server, I advertise exactly what this machine can do.**
Acceptance: Codec list comes from encoders that actually opened at startup, not from what the OS
should support. Displays carry geometry, scale and position. Missing OS permissions are reported as
capabilities that are off, with the reason, and the server still offers what it can (for example
view-only when input permission is missing).

**XV-403 — As a server, I never leave input stuck.**
Acceptance: Every `InputSink` tracks pressed keys and buttons and releases them on session end,
permission change, display switch, backend error and process exit (including Ctrl+C). Tested with the
fake backend and on each OS (E13).

**XV-404 — As a user, `xv doctor` tells me what will and won't work on this machine.**
Acceptance: Reports OS, session type (Wayland/X11/compositor, macOS version, Windows build), capture
backend and whether a test capture succeeds, each encoder and decoder that opens, input injection
availability, audio devices, OS permission state (macOS Screen Recording and Accessibility, Linux
portal/uinput access, Windows session), and firewall hints. `--json` for bug reports.

## E5 · Linux server

Status 2026-12-09: XV-501 and XV-504 are done for KDE Plasma 6 (`xv-server/src/linux.rs`):
- KWin `zkde_screencast` mirrors the largest output with the cursor drawn in.
- VA-API H.264 encode, with bitrate and keyframe requests from the stream.
- Input goes through uinput, mapped to that output.
- Audio is PCM from Streetlight's `AudioCapture::start_pcm`.

Not started: XV-502, XV-503, XV-505, and `--display N`.

**XV-501 — As a KDE Plasma user, I can share my desktop with `xv server`.**
Acceptance: Uses Streetlight's KWin path via XV-103: mirror an existing output (`--display N`) or all
outputs, PipeWire DMA-BUF capture, VA-API encode, no per-session permission dialog. 1080p60 H.264
encode cost recorded against Streetlight's ~3.4 ms. Input through uinput or libei, mapped across
the desktop's bounding box like Streetlight's `AbsMap`.

**XV-502 — As a GNOME or wlroots user, I can share my desktop through the portals.**
Acceptance: XDG ScreenCast + RemoteDesktop portals via `ashpd` (Streetlight's `capture/portal.rs`),
with the portal's restore token saved so the permission dialog appears once, not every session.
Input through the portal's libei connection. Verified on GNOME and one wlroots compositor (Sway or
Labwc). The terminal explains that the first run shows a dialog on the server's screen.

**XV-503 — As a Linux user without VA-API, I can still share.**
Acceptance: If VA-API cannot open an encoder (NVIDIA, VMs), fall back to FFmpeg `h264_nvenc` where
available, then x264 (`libx264`, `preset=ultrafast`, `tune=zerolatency`) capped at a sane resolution and frame
rate. `xv doctor` and `xv server` say which encoder is in use. PipeWire SHM buffers
are accepted on this path.

**XV-504 — As a Linux user, the server's audio reaches the viewer.**
Acceptance: Default sink monitor through PipeWire, encoded by host-core as Opus. `--no-audio` and the
device's audio grant are honoured.

**XV-505 — As an X11 user, I can share my desktop (stretch for v1).**
Acceptance: XShm + XDamage capture, XTest input, XFixes cursor, software or VA-API encode from shared
memory. Scoped separately; v1 can ship with "X11 not supported" reported by `xv doctor`.

## E6 · macOS server

Status 2026-12-09: XV-601, XV-603 and XV-604 are written in `xv-server/src/macos.rs` (objc2, no
Swift), a port of Streetlight's Swift host:
- ScreenCaptureKit captures the main display as NV12 BT.709 with the cursor, plus system audio
  except xv's own.
- VideoToolbox does real-time H.264 with no reordering, converted from AVCC to Annex B (unit
  tested).
- The last picture is encoded again on a keyframe request or after 250 ms of a still screen.
- CGEvent input uses the evdev → macOS key table in `xv-keymap`.

XV-602, in part:
- `scripts/macos/make-app.sh` wraps xv in `xv.app` (`dev.xv.xv`, with a Local Network usage string)
  and signs it with the first Apple Development identity.
- Over SSH the login keychain is locked, so the script falls back to ad hoc signing, and grants
  then last only until the next rebuild. Run it from Terminal on the Mac for a stable signature.
- Processes started from SSH skip Local Network privacy but cannot get Screen Recording. Run the
  server as `open -W target/xv.app --args server`.

Not started: XV-605 (lock screen and user switching), multiple displays, HEVC.

**XV-601 — As a Mac user, I can share a display with `xv server`.**
Acceptance: ScreenCaptureKit (`SCStream`) captures the selected display at its native pixel size,
excluding nothing by default; VideoToolbox `VTCompressionSession` encodes H.264 (HEVC when the viewer
supports it) with real-time, no B-frames, and keyframes on request; output normalised to Annex-B with
parameter sets on keyframes, as Streetlight's Swift host does. Runs from Rust through `objc2` bindings
with no Swift.

**XV-602 — As a Mac user, I know which permissions xv needs and why.**
Acceptance: Screen Recording and Accessibility are requested separately. Missing Accessibility gives a
view-only server, not a failure. Because macOS attributes permissions to the responsible app, document
and test both cases: run from Terminal/iTerm (the terminal app gets the grant) and run as the launchd
agent (an `xv.app` bundle wrapper with a stable bundle ID). Without a paid Developer ID, `xv.app` is
signed with a self-signed code-signing certificate (`scripts/macos/make-signing-cert.sh` creates it
once per build machine) so its designated requirement, and the grants, survive rebuilds. Verify that a
rebuild keeps both grants on the Mac at 192.168.1.133. `xv doctor` shows the current state and opens the right System Settings pane with
`--fix`.

**XV-603 — As a viewer of a Mac, my keyboard and mouse work.**
Acceptance: `CGEventPost` with evdev → macOS virtual key code mapping (`xv-keymap`), absolute mouse
mapped to the shared display's global coordinates (Retina points vs pixels handled), scroll in
pixels, modifier state kept consistent. Verified with a real test window on the Mac at 192.168.1.133.

**XV-604 — As a viewer of a Mac, I hear its audio.**
Acceptance: ScreenCaptureKit audio capture (macOS 13+), excluding xv's own process; PCM handed to
host-core. Older macOS reports audio unavailable.

**XV-605 — As a Mac user, sharing stops when the desktop isn't mine.**
Acceptance: Screen lock, fast user switch, logout or loss of permission suspends or ends capture and
releases input; it resumes only with a new session that is allowed. No login-window capture.

## E7 · Windows server

**XV-701 — As a Windows user, I can share my desktop with `xv server`.**
Acceptance: DXGI Desktop Duplication per output (Windows.Graphics.Capture as fallback), GPU texture
handed to the encoder without a CPU copy where the encoder allows. Encoder order: FFmpeg
`h264_nvenc`/`h264_amf`/`h264_qsv` with D3D11 frames, then Media Foundation H.264, then software. Low
latency settings matching Streetlight's (no B-frames, infinite GOP, IDR on request). Handles mode
changes, `DXGI_ERROR_ACCESS_LOST`, and monitor hot-plug by restarting the stream with a keyframe.

**XV-702 — As a viewer of a Windows PC, my keyboard and mouse work.**
Acceptance: `SendInput` with evdev → scan code mapping (extended keys flagged), absolute mouse over the
virtual desktop (`MOUSEEVENTF_VIRTUALDESK`), wheel and horizontal wheel. Per-monitor DPI aware v2.
Documented limit: elevated windows and UAC prompts cannot be controlled from a non-elevated server.

**XV-703 — As a viewer of a Windows PC, I hear its audio.**
Acceptance: WASAPI loopback on the default render device, resampled to 48 kHz stereo float for
host-core. Follows default-device changes.

**XV-704 — As a Windows user, the server runs in my session and the firewall lets viewers in.**
Acceptance: `xv server` refuses to run in session 0 (a service or an ssh session) and explains why.
First run explains the firewall prompt; `xv server firewall add` creates inbound UDP rules for the
ports on private networks only (needs elevation, asks for it, never silent). Lock screen and user
switch end or suspend capture like XV-605.

## E8 · Viewer window

Status 2026-12-09: XV-801, XV-802 and XV-804 are done in `xv-viewer`:
- winit 0.30 window and wgpu 31.
- FFmpeg decode: VA-API with the picture copied back as NV12, or software I420 with slice threads.
  The Pi 5 has no H.264 hardware decoder and uses software.
- One BT.709 limited-range shader, fitted to the window with black bars.
- Ctrl+Alt+Shift: Q quit, F fullscreen, V view only, M mute, S connection overlay, T type the clipboard.
- `--stats-json FILE` writes client-core's stats every 5 s and on exit.
- Hidden flags: `--duration`, `--stats-every`, `--software-decode`, and `--headless` (used by the
  e2e tests).

Open: XV-803 (display switching) and XV-805 (zero copy). macOS and Windows are not built or
type-checked yet.

**XV-801 — As a viewer, I see the remote desktop in a resizable window.**
Acceptance: `winit` window titled `xv — NAME — display 1`. Video decoded by FFmpeg with the OS's
hardware decoder (VA-API, VideoToolbox, D3D11VA) and software fallback, NV12 uploaded to `wgpu` and
converted with the stream's colour space (BT.709 limited for SDR). Fit-to-window by default with
letterboxing, `--scale 1:1` with scrolling. Frames are shown on arrival with at most one queued; a
decode backlog drops to the newest keyframe-safe frame. Window close or Ctrl+Alt+Shift+Q ends the
session cleanly.

**XV-802 — As a viewer, I can go fullscreen and back.**
Acceptance: `--fullscreen` and Ctrl+Alt+Shift+F toggle borderless fullscreen on the current monitor.
The exit shortcut always works. HiDPI: the stream is shown pixel for pixel at 1:1 on Retina and
scaled Windows/Linux displays.

**XV-803 — As a viewer, I can choose and switch displays.**
Acceptance: `--display N`, `--display all`, and Ctrl+Alt+Shift+1–9/0 switch without reconnecting,
using Streetlight's display list and scoped input epochs so no input lands on stale geometry. If a
display disappears the viewer falls back to the primary and says so in the terminal.

**XV-804 — As a viewer, I can see how the stream is doing.**
Acceptance: `--stats` every N seconds prints fps, bitrate, RTT, capture →
received latency, decode time, lost/recovered frames from client-core `Stats`. `--stats-json FILE`
writes them for tests.

**XV-805 — As a viewer, video costs as little as possible (later in v1).**
Acceptance: Zero-copy presentation per OS where it pays off: DMA-BUF import into Vulkan on Linux,
`CVPixelBuffer` → `IOSurface` → Metal on macOS, D3D11 shared texture on Windows. Measured against
the upload path; kept only if it reduces latency or CPU measurably.

## E9 · Viewer input and audio

Status 2026-12-09: XV-901, XV-902, XV-904 and XV-906 are written:
- `xv-keymap` maps winit to evdev, with a table test.
- The mouse is mapped into the picture; scroll is 120 units a notch.
- Held keys and buttons are released on focus loss, view-only and exit.
- Opus + cpal audio with a bounded queue. A stream that fails (ALSA POLLERR) is rebuilt, falling
  back from a 10 ms buffer to the device default.

Input and audio are not yet checked across two machines (see M1). Open: XV-903 and XV-905.

**XV-901 — As a viewer, my keyboard types on the remote desktop.**
Acceptance: winit physical `KeyCode` → evdev code via `xv-keymap`, so the server's layout decides the
characters. Modifiers, function keys, numpad, media keys covered; a table test checks every mapped
code round-trips through each OS's server mapping. Verified with a US and one non-US layout on the
server.

**XV-902 — As a viewer, the mouse and scroll wheel work naturally.**
Acceptance: Absolute pointer normalised to the video rectangle (0..65535), ignoring letterbox areas;
buttons 1–5; high-resolution scroll (120 units per notch, pixel deltas from trackpads). The remote
cursor is drawn by the server into the video in v1; client-drawn cursor using Streetlight's cursor
channel is XV-905.

**XV-903 — As a viewer, I can send shortcuts my own OS would normally take.**
Acceptance: Ctrl+Alt+Shift+G grabs the keyboard so Alt+Tab, Win/Cmd, Cmd+Q etc. go to the server:
Windows low-level keyboard hook, macOS `CGEventTap` (needs Input Monitoring/Accessibility, explained),
Wayland keyboard-shortcuts-inhibit, X11 keyboard grab. Grab is released on focus loss and shown in the
title.

**XV-904 — As a viewer, input never leaks or sticks.**
Acceptance: No input is sent while the window is unfocused or in view-only mode. Losing focus,
switching display, toggling view-only or disconnecting releases every held key and button on the
server. Tested by holding a key while alt-tabbing away on each OS.

**XV-905 — As a viewer, the pointer feels local (later in v1).**
Acceptance: Use Streetlight's cursor shape stream and position datagrams to draw the cursor locally
with the correct hotspot and scale, hiding the server-rendered one.

**XV-906 — As a viewer, I hear the server.**
Acceptance: Opus decoded and played through `cpal` with a bounded queue (drop rather than grow
latency), packet loss concealment, Ctrl+Alt+Shift+M mute, `--no-audio` to not request audio at all.

## E10 · Clipboard and files

**XV-1001 — As a user, plain text copied on one side can be pasted on the other.**
Acceptance: Streetlight's text clipboard channel, both directions, when the device has the grant.
Server sides: Wayland data-control or portal clipboard, X11, `NSPasteboard`, Win32 clipboard; viewer
side via `arboard`. Unicode and multiline, size limit, no copy loops, the clipboard from before the
session is not sent automatically. `--no-clipboard` on either side turns it off.

**XV-1002 — As a viewer, I can send files to the server.**
Acceptance: `xv send HOST PATH...` uses Streetlight's
session file transfer within an active or new session. The server terminal (or `xv server files
approve ID DIR`) chooses the destination; existing files are not overwritten without `--rename`. Paths
that escape the destination and links are rejected. Progress on the sending terminal, cancel with
Ctrl+C, partial files cleaned up.

**XV-1003 — As a viewer, I can receive a file the server offers.**
Acceptance: `xv server files offer PATH` on the server; `xv recv HOST [DIR]` on the viewer fetches it.
Same safety rules as XV-1002.

## E11 · Reliability

**XV-1101 — As a viewer, a network blip doesn't end my session.**
Acceptance: After a timeout the viewer retries at 1, 2, 4, 8 s (Ctrl+C cancels), proves the same
pinned identity, and resumes view-only until the user presses a key in the focused window (matching
Streetlight's rule that reconnects never replay input). Explicit disconnect, kick or revoke does not
retry.

**XV-1102 — As a viewer on Wi-Fi, the picture recovers from loss.**
Acceptance: Inherit Streetlight FEC, keyframe-on-loss and adaptive bitrate. Verified with the client-core
impairment hooks at 2 % random loss and burst loss on one cross-OS pair; results recorded in
`docs/TESTING.md`.

**XV-1103 — As a server, an encoder or capture failure ends the session clearly.**
Acceptance: The viewer sees the reason (exit 10), the server logs it and keeps listening for the next
session. Mode changes and GPU resets restart the stream with a keyframe instead of failing when the
backend can recover.

## E12 · Packaging, install and release

**XV-1201 — As a user, I can download a binary for my OS.**
Acceptance: Tag-triggered GitHub release, modelled on xsyncv4's workflow: Linux x86-64 and arm64
(glibc, with FFmpeg and PipeWire as system dependencies listed), macOS universal (inside `xv.app` with an `xv` CLI symlink, signed with the self-signed
certificate but not notarised: downloads are quarantined, so the release notes give the
`xattr -dr com.apple.quarantine xv.app` step, and `xv install` copies over ssh, which sets no
quarantine flag), Windows x86-64 zip with the
FFmpeg DLLs. Each built and smoke-tested on its platform (`xv --version`, `xv doctor --json`, a
test-pattern loopback session) and published with `SHA256SUMS`.

**XV-1202 — As a server owner, xv starts sharing when I sign in, only if I asked.**
2026-12-24. The agent commands write a Linux user unit or a macOS LaunchAgent. The macOS arm64
unit test checked LaunchAgent generation and path validation. Real sign-in and Windows Task
Scheduler remain open.

Acceptance: `xv server agent install` writes a systemd user unit, a launchd LaunchAgent, or a Windows
Task Scheduler logon task running `xv server` in the user's session; `uninstall` and `status` as
expected. Never installed by default, never a system service.

**XV-1203 — As a user, I can install xv from my package manager (stretch).**
Acceptance: An AUR package (the dev machine is CachyOS), a Homebrew tap, and a winget or Scoop manifest,
each pointing at the release binaries and their checksums.

**XV-1204 — As a user, I can put xv on another machine I can ssh to.**
Acceptance: `xv install user@host` detects the remote OS and architecture over ssh, copies the matching
release (or the local build with `--local`) to `~/.local/bin/xv` (or the platform equivalent),
verifies it against `SHA256SUMS`, and prints the version, like xs-rs `--install`. On macOS it installs
`xv.app` and its symlink, so the remote's permissions attach to a signed bundle. Refuses to replace a
newer remote version without `--force`.

## E13 · Testing, security and docs

**XV-1301 — As a maintainer, every OS pair is tested the same way.**
Acceptance: A written checklist run for all nine server × viewer pairs: pair, reconnect, view at
1080p60, type in a test window, click and drag, scroll, audio, clipboard both ways, send a file, switch
display, lose focus with a key held, kill the viewer, kill the server. Lab machines: this CachyOS KDE
PC, the Mac at 192.168.1.133, a Windows machine, and one GNOME machine or VM. Results in
`docs/MATRIX.md` with OS versions, GPUs and encoders used. Tests drive a dedicated test window,
never a live working desktop, with isolated identities (`XV_CONFIG_DIR`).

**XV-1302 — As a maintainer, I can run an end-to-end session in one process.**
Acceptance: `cargo test` starts the fake backend server and a headless viewer sink on loopback and
checks pairing, a stream of frames, input delivery, release on disconnect and clean shutdown, on all
three OSes in CI.

**XV-1303 — As a user, I know what protects my session.**
Acceptance: `docs/security.md` in the style of xsyncv4's `docs/crypto.md`: what each layer uses
(mutual TLS with pinned self-signed certs, SPAKE2 PIN pairing, AES-128-GCM media, ssh for `xv ssh`
bootstrap), what it doesn't protect (a paired device is fully trusted within its grants; anyone on the
LAN can try to pair and is rate-limited), and that the server listens on all interfaces unless
`--bind` says otherwise.

**XV-1304 — As a Streetlight user, my existing clients can view an xv server.**
Acceptance: The Streetlight Mac app and iPad app pair with and view an `xv server` on Linux and macOS
when given `host:47810`; the Pi client views one with HEVC. `xv HOST:47800` views a `streetlight-host`. Recorded in `docs/MATRIX.md`.

---

## v2 and later

- **GUI (v2):** a launcher with discovered and saved hosts, a pairing dialog, a server tray/menu-bar item
  with sharing status and approve/deny prompts, a viewer toolbar (display picker, scaling, view-only,
  clipboard and file buttons), settings screens. The CLI and `xv-ctl` socket stay the backend for it.
- Connecting without a VPN: NAT traversal or a relay, possibly with iroh as xsyncv4's `xs-helper` does.
- Folder sync during a session using xs-rs.
- Multiple simultaneous viewers (one controller, others view-only), as in Streetlight DT-8xx.
- Virtual displays sized to the viewer on macOS and Windows (Streetlight already does this on KDE).
- Rich clipboard (images, files), drag and drop, session chat (Streetlight has a chat channel).
- Headless and login-screen sessions, Wayland compositors without portals, X11 if not done in v1.
- Game streaming, including gamepads, relative mouse and HDR, follows [backlog-xv.md](backlog-xv.md).

## Decisions log

| Date | Question | Decision |
|---|---|---|
| 2026-12-08 | Software H.264 encoder | x264 via FFmpeg; binaries that include it are GPL-2.0-or-later |
| 2026-12-08 | macOS signing | Free Apple ID only: self-signed code-signing certificate, no notarisation |
| 2026-12-08 | Ports | xv's own: UDP 47810/47811, `_xv._udp` |
| 2026-12-08 | Where Streetlight changes land | Streetlight `master`; the `codex/p0-security-recovery` work was committed and fast-forwarded into it (7aa422c). `ffmpeg-sys-next` bumped to 9.1.1 to build against the system FFmpeg 9.1 |
| 2026-12-11 | Is game streaming a project goal? | Yes. [The work and play backlog](backlog-xv.md) sets the order. The v1 interface stays CLI-only. |
| 2026-12-23 | How does xxv drive a session? | Each windowed viewer stays in its own xv process, controlled through the [versioned session pipe](docs/session-pipe.md). See [xxv's decision log](../../apps/xxv/plan.md#10-decisions) and the [G1 measurements](../../apps/xxv/spikes/session-process/RESULTS.md). |
