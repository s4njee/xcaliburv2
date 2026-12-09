<div align="center">

# xv

**A fast, private remote desktop you drive from the terminal.**

Share a desktop with `xv server`. View it from another machine with `xv HOST`.<br>
Hardware video both ways, peer to peer, no accounts, no cloud.

[![Status](https://img.shields.io/badge/status-early%20development-orange?style=flat-square)](plan.md)
[![Rust](https://img.shields.io/badge/rust-2024%20edition-b7410e?style=flat-square&logo=rust)](https://www.rust-lang.org)
[![Linux](https://img.shields.io/badge/Linux-server%20%2B%20viewer-2ea44f?style=flat-square&logo=linux&logoColor=white)](#platforms)
[![macOS](https://img.shields.io/badge/macOS-server%20%2B%20viewer-2ea44f?style=flat-square&logo=apple&logoColor=white)](#platforms)
[![Windows](https://img.shields.io/badge/Windows-planned-lightgrey?style=flat-square&logo=windows&logoColor=white)](#platforms)
[![Built on Streetlight](https://img.shields.io/badge/built%20on-Streetlight-6f42c1?style=flat-square)](https://github.com/s4njee/streetlight)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue?style=flat-square)](#license)

<img src="docs/media/demo.gif" alt="A terminal on a KDE Plasma desktop runs xv mbp; a window opens showing a MacBook's desktop live, where Chess and Calculator open" width="100%">

<sub>Unedited recording: a KDE Plasma machine runs <code>xv mbp</code> and views a MacBook Pro over Wi-Fi.
VA-API decodes the Mac's VideoToolbox stream: 1,348 frames, 0 decode errors.
<a href="docs/media/demo.mp4">Full-quality MP4</a>.</sub>

</div>

---

## Contents

- [Quick start](#quick-start)
- [Why xv](#why-xv)
- [How xv compares](#how-xv-compares)
- [How it works](#how-it-works)
- [Tech stack](#tech-stack)
- [Platforms](#platforms)
- [Measured performance](#measured-performance)
- [Build](#build)
- [Usage](#usage)
- [Security model](#security-model)
- [Roadmap](#roadmap)
- [License](#license)

## Quick start

On the machine you want to share:

```bash
xv server
```

On the machine you are sitting at:

```bash
xv list              # servers announcing themselves on this network
xv studio            # open a window on "studio"
```

The first time, the viewer shows a four-digit PIN. Type it on the server, or run `xv server pair 4821`
from another terminal there. From then on the two machines know each other's keys and connect
without asking.

If you can already SSH to the machine, skip the PIN, since SSH vouches for the server:

```bash
xv ssh me@studio
```

## Why xv

Most remote desktop tools make you pick two of these three: fast, private and cross-platform. xv aims
for all three, from a single binary you can script.

- **Game-streaming latency for everyday work.** The GPU captures and encodes the screen as H.264.
  It goes out over UDP with forward error correction, and the GPU on the other side decodes it.
  There is no TCP connection to stall when a packet is lost.
- **Peer to peer, with no account.** There is no ID broker, relay or sign-in. Viewer and server talk
  directly over your LAN or your VPN (WireGuard, Tailscale), and nothing about your sessions leaves
  your network.
- **Trust like SSH.** Each side has a key pair. You pair once with a PIN, then each side pins the
  other's certificate fingerprint. If a machine later shows a different key, the connection is
  refused and both fingerprints are shown.
- **Every desktop, both directions.** A Mac can view a Linux desktop and a Linux desktop can view a
  Mac, each using its native capture and video APIs. Windows is next.
- **Built for the terminal.** One command to share, one to view. Saved hosts, mDNS discovery,
  `--json` output, documented exit codes and shell completions make it easy to script.
- **Least privilege by default.** Each paired device has its own permissions: view, control, audio,
  clipboard, files. `xv server allow` and `deny` change them, and `--view-only` caps every viewer.

## How xv compares

What each tool supports by design. Where a tool can be set up in several ways, the table shows the
usual setup.

| | **xv** | VNC | RDP | RustDesk | Parsec | Sunshine + Moonlight | TeamViewer / AnyDesk |
|---|:-:|:-:|:-:|:-:|:-:|:-:|:-:|
| Open source | ✅ | ✅ | Clients and xrdp | ✅ | ❌ | ✅ | ❌ |
| Works with no third-party server | ✅ | ✅ | ✅ | Direct IP mode | ❌ | ✅ | ❌ |
| Hardware video encoding | ✅ | ❌ | Windows hosts | Optional | ✅ | ✅ | Proprietary |
| Linux host (Wayland) | ✅ KDE | Varies | Varies | ✅ | ❌ | ✅ | ✅ |
| macOS host | ✅ | Built in | ❌ | ✅ | ✅ | Limited | ✅ |
| Windows host | Planned | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| Driven from the terminal | ✅ | Viewer only | Viewer only | ❌ | ❌ | ❌ | ❌ |

In short:
- **VNC** sends changed pixels over TCP. It runs almost everywhere and is simple, but it isn't video,
  so motion costs a lot of bandwidth. Its security depends on the implementation.
- **RDP** is excellent between Windows machines. macOS has no RDP server, and Linux support depends
  on the desktop.
- **RustDesk** is the closest open source alternative. It's a GUI app built around ID and relay
  servers, while xv is a terminal tool that connects directly.
- **Parsec, Sunshine and Moonlight** set the bar for latency, and xv's transport takes the same
  approach. They are built for games and controllers. xv is built for desktops: pairing, per-device
  permissions, keyboards that work across operating systems, with clipboard and file transfer to
  come.
- **TeamViewer and AnyDesk** work anywhere, but every session goes through their brokers and needs
  their accounts.

**Where xv is behind today:**
- It is in early development.
- Windows is not supported yet.
- Clipboard and file transfer are not done.
- There is no NAT traversal or relay, so the viewer must be able to reach the server: on the same
  LAN, through a VPN, or through a forwarded port.

## How it works

```mermaid
flowchart LR
    subgraph S["xv server"]
        direction TB
        C["Capture<br/>KWin (KDE) · ScreenCaptureKit"] --> E["Encode<br/>VA-API · VideoToolbox"]
        A["System audio<br/>PipeWire · ScreenCaptureKit"] --> O["Opus"]
        E --> H["Streetlight host-core<br/>QUIC control · FEC media<br/>adaptive bitrate"]
        O --> H
        H --> I["Input<br/>uinput · CGEvent"]
    end
    subgraph V["xv viewer"]
        direction TB
        K["Streetlight client-core"] --> D["Decode<br/>FFmpeg + VA-API · VideoToolbox"]
        D --> R["Render<br/>wgpu: Vulkan · Metal"]
        K --> P["Opus → cpal"]
        W["winit window<br/>keyboard · mouse · scroll"] --> K
    end
    H <-->|"QUIC (TLS 1.3): pairing, control, input<br/>UDP (AES-128-GCM): video and audio with FEC"| K
```

- **Control** runs over QUIC with pinned certificates. It carries pairing, session setup,
  permissions, input and keyframe requests.
- **Media** has its own UDP port. Every packet is encrypted with AES-128-GCM under per-session keys
  and protected by forward error correction. A lost frame is rebuilt from parity when possible;
  otherwise the viewer requests a keyframe.
- **Bitrate** follows the network: host-core watches loss and delay and adjusts the encoder as it
  goes. A keyframe is sent only when needed, for a new viewer or after loss.
- **Input** travels as evdev key codes, which each server maps to its OS's own codes, so keyboards
  work between Mac and Linux. Held keys and buttons are released when the window loses focus.

## Tech stack

| Layer | Technology |
|---|---|
| Language | Rust (2024 edition), one binary per OS |
| Transport | [Streetlight](https://github.com/s4njee/streetlight): QUIC with [quinn](https://github.com/quinn-rs/quinn) and rustls; UDP media with FEC and AES-128-GCM ([ring](https://github.com/briansmith/ring)) |
| Discovery | mDNS / DNS-SD (`_xv._udp`) with [mdns-sd](https://github.com/keepsimple1/mdns-sd) |
| Linux capture | KWin screencast on KDE Plasma (Wayland) over [PipeWire](https://pipewire.org), with DMA-BUF buffers |
| macOS capture | ScreenCaptureKit for video and system audio, through [objc2](https://github.com/madsmtm/objc2) |
| Encode | VA-API (Linux), VideoToolbox (macOS); an x264 fallback is planned |
| Decode | FFmpeg `libavcodec` with VA-API or VideoToolbox, falling back to software |
| Render | [wgpu](https://wgpu.rs): Vulkan on Linux, Metal on macOS; YUV → RGB in a WGSL shader |
| Window and input | [winit](https://github.com/rust-windowing/winit); uinput on Linux, CGEvent on macOS |
| Audio | Opus, played with [cpal](https://github.com/RustAudio/cpal) |
| CLI | [clap](https://github.com/clap-rs/clap), with shell completions and a man page |

The workspace:

| Crate | Holds |
|---|---|
| [`crates/xv`](crates/xv) | The `xv` binary: command line, config, pairing, routes, exit codes |
| [`crates/xv-server`](crates/xv-server) | One capture, encode and input backend per OS, on Streetlight's host-core |
| [`crates/xv-viewer`](crates/xv-viewer) | Window, decode, render, input capture and audio out, on client-core |
| [`crates/xv-keymap`](crates/xv-keymap) | Key code tables between evdev, winit and macOS |
| [`crates/xv-ctl`](crates/xv-ctl) | The local control socket behind `xv server pair`, `devices` and `stop` |

## Platforms

| | Server (share) | Viewer |
|---|---|---|
| **Linux** | ✅ KDE Plasma 6 on Wayland: KWin capture, VA-API H.264, uinput input, PipeWire audio. GNOME and wlroots, through the XDG portals, are planned | ✅ Vulkan; VA-API or software decode |
| **macOS** | ✅ ScreenCaptureKit, VideoToolbox H.264, CGEvent input, system audio. Tested on macOS 26 (Apple silicon) | ✅ Metal; VideoToolbox decode |
| **Windows** | Planned | Planned |

Checked so far: KDE and macOS in both directions, with keyboard, mouse and audio, and KDE viewing
itself.

## Measured performance

These results are from the M1 and M2 test runs ([plan.md](plan.md)). Glass-to-glass latency isn't
measured yet; that work is in [backlog-performance.md](backlog-performance.md).

| Run | Result |
|---|---|
| KDE views itself over loopback, VA-API encode and decode | 1080p60: 2,410 frames in 40 s, 0 decode errors, 0 lost |
| Mac views KDE, VideoToolbox decode | 1080p60: 3,445 frames, 0 decode errors, 0 lost |
| KDE views the Mac over Wi-Fi | 1670×1080 from a 3456×2234 display, 20 ms round trip, 0 decode errors, 0 lost |
| Mac server, mostly still screen, keyframes only on request | 0.17 Mbit/s and 11 keyframes in 40 s |
| VA-API decode, including the copy back to system memory | 4.6–5.4 ms per frame |

## Build

You need current stable Rust, `pkg-config` and FFmpeg's development libraries. Cargo fetches the
pinned Streetlight commit itself.

<details>
<summary><b>Linux</b></summary>

```bash
# Arch
sudo pacman -S --needed rust clang pkgconf ffmpeg pipewire libva opus alsa-lib
# Debian / Ubuntu
sudo apt install clang pkg-config libavcodec-dev libavutil-dev libva-dev libpipewire-0.3-dev \
  libspa-0.2-dev libopus-dev libasound2-dev
```

To control a Linux desktop, the server needs `/dev/uinput`. Install Streetlight's
`60-streetlight-uinput.rules`, or add yourself to the `input` group. `xv doctor` checks this.
</details>

<details>
<summary><b>macOS</b></summary>

```bash
brew install ffmpeg opus pkg-config
export PKG_CONFIG_PATH=/opt/homebrew/lib/pkgconfig
```

macOS grants Screen Recording and Accessibility to an app, not to a bare binary, so the server runs
as `xv.app`:

```bash
cargo build --release
scripts/macos/make-app.sh target/release/xv
open target/xv.app --args server
```

Run `make-app.sh` from Terminal on the Mac so it can sign with your Apple Development certificate.
macOS ties the permissions to that signature, so they survive rebuilds. Ad hoc signing works too,
but then every rebuild asks for the permissions again.
</details>

```bash
cargo build --release
target/release/xv doctor     # what will and won't work on this machine
```

To work on xv and Streetlight together, see [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md).

## Usage

```text
xv HOST                   view and control HOST: an address, host:port, saved name or mDNS name
  --view-only             send no keyboard or mouse input
  --fullscreen            start fullscreen
  --display N|all         which of the server's displays to show
  --no-audio              do not request audio
  --via ADDR|IFACE        connect only through this address or local interface
  --audio-device NAME     play sound on this output device; `list` shows them
  --stats-json FILE       write stream statistics as JSON

xv server                 share this desktop until Ctrl+C
  --name NAME  --port N  --view-only  --no-audio  --no-advertise  --once
xv server pair 4821       approve the viewer showing 4821
xv server devices         paired viewers and what each may do
xv server allow|deny DEVICE view|control|audio|clipboard|files|all
xv server revoke|kick|status|stop

xv list [--json]          servers on this network
xv hosts [--json]         saved hosts; also rename, set-address, forget
xv ssh me@studio          view a machine you can ssh to, with no PIN
xv doctor [HOST]          check this machine, its permissions, and the network path to HOST
  --fix                   open System Settings at each missing macOS permission
  --no-stream  --json
xv completions zsh        shell completions (bash, zsh, fish, powershell)
```

Viewer shortcuts use **Ctrl+Alt+Shift** (Ctrl+Option+Shift on macOS), so they never collide with the
remote desktop's own shortcuts:

| Keys | Action |
|---|---|
| Ctrl+Alt+Shift+Q | Quit |
| Ctrl+Alt+Shift+F | Toggle fullscreen |
| Ctrl+Alt+Shift+V | Toggle view only |
| Ctrl+Alt+Shift+M | Mute |
| Ctrl+Alt+Shift+S | Print stream statistics |

<details>
<summary><b>Ports and exit codes</b></summary>

| Port | Use |
|---|---|
| UDP 47810 | QUIC: control, pairing, input |
| UDP 47811 | Encrypted video and audio |
| UDP 5353 | mDNS, `_xv._udp` |

These differ from Streetlight's ports (47800/47801), so `xv server` and `streetlight-host` can run on
one machine.

| Code | Meaning |
|---|---|
| 0 | Normal exit |
| 1 | Bad arguments or config, or a failure with no more specific code |
| 2 | The host could not be reached |
| 3 | Pairing refused, timed out, or wrong PIN |
| 4 | A saved host presented a different identity |
| 5 | The server or the OS denied something this session needed |
| 6 | No codec both ends can use |
| 7 | The connection was lost and reconnecting gave up |
| 10 | The server could not capture or encode |
</details>

## Security model

- **Identity:** each viewer and server creates its own key pair and self-signed certificate on
  first run and keeps them in the per-user config directory.
- **Pairing:** the server must approve a new viewer with the PIN that viewer shows, unless SSH vouches
  for it (`xv ssh`). After that, both sides pin each other's fingerprint, much like SSH's
  `known_hosts`.
- **Encryption:** control runs over QUIC with TLS 1.3. Media is encrypted with AES-128-GCM under keys
  negotiated for each session.
- **Permissions:** each device can do only what it was allowed. `xv server devices` lists the
  devices, and `revoke` forgets one and ends its session.
- **No third parties:** there are no accounts, telemetry, brokers or relays.

## Roadmap

| Milestone | | Status |
|---|---|---|
| M0 | Foundation: workspace, CI, Streetlight pinned | ✅ |
| M1 | Linux → Linux | Built and checked on one machine; the run on a second machine is open |
| M2 | Linux ⇄ macOS | ✅ Video, input and audio both ways |
| M3 | Windows server and viewer | Next |
| M4 | Daily use: clipboard, files, reconnect, multiple monitors, packages | Planned |
| M5 | v1: all nine OS pairs pass one checklist | Planned |

- [plan.md](plan.md): epics, user stories and acceptance checks for v1.
- [backlog.md](backlog.md): what comes after v1 to make xv a daily driver.
- [backlog-performance.md](backlog-performance.md): latency and performance tuning.

## License

xv's source is dual-licensed under [MIT](../LICENSE-MIT) or [Apache-2.0](../LICENSE-APACHE), at your
option, like Streetlight. Builds that link the x264 software encoder are distributed under
GPL-2.0-or-later.
