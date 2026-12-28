<div align="center">

# xv

**A fast, private remote desktop you drive from the terminal.**

Share a desktop with `xv server`. View it from another machine with `xv HOST`.<br>
Hardware video both ways, peer to peer, no accounts, no cloud.

[![Status](https://img.shields.io/badge/status-early%20development-orange?style=flat-square)](plan.md)
[![Rust](https://img.shields.io/badge/rust-2024%20edition-b7410e?style=flat-square&logo=rust)](https://www.rust-lang.org)
[![Linux](https://img.shields.io/badge/Linux-server%20%2B%20viewer-2ea44f?style=flat-square&logo=linux&logoColor=white)](#platforms)
[![macOS](https://img.shields.io/badge/macOS-server%20%2B%20viewer-2ea44f?style=flat-square&logo=apple&logoColor=white)](#platforms)
[![Windows](https://img.shields.io/badge/Windows-experimental-lightgrey?style=flat-square&logo=windows&logoColor=white)](#platforms)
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
- [A desktop app: GPUI or Qt 6](#a-desktop-app-gpui-or-qt-6)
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
- **Peer to peer, with no account.** Viewer and server talk directly on the LAN or a VPN by default.
  From outside, xv can use an iroh relay you run to establish a direct path or carry the session.
- **Trust like SSH.** Each side has a key pair. You pair once with a PIN, then each side pins the
  other's certificate fingerprint. If a machine later shows a different key, the connection is
  refused and both full certificate fingerprints are shown for out-of-band comparison. Normal
  displays use the suite's `xsh:7f3a-91c2` format. `xv server status --json` includes the full
  local public key as hexadecimal DER SubjectPublicKeyInfo alongside the certificate pin.
  Saved host and device listings include their pinned certificate fingerprints in JSON.
- **Every desktop, both directions.** A Mac can view a Linux desktop and a Linux desktop can view a
  Mac, each using its native capture and video APIs. The Windows host and viewer are experimental.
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
| Windows host | Experimental | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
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
  permissions, keyboards that work across operating systems, and clipboard sync.
- **TeamViewer and AnyDesk** work anywhere, but every session goes through their brokers and needs
  their accounts.

**Where xv is behind today:**
- It is in early development.
- Windows builds have been cross-checked. Live Windows testing is tracked in the [verification matrix](docs/MATRIX.md).
- Connecting from outside without a VPN requires [configuring a relay](#connect-from-outside-your-network).

## How it works

```mermaid
flowchart LR
    subgraph S["xv server"]
        direction TB
        C["Capture<br/>KWin (KDE) · ScreenCaptureKit"] --> E["Encode<br/>VA-API · VideoToolbox"]
        A["System audio<br/>PipeWire · WASAPI · ScreenCaptureKit"] --> O["Opus"]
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
| Encode | VA-API (Linux), VideoToolbox (macOS), FFmpeg with NVENC, AMF, Quick Sync or Media Foundation (Windows) |
| Decode | FFmpeg `libavcodec` with VA-API, VideoToolbox or D3D11VA, with software available for explicit codec choices |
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
| [`crates/xv-keymap`](crates/xv-keymap) | Key code tables for evdev, winit, macOS and Win32 scan codes |
| [`crates/xv-ctl`](crates/xv-ctl) | The local control socket behind `xv server pair`, `devices` and `stop` |

## Platforms

| | Server (share) | Viewer |
|---|---|---|
| **Linux** | ✅ KDE Plasma 6 on Wayland: KWin capture, VA-API H.264, HEVC and AV1 where supported, uinput input, PipeWire audio. GNOME and wlroots are planned | ✅ Vulkan; VA-API or software decode |
| **macOS** | ✅ ScreenCaptureKit, VideoToolbox H.264, CGEvent input, system audio. HEVC encode is implemented and awaiting a native check | ✅ Metal; VideoToolbox decode |
| **Windows** | Experimental. DXGI Desktop Duplication with Windows Graphics Capture fallback, hardware H.264, HEVC and AV1 where supported, SendInput and WASAPI loopback | Experimental. D3D11VA or software decode |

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
# Debian / Ubuntu (PipeWire 1.6 or newer: Ubuntu 26.04)
sudo apt install clang pkg-config libavcodec-dev libavformat-dev libavutil-dev libva-dev libpipewire-0.3-dev \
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

<details>
<summary><b>Windows</b></summary>

Install the Visual Studio C++ Build Tools with the Windows SDK and the Clang component, Rust,
CMake, and a shared development build of FFmpeg 9.1 with its DLLs. Point `FFMPEG_DIR` at the FFmpeg directory and add its
`bin` directory to `PATH`.

```powershell
$env:FFMPEG_DIR = 'C:\ffmpeg'
$env:PATH = "$env:FFMPEG_DIR\bin;$env:PATH"
cargo build --release -p xv
.\target\release\xv.exe doctor
.\target\release\xv.exe server
```

Run the server from a signed-in desktop. Choose private networks if Windows prompts for
firewall access. To add the inbound rules explicitly, run `xv server firewall add` and approve
the Windows elevation prompt. For a custom port use `xv server --port PORT firewall add`.

Windows probes NVENC, AMF, Quick Sync, and Media Foundation at startup. It chooses the working
hardware encoder with the lowest measured median encode latency. All Windows sessions use low-latency
tuning, including play mode. Run `xv doctor` to see the selected encoder or repeat the probe with the
server stopped. Use `xv server --encoder NAME` with `nvenc`, `amf`, `qsv`, `mf`, `mf-software`, or
`x264` to choose a specific backend. A forced backend must pass the probe.

Use `xv server --elevated` when viewers need to control administrator windows. Approve the Windows
prompt locally. While the server runs as administrator, viewers with the control grant can operate
elevated apps on the signed-in desktop. `xv doctor` identifies a higher-integrity foreground window
or reports the last window where the running server recorded a blocked input attempt.
</details>

```bash
cargo build --release
target/release/xv doctor     # what will and won't work on this machine
```

To work on xv and Streetlight together, see [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md).

## Usage

```text
xv HOST                   view and control HOST: an address, host:port, saved name or mDNS name
  --mode work|play        choose a stream profile
  --hdr                   request HDR10 playback, with SDR tone mapping when needed
  --tone-map              force SDR output for an HDR10 stream
  --vsync on|off|vrr      override presentation sync for this session
  --fps FPS               request a fixed stream frame rate
  --size WIDTHxHEIGHT     request a maximum size in pixels
  --resize-remote         request a virtual display sized to the viewer
  --view-only             send no keyboard or mouse input
  --fullscreen            start fullscreen
  --scaling fit|fill|actual   how the picture fits the window
  --display N|all         which of the server's displays to show
  --displays match        recreate the viewer's monitors on a KDE server
  --invited               use an invitation from `xv server invite`; asks for its PIN
  --no-audio              do not request audio
  --via ADDR|IFACE        connect only through this address or local interface
  --audio-device NAME     play sound on this output device; `list` shows them
  --stats-json FILE       write stream statistics as JSON
  --instant-replay        keep the last 30 seconds, for Ctrl+Alt+Shift+I to save

xv server                 share this desktop until Ctrl+C
  --name NAME  --port N  --view-only  --no-audio  --no-advertise  --once
xv server pair 4821       approve the viewer showing 4821
xv server devices         paired viewers and what each may do
xv server allow|deny DEVICE view|control|gamepad|audio|clipboard|files|open|apps|wake|curtain|microphone|all
xv server invite --for 1h  a one-time PIN for a guest, who may only watch; --cancel ends it
xv server start            start a detached server with the configured options
xv server revoke|kick|status|stop
xv server events --json    initial status and changed snapshots, one JSON line each
xv server pause --for 1h   disconnect viewers and pause sharing until the deadline
xv server resume          clear a pause early
xv server agent install|uninstall|status
xv server log [DEVICE]    who connected in the last 90 days and what they did; --json

xv cp FILE... HOST:PATH   copy into the host's shared folder (Downloads unless set)
xv ls HOST:PATH           list it; --json
xv get HOST:PATH [DIR]    copy from it
xv open HOST URL          open a web address in the host's browser
xv send HOST PATH...     offer files or folders for the host to approve
xv recv HOST [DIR]       receive the host's offer (defaults to Downloads)
xv server files status [--json]   show file offers and transfer IDs
xv server files approve ID DIR [--rename NAME]
xv server files cancel ID [--outgoing]
xv server files offer PATH

xv list [--json]          servers on this network
xv apps HOST [--json]     app IDs and names announced by a server
xv play HOST APP          launch an announced app by ID or name and connect
xv controller-events     local controller connections and button presses as JSON lines
xv shot HOST FILE.png     save a picture of the screen; --display N|all, --size WIDTHxHEIGHT
xv record HOST FILE.mp4   record screen and sound; --for 30s, or until Ctrl+C; .mkv works too
xv last [HOST]            how the last session went; --list shows every one on record, --json
xv note "TEXT"            write down what went wrong, with that report; `xv note` shows the notes
xv wake HOST              wake a saved host and wait for its pinned identity
xv hosts [--json]         saved hosts; also show, rename, set-address, forget
xv hosts show HOST        effective work profile and the source for each setting
xv hosts inspect HOST     paired host’s display list and occupancy; --json for scripting
xv ssh me@studio          view a machine you can ssh to, with no PIN
xv doctor [HOST]          check this machine, its permissions, and the network path to HOST
  --fix                   open System Settings at each missing macOS permission
  --no-stream  --json
xv completions zsh        shell completions (bash, zsh, fish, powershell)
xv --help-llm             a guide for language models
```

`xv hosts --json` and `xv server devices --json` report the saved certificate
fingerprint and short fingerprint. Pairing and trusted reconnects save the
peer's certificate. The JSON then includes its complete public key in `key`,
with `key_format` set to `spki-der-hex`.

`xv hosts inspect HOST --json` checks the pinned identity and asks for displays
and whether anyone is viewing. It creates no video stream. A field is `null`
when the host cannot answer it. `xv last --json` can include the grants checked
during the session. Failed and warning checks from `xv doctor --json` also carry
a `shareable` description that omits addresses and device-specific details.

`xv last` shows frame times, the worst stalls and their causes, the codec, bitrate and path of a
session. The last 20 sessions with each host are kept in the viewer's own folder. A running session
is updated every 10 seconds, so `xv note` can be used while something is wrong. Input latency needs
a test pattern on the server to measure, so it is not in the report; use `xv bench input`.

`xv shot` and `xv record` need only the `view` grant, and send no input. They open a session of their
own, so close another viewer of the same server first. A recording is the stream as it arrived, not
encoded again. If the stream changes size it goes on in a second file, and after a lost frame it
skips to the next keyframe. A file that is there already is never replaced.

`--mic`, or `mic = true` under `[viewer]` or a host, lets the server hear this computer's default
microphone, for calls on the remote desktop. The server has to allow it by name, with
`xv server allow DEVICE microphone`; `all` does not include it. It needs control, and goes off when
control or the grant goes. On a Linux server it is a PipeWire source and the default input while it is
on. Servers on macOS and Windows cannot take it yet. On a Mac, macOS asks once whether the terminal
may use the microphone.

Instant replay is off unless a session starts with `--instant-replay` or `instant_replay = true` is
set under `[viewer]` or a host. Ctrl+Alt+Shift+I then saves the last 30 to 40 seconds as an MP4 in
`replay_folder`, which is "xv" in your videos folder unless set. The clip is held in memory, about
100 MB at 20 Mbit/s, and nothing is written until you ask. `--kms` has no instant replay.

`xv HOST --save-last-frame` keeps a small PNG of the last displayed picture when the window closes.
It stays in xv's private viewer directory and is available through `xv hosts --json`.
`xv hosts forget HOST` removes the picture along with the saved identity. The flag is for paired,
windowed sessions.

The server's control commands can approve a request without putting its PIN in the command line.
Start a local server with `xv server start`, or run `xv server` in the terminal.
Use `xv server events --json` to watch the local control channel for changes.
`xv server pause --for 1h` ends the current sharing session and records a deadline
in the server directory. The running server resumes automatically. A server
restarted before the deadline stays paused. Use `xv server resume` to resume early.
`xv server agent install` schedules sharing at graphical sign-in on Linux
(systemd user unit) and macOS (LaunchAgent). `agent uninstall` removes the job,
and `agent status --json` reports whether it is installed. Starting or stopping
sharing immediately uses `server start` or `server stop`.

Use the pending fingerprint from `xv server status --json` with
`xv server pair --stdin --fingerprint FINGERPRINT` and send the PIN on stdin.
`xv server refuse --fingerprint FINGERPRINT` declines that request. Both commands check that the
named device is still waiting before acting.

An invited viewer uses a temporary identity and keeps no saved host or session record. Its
guest window closes when the invitation is withdrawn or expires.

`xv server log` lists each session's device, address, length, what the device was allowed to do,
what it did, and the files that went either way. It is kept for 90 days in the server's folder.

`config.toml` can name commands to run when a session starts and ends:

```toml
[server.hooks]               # on the computer being viewed
on_connect = "notify-send \"$XV_DEVICE connected\""
on_control = "playerctl pause"      # the viewer first used the keyboard or mouse
on_disconnect = "loginctl lock-session"

[viewer.hooks]               # on the computer viewing; [hosts.NAME.hooks] replaces it for one host
on_connect = "playerctl pause"
timeout = 5                  # seconds each may take, 10 unless set
```

Each is a line for `sh` (`cmd` on Windows). Its environment has `XV_HOOK`, `XV_HOST`, `XV_DEVICE`,
the other computer's `XV_FINGERPRINT` and `XV_ADDRESS`, and `XV_REASON` for a disconnect. The other
computer chooses its own name, so keep `"$XV_DEVICE"` in quotes and never pass it to `eval`. Hooks
run one at a time and never hold up the session. One that fails or runs too long is logged. A server
counts a viewer that drops out and comes back as two sessions; a viewer counts it as one. `xv kvm`,
`xv send` and `xv recv` run the server's hooks but not the viewer's.

Work requests 60 fps and starts with a 20 ms adaptive audio buffer. Play requests the
viewer's current display rate, falling back to 60 fps when it is unavailable. Play prefers
immediate presentation when the surface supports it and starts with a 10 ms audio buffer.
The server can negotiate a lower frame rate.

`--resize-remote` requests a virtual display with the viewer's initial window pixel
size and display scale. It requires a server that advertises virtual displays.

`xv desk --displays match` opens a fullscreen window on each viewer monitor. On a
KDE Wayland server with `kscreen-doctor`, it creates session-owned virtual monitors
with the viewer's sizes, scales and positions. The server removes them when the
session ends. The combined capture is limited to 8192 pixels per edge and by the
server's encoder.

`xv server --window "Editor"` shares one existing application window by title
or native ID. Connect to that server with the usual viewer command. Window
shares are view-only and use the selected window's image, so other
applications' notifications and desktop overlays stay out of the video.
Closing the window ends the share.

For a private session on a KDE Wayland host, find the viewer in
`xv server devices` and grant it access with `xv server allow DEVICE curtain`.
Then run `xv desk --curtain`. The server disables the local displays and streams
from a session-owned virtual display or its independent game capture. The local
keyboard and mouse are ignored unless the viewer also passes
`--curtain-local-input`. By default the server needs access to the seat's input
devices. Ending the stream or revoking the grant restores the local display
layout. Curtain mode is currently available on the KDE Wayland backend.

xv locks the host when a viewer ends a session reached from outside the host's
LAN. A kick or dropped connection leaves 30 seconds for a new stream to take
over before xv requests the lock. To apply the policy to every connection or
disable it, set `lock_on_leave` to `true` or `false` in the host's
`[server]` configuration. Omit the setting for the outside-LAN default. On
macOS, the server needs Accessibility permission to send the Lock Screen
shortcut.

A device with the `files` permission shares one folder with the server: its Downloads, or
`files_folder` in the server's `[server]` configuration. Drop files on the viewer window to
put them there, or use `xv cp`, `xv ls` and `xv get` from a script. Nobody at the server is
asked about each file, nothing outside the folder can be named, and nothing in it is
replaced: `xv cp` refuses a name that is taken, and a dropped file gets a number. A device
that had `files` before this existed needs `xv server allow DEVICE files` once more. Dropping
files does not work in a Wayland window.

`xv open HOST URL` needs its own permission, `xv server allow DEVICE open`. Only `http` and
`https` addresses open, and the server's terminal and `xv server log` show each one.

`xv server invite --for 1h` prints a PIN for someone you are helping. They run
`xv HOST --invited` and type it. The first computer to use the PIN can watch, and come back,
until the time is up. It is never saved as a device and cannot control anything. The PIN has
four digits, so an invitation takes no more than three attempts.

File commands and `xv open` open a new desktop session without a viewer window. Close an existing
viewer session first to free the server. Grant a paired
viewer access with `xv server allow DEVICE files`. For an upload, run
`xv send HOST PATH` on the viewer, then use `xv server files status` and
`xv server files approve ID DIR` on the host. Add `--rename NAME` to save under
a different name if the destination already exists. To download, run
`xv recv HOST [DIR]` on the viewer and `xv server files offer PATH` on the host.
Press Ctrl+C in the viewer terminal to cancel a transfer. The local host can also cancel
or refuse an offer by ID with `xv server files cancel`. Add `--outgoing` for a file
the host offered to the viewer.

xxv sends through its existing session window. Use its Send files action or
Ctrl+Alt+Shift+D. With no window open, xxv asks `xv send --json` to report structured
progress after checking if the host is free. See the [session pipe](docs/session-pipe.md)
for the command and event fields.

On a windowed macOS-to-macOS session, the experimental drag-out path lets you
drag a single remote Finder item onto a local destination that accepts file
promises. The server administrator grants it with `xv server allow DEVICE file-send`.
The viewer prints progress for transfers of at least 8 MiB.

`xv play` defaults to the play profile. The server controls what it can launch and
whether a launched app stops when the session ends.
Catalog clients can add `--paired-only` to avoid pairing prompts and
`--artwork-dir DIR` with `--json` to store covers supplied by the host. Each
saved cover is named in the JSON's `artwork_file` field. `xv play --session-pipe`
opens the standard session protocol in play mode. `xv controller-events`
uses the play profile's local menu chord and reports button presses as JSON strings.


On Linux and Windows, grant discovery and launch of installed Steam games with
`xv server allow DEVICE apps`. `xv apps HOST --json` includes each game's ID,
name, Steam launch URI, and artwork URL. `xv play HOST APP` launches the
selected app and connects to the host.

On Linux, games use a headless gamescope display at the requested size and
refresh rate with 8-bit SDR capture. Native games can use Streetlight's
`apps` entries with `"compositor": "gamescope"` in
`~/.config/streetlight/settings.json`. For a Steam game, close Steam on the
host or set the game's Steam launch options to `xv steam-run %command%` before
streaming. Use the absolute path to `xv` if Steam cannot find it on `PATH`.
`xv server status` shows whether the host or Steam started gamescope.

On Raspberry Pi 5, run `xv play HOST APP --kms` from the active Linux console
to present the stream directly on the TV. This path uses Raspberry Pi's V4L2
Request FFmpeg decoder and a connected DRM/KMS display. It requests the display's
size and up to 60 Hz by default. For a compatible desktop host, use
`xv HOST --kms --resize-remote` to request a virtual display at the TV's size.
`XV_KMS_CARD=/dev/dri/cardN` selects a specific display card.

`--stats-every 5 --stats-json FILE` records decode and KMS presentation
statistics for a soak. The controller menu's Disconnect action and Ctrl+C both
end the console session and restore the previous KMS state.

Run bare `xv` in a terminal to pick a saved or discovered host. The picker
also shows games saved by `xv apps HOST` or a previous play session. Use the
D-pad to move, A to open a selection, and B to leave the launcher. The keyboard
equivalents are the arrow keys, Enter, and Escape. To make the host row
launch a specific game, set `launch_app` to its name or ID in that host's
`[hosts.NAME]` profile.

A remembered pairing saves the host's Wake-on-LAN address. If the saved
server does not answer, opening it or one of its games sends a wake packet on
the matching IPv4 network and waits up to 30 seconds for its pinned identity.
xv can send from the viewer's local link or through an authorized server on
the host's LAN. The target needs Wake-on-LAN enabled in its firmware and NIC
settings, and `xv server` needs to start once the target wakes.

Work and Play choose a shared hardware profile in the order AV1, HEVC, then H.264.
`xv doctor` lists the local hardware profiles and their bit depths. The default is 8-bit SDR.
Use `--bit-depth 10`, or set `bit_depth = 10` in `[modes.work]`, to request 10-bit SDR from a
server with a compatible encoder and capture source. Use `--codec h264`, `--codec hevc`, or
`--codec av1` to request a specific codec and allow software where available. Use an explicit
codec with older servers that lack hardware profile exchange. On macOS, select `--codec hevc` explicitly
to use HEVC. Set `codec = "h264-444"` in a viewer profile, or pass `--codec h264-444`,
for sharper colored text on KDE hosts with libx264.

On a server with HDR capture and a 10-bit hardware encoder, add `[server.hdr_metadata]`
to `config.toml` to enable HDR10 requests. Set `primaries` to the red, green, and blue
CIE xy pairs and `white_point` to the white CIE xy pair. Use units of 1/50000 for
coordinates and 1/10000 cd/m² for `min_luminance` and `max_luminance`. Set `max_cll`
and `max_fall` in cd/m². These values describe the content's mastering and light levels.
On Windows, turn on Windows HDR for the display you want to share. `xv doctor` reports
whether HDR is active for each display. Windows Graphics Capture uses FP16 scRGB and xv
encodes it as HEVC Main 10. On KDE, the server needs a 10-bit BT.2020/PQ screencast source.
KWin 6.8.3's screencast source does not offer 10-bit RGB. Use `xv HOST --hdr` to request
HDR10. The viewer uses a PQ surface on Metal and on Wayland with Vulkan, or a PQ or scRGB
swapchain through DX12 on Windows. On an SDR surface it maps HDR to 100 cd/m² SDR with
BT.2390. `xv HOST --hdr --tone-map` selects that output explicitly. With neither flag, xv
requests SDR from the server. To check HDR10 transport by counting received frames, use
`xv HOST --hdr --headless --codec hevc --duration 5`.

`--vsync on` selects FIFO presentation. `--vsync off` prefers Immediate and falls back
to Mailbox or FIFO. `--vsync vrr` uses FIFO for displays and compositors configured for
adaptive sync. The sync override applies across work and play switches.

xv streams 5.1 or 7.1 Opus multistream when the PipeWire or WASAPI host output uses
that layout. Use `--audio-device NAME` to choose the viewer's output device. The viewer
plays surround on a matching speaker layout and downmixes to stereo when it cannot
verify a match. On Linux, `pw-dump` lets xv check the physical sink behind the PipeWire
ALSA bridge. macOS servers capture in stereo.

Override individual settings in `[modes.work]` or `[modes.play]` in `config.toml`.
The host's settings take priority, followed by the named mode, `[viewer]`, then built-in
defaults. Run `xv hosts show HOST --mode play` to see the resolved play profile.

Use `xv config show` for the base viewer settings, local sharing settings and
shortcut bindings as JSON. Mode profiles and machine overrides take precedence
over the base viewer settings. Add
`--host NAME` before `show`, `set`, or `reset` to work with a saved machine's
viewer settings. For example, `xv config --host freya set fps 90` overrides one
field, and `xv config --host freya reset fps` restores inheritance. Set takes a
TOML value, so pass strings with literal quotes, as in
`xv config set scaling '"fill"'`. Changes preserve comments and apply to new
sessions or the next server start. `xv config path` prints the JSON-encoded
path to the active config file.

On a Mac that controls a Linux host, `keymap = "mac-to-linux"` swaps Command
and Control on both sides of the keyboard. Put it under the host's section to
apply it only there.

```toml
[hosts.freya]
keymap = "mac-to-linux"
```

An inline table such as `keymap = { CapsLock = "Escape" }` maps individual
physical keys. Keyboard capture ends when the viewer loses focus. macOS requires
Accessibility access for the viewer or its terminal to capture system shortcuts.

On KDE Wayland and macOS, xv syncs plain text, PNG and HTML once the host gives the
paired viewer the clipboard grant. Run `xv server allow DEVICE clipboard` on the host
and reconnect the viewer. Text is limited to 64 KiB, HTML to 256 KiB plus optional
plain text, and PNG to 4 MiB and 8 megapixels. Both sides start with their current
clipboard as a baseline. By default, returning to a viewer after switching away
also starts a fresh baseline.

Set `clipboard = false` under a host in `config.toml`, or pass `--no-clipboard` to
the viewer or server. Set `clipboard_background = true` under a host to sync
while its viewer is unfocused.

### Use a second desktop as a software KVM

Pair the two computers first and grant the controlling computer `control` on the target
with `xv server allow DEVICE control`. From the Linux computer on the left, run
`xv kvm mac --right-of freya`, where `mac` is the saved target and `freya` is the local
computer name. On Wayland, allow keyboard and pointer capture in the desktop prompt.
X11 uses XInput 2.1 and XFixes. The receiving desktop can run xv on KDE Linux, macOS,
or Windows. On macOS, the server needs Accessibility permission.

Push past the right edge to use the target's own display with the local keyboard and
pointer. Press **Ctrl+Alt+Shift+Esc** to return, or **Ctrl+C** in the launching terminal
to quit. The paired connection carries input without a video or audio stream. On KDE
Wayland, a `clipboard` grant enables clipboard handoff in either permitted direction.
Use `--no-clipboard` or the target's `clipboard = false` setting to disable handoff.

Viewer shortcuts use **Ctrl+Alt+Shift** (Ctrl+Option+Shift on macOS), so they never collide with the
remote desktop's own shortcuts:

| Keys | Action |
|---|---|
| Ctrl+Alt+Shift+Q | Quit |
| Ctrl+Alt+Shift+O | Open the session menu |
| Ctrl+Alt+Shift+F | Toggle fullscreen |
| Ctrl+Alt+Shift+V | Toggle view only |
| Ctrl+Alt+Shift+M | Mute |
| Ctrl+Alt+Shift+K | Turn the microphone off or on, with `--mic` |
| Ctrl+Alt+Shift+1 to 9, 0 | Show that display of the server, or all of them |
| Ctrl+Alt+Shift+Z | Fit the picture to the window, fill the window with it, or show it pixel for pixel |
| Ctrl+Alt+Shift+U | Play sound on the next output device |
| Ctrl+Alt+Shift+S | Show the connection's numbers and a graph of the last 5 seconds of frames |
| Ctrl+Alt+Shift+I | Save the last 30 seconds, with `--instant-replay` |
| Ctrl+Alt+Shift+T | Type the clipboard's text on the server, for prompts that take no paste |
| Ctrl+Alt+Shift+P | Switch the viewer's presentation and audio buffer between work and play |
| Ctrl+Alt+Shift+G | Grab keyboard shortcuts or release the active grabs |
| Ctrl+Alt+Shift+R | Toggle pointer capture independently |

In play mode and in fullscreen, the pointer locks when a game hides its cursor and is free again when
a menu shows it. Ctrl+Alt+Shift+R or a held Escape still decides until the game's next change. The
server must be Linux with KDE Plasma. With any other server, and for games in gamescope, play mode
locks the pointer from the start. In these sessions the viewer draws the server's pointer itself, so
instant replays do not show it, and `xv shot`, `xv record` and `--kms` cannot join a session that is
already played this way.

A red square in the corner means that frames stalled or were lost in the last 3 seconds. In the graph,
each green bar is one frame and its height is how long the frame took. A full-height bar is a stall:
red for packets lost on the network, yellow for waiting for a keyframe, orange for decoding and purple
for drawing.

Typing the clipboard sends about 200 characters a second, up to 10,000. More than 200 characters or
more than one line needs a second press. Any key stops it. A server older than this feature takes only
what a US keyboard can type.

Play captures the pointer while the viewer has focus and control permission. Hold Escape
for one second to release it.

Play forwards physical key positions. On a French AZERTY keyboard, ZQSD reaches the
positions that many games bind to WASD. The server's keyboard layout still controls text.

Play reads controllers through the local SDL3 library. On Linux and Windows servers, grant
the viewer `control` and `gamepad` with `xv server allow DEVICE control gamepad`.

In the window or on the KMS console, hold Guide, press Start, and keep both
buttons down for half a second to open the session menu. Use the D-pad to
move, A to select, and B to resume. The window also
accepts the arrow keys, Enter, and Escape while the menu is open. In the window the
menu holds the actions above with their shortcuts. On the KMS console it has Resume
and Disconnect.

Change the letter in a windowed session's Ctrl+Alt+Shift shortcut in
`[shortcuts]`, for example `menu = "X"`. Each action needs a unique letter
from A to Z, including actions with their default letter. The new keys apply
when a session starts. Escape, display numbers, and session cycling keep their
existing bindings.

These keys set how a session starts, under `[viewer]` or a host: `mode`, `display`,
`scaling` ("fit", "fill" or "actual"), `audio_device`, `audio`, `mic`, `view_only`,
`fullscreen` and `instant_replay`.

Set the shortcut in `config.toml`. The first button is reserved for the menu.
You can set these keys in `[viewer]`, the launch mode, or a host profile.

```toml
[viewer]
menu_buttons = ["guide", "start"]
menu_hold_ms = 500
```

Button names are `a`, `b`, `x`, `y`, `lb`, `rb`, `back`, `start`,
`guide`, `ls`, `rs`, `up`, `down`, `left`, and `right`. Choose two
different buttons and a positive hold time in milliseconds.

On Windows, `xv doctor` checks whether ViGEmBus is available. Run
`xv server --install-gamepad-driver` in a desktop terminal to install the signed ViGEmBus
release after confirmation, then start or restart the server. Remote pads appear as Xbox 360
controllers. [ViGEmBus release](https://github.com/nefarius/ViGEmBus/releases/tag/v1.22.0)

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
| 11 | Another device is viewing the host |
</details>

## Connect from outside your network

Run `iroh-relay` on a machine both endpoints can reach. Use a TLS certificate
trusted by both endpoints, and enable QUIC address discovery on UDP 7842 so that peers can learn their
public addresses and try a direct path. xv uses only the relay URL you
configure. [iroh-relay deployment instructions](https://github.com/n0-computer/iroh/blob/v1.4.2/iroh-relay/README.md)

On the desktop you want to reach, add this section to xv's `config.toml`
and start `xv server`.

```toml
[server.remote]
relay = "https://relay.example.net"
```

Copy the public iroh endpoint from the server's startup output. On the viewer,
add a section under the name you want to type. For an already paired desktop,
use the name listed by `xv hosts`.

```toml
[hosts.freya.remote]
endpoint = "PASTE_THE_IROH_ENDPOINT_HERE"
relay = "https://relay.example.net"
```

Run `xv freya`. xv tries the saved native routes first. Over iroh, the relay
introduces the peers and iroh tries to establish a direct UDP path. The
connect line shows the selected path. xv uses the relay if a direct path
cannot be established and reports later path changes. Pairing, certificate
pinning, and device grants also apply over iroh.

Off-LAN video starts with a ceiling of 6 Mbit/s or the profile's lower bitrate.
Automatic codec selection continues to prefer shared hardware AV1. If congestion
persists after the bitrate has come down, Work can use 30 fps. Play asks before
lowering the requested rate below 60 fps. Choose **Keep FPS** or **Use 30 FPS**
with the keyboard or controller. A headless Play session keeps its frame rate
when approval is unavailable. When the link clears, xv restores the original
frame rate and raises the bitrate toward the requested ceiling within the host's
limits.

For a directly reachable iroh endpoint, set `port` in `[server.remote]` and
set `addresses = ["203.0.113.10:PORT"]` in the viewer's remote section,
using the real address and numeric port. Both sections can omit `relay`
when that address is reachable.

### Wake a sleeping host from outside

Pair the viewer with the target while it is awake, and pair with an xv server
that stays awake on the target's IPv4 LAN. Configure reachability from the viewer
to both servers, for example with an iroh profile for each. On the awake server,
use `xv server devices` to find the viewer's device ID, then grant access with
`xv server allow DEVICE wake`. The wake grant is off by default.

Run `xv apollo` to wake Apollo and open the stream, or `xv wake apollo` to wake
it and wait for it to answer with its saved identity. xv tries available paired
servers until one can send the packet on Apollo's LAN. To withdraw access, run
`xv server deny DEVICE wake` on the awake server.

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
- **No third parties by default:** there are no accounts, telemetry or public
  rendezvous services. An explicitly configured relay carries encrypted packets.

## Roadmap

| Milestone | | Status |
|---|---|---|
| M0 | Foundation: workspace, CI, Streetlight pinned | ✅ |
| M1 | Linux → Linux | Built and checked on one machine; the run on a second machine is open |
| M2 | Linux ⇄ macOS | ✅ Video, input and audio both ways |
| M3 | Windows server and viewer | Cross-checked. Live Windows runs are pending |
| M4 | Daily use: clipboard, files, reconnect, multiple monitors, packages | Planned |
| M5 | v1: all nine OS pairs pass one checklist | Planned |

- [plan.md](plan.md): epics, user stories and acceptance checks for v1.
- [backlog.md](backlog.md): what comes after v1 to make xv a daily driver.
- [backlog-performance.md](backlog-performance.md): latency and performance tuning.
- [backlog-xv.md](backlog-xv.md): the epics that make xv the one tool for work and for games.

## A desktop app: GPUI or Qt 6

xv will get a desktop app: a home for your machines, pairing, sharing and a session window with
its controls ([../../backlog-xv.md](../../backlog-xv.md)). It is meant to look like the suite's other
desktop apps, so the first choice was **GPUI**, the toolkit
[xxplorer](../../xxplorer) and xxtract are built on, with the shared
[Blackbird](../../crates/gui/blackbird) widgets and themes.

**GPUI was considered, and set aside for the session window, because it cannot show the video.**
Checked on 2026-12-15 against the suite's GPUI (`gpui-pre` 0.3.5) and the newer 0.3.14 and 0.3.15:

- Its only video element, `surface()`, takes a macOS `CVPixelBuffer`. On Linux its wgpu renderer
  skips video surfaces ("macOS-only for video playback"), and Windows was not checked.
- It uses wgpu 29, while xv's viewer uses wgpu 31, so frames cannot pass between them directly.
- It has no pointer lock, no way to send the desktop's shortcuts (Alt+Tab, Super) to the window,
  and reports the character of a key rather than its physical code.
- The way around it without patching GPUI, drawing each frame as an image, copies every frame
  through main memory twice: fine at 1080p, not at 4K or 120 Hz.

**So Qt 6 was researched instead.** Qt Quick lets an app draw its own GPU textures inside the
scene (`QQuickRhiItem`), so QML chrome can sit around and over the video in one window. A spike,
[spikes/qt6-video](spikes/qt6-video/RESULTS.md), built the session window in xxplorer's Dark
theme and measured it on KDE Wayland:

![The Qt 6 spike: the session window in xxplorer's Dark theme, with the stats panel over the
video](spikes/qt6-video/screenshot-dark.png)

- **Video in the window:** 1080p60 and 4K60 played with 2 to 8 frames dropped in 15 s. Qt's own
  work was 0.07 ms a frame on the zero-copy path.
- **Zero-copy from the decoder:** VA-API frames stay on the GPU and Qt draws them directly. At
  4K this halved the decode time (6.2 ms against 11.4 ms) compared with copying each frame to
  main memory, as `xv-viewer` does today.
- **Input:** KWin confirmed the pointer lock and the shortcut capture. All relative motion
  arrived, Alt+Tab and Super reached the window, and keys came with their evdev codes. Qt has
  none of this built in, but exposes enough of its Wayland connection to add it without a patch.
- **On the 144 Hz monitor:** the window kept 144 Hz (7.0 ms between frames at the median) and
  the zero-copy path decoded every frame at 1440p144 and 4K60, under heavy load from encodes.
  The copy path fell behind: 86% of 1440p144 frames and 80% of 4K60 frames were ready in time.

- **Zero-copy on Vulkan** (2026-12-21) shows exactly the same pixels as the copy path, and is as
  fast as zero-copy on OpenGL: a 4K frame is ready in 5.6 ms against 11 ms with the copy. An
  earlier note here that OpenGL added about 8 ms was wrong. It came from single runs whose timing
  depended on where they started in the screen's refresh cycle.

Not tried yet: Vulkan zero-copy on the 144 Hz monitor, macOS, Windows, and how the Rust session
code would sit under a Qt app. Qt also means C++ or QML beside Rust, and Blackbird's widgets
written again in QML; only its colours and fonts carry over.

## License

xv's source is dual-licensed under [MIT](../../LICENSE-MIT) or [Apache-2.0](../../LICENSE-APACHE), at your
option, like Streetlight. Builds that link the x264 software encoder are distributed under
GPL-2.0-or-later.
