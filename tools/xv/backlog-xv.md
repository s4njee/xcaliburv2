# xv backlog: the one remote desktop, for work and for play

[plan.md](plan.md) makes every OS pair work. [backlog.md](backlog.md) removes the friction of
daily use, and [backlog-performance.md](backlog-performance.md) makes the stream fast. This
backlog is the roadmap above all three: the epics that turn xv into the only remote desktop and
game-streaming tool on every machine in the house, used all day for work and all evening for
games.

**Two kinds of day:**

- **The work day.** Eight hours across freya (KDE, Radeon RX 9070 XT), the MacBook Pro, apollo
  and the Windows machine. That means code, browsers, calls and files, often several machines at
  once. Text is as sharp as local and the keyboard behaves like a local one. Copy, paste and
  drag work between machines. Nothing needs a second attempt, and no other remote desktop tool is
  installed.
- **The game night.** A demanding game on freya or the Windows machine, played from the MacBook
  at a desk, from the Pi 5 on the TV, or from a handheld. The mouse aims like a local mouse. A
  controller works with rumble. The stream runs at the viewer's refresh rate, in HDR where the
  screen can show it. Parsec, Moonlight and Steam Link are not needed.

**How to read it:**

- **Groups.** **Core** epics serve both days. **Work** epics are about productivity, and **Play**
  epics are about games.
- **IDs.** An epic has an ID (`C3`, `W2`, `P5`) and a goal. Each story has an ID (`P5.2`), a user
  story, sometimes a why, and the condition for done.
- **References.** Stories already written in plan.md (`XV-NNN`), backlog.md (`BL-NNN`) or
  backlog-performance.md (`PF-NNN`) are referenced, not repeated. An epic says which of them it
  gathers.
- **Streetlight first.** xv speaks Streetlight's protocol unchanged (plan.md, "Decisions").
  Anything that needs a protocol change (rumble, motion, HDR metadata, cursor visibility) lands
  in Streetlight first, then xv uses it. Those stories say "(Streetlight)".
- **Not before v1.** v1 is CLI only. Stories that need menus, a launcher or a tray are marked
  "(after v1)" and follow plan.md's v2 GUI.

**A decision this backlog changes.** plan.md's "v2 and later" says gamepads, relative mouse and HDR
are "not needed for remote desktop". This backlog makes play a goal of its own. If it is accepted,
add a row to plan.md's decisions log saying so.

---

## Where things stand (2026-12-11)

| Piece | In xv today | In Streetlight, ready to use | Missing everywhere |
|---|---|---|---|
| Video | H.264 via VA-API and VideoToolbox, 1080p60 checked | HEVC to the Pi 5 and iPad, 4K60 soak on the Pi, virtual outputs sized to the client on KDE | AV1, 4:4:4, 120 Hz checked end to end, Windows |
| Mouse | Absolute pointer, server-drawn cursor | Relative `MouseMove { dx, dy }` in the protocol, a cursor shape stream | Pointer lock in the viewer, cursor-visibility signal |
| Gamepads | None | `Gamepad(GamepadState)`: one Xbox layout, uinput pads on Linux | Rumble, motion, touchpad, DualSense, Windows and Mac viewers |
| HDR | None | A KWin HDR path (`hdr.rs`); gamescope streams are 8-bit only | Any HDR viewer in xv, Windows HDR |
| Games | None | An app list with launch and stop policies (docs/APPS.md), headless gamescope capture (docs/GAMESCOPE.md) | Any of it reachable from `xv` |
| Audio | Stereo Opus, adaptive playout (BL-110) | Same | Surround, microphone (BL-215), a low-latency game mode |
| Platforms | Linux (KDE) and macOS, both roles | Pi 5, iPad, Android and Mac viewers | Windows in xv (plan.md M3) |

---

## The bar

Measured on the home machines; each release must not make any of them worse. backlog.md's
"Measuring daily driver" and backlog-performance.md's targets still apply. These add to them.

| Measure | Work day | Game night |
|---|---|---|
| Enter to first picture, known host, LAN | under 2 s | under 2 s, game already on screen |
| Input to visible change, wired LAN | under 30 ms at 60 fps | under 20 ms p50 and 30 ms p95 at 120 fps |
| Input to visible change, good Wi-Fi | under 50 ms | under 35 ms p50 |
| Longest gap between frames during motion | under 50 ms | under 2 frame times, wired |
| Text sharpness | no colour fringing on syntax-highlighted code (BL-203) | n/a |
| Mouse | absolute, local cursor (XV-905) | relative, 1:1, no acceleration added, 1000 Hz mice keep their resolution |
| Controller | n/a | under 2 ms added on the server; rumble arrives within one frame |
| Picture | the viewer's native pixels and scale | the viewer's refresh rate; HDR when both ends can |
| Hours without a reconnect or a restart | a full day | a 4-hour session |
| Other remote tools installed | none | none |

---

## Core: both days

### C1 · Work and play modes

xv has two sets of defaults, and the right one is used without being asked. Work favours sharp
text, an absolute pointer and low bandwidth on a still screen. Play favours latency, frame rate,
relative input and controllers. Builds on BL-202 (per-host profiles).

**C1.1 · Two named modes.**
As a user, `xv HOST --mode work|play` sets every stream setting at once.
- **Done when:**
  - Each mode is a profile in `config.toml` that can be overridden key by key:
    - **work:** 4:4:4 where possible, 60 fps, quality-first rate control, absolute pointer,
      stereo audio with an adaptive buffer;
    - **play:** the viewer's refresh rate, low-latency rate control, immediate present,
      controllers on, smallest audio buffer.
  - `xv hosts show NAME` prints the effective mode and the source of each value.

- **Status (2026-12-11) · Profiles and viewer settings verified on KDE.** `--mode
  work|play`, the two `[modes]` profiles and `xv hosts show` are available. The provenance
  check covered built-in, viewer, mode, host and command-line values. On freya's 143.93 Hz
  display, play requested 144 fps, selected immediate presentation and showed 238 frames
  in four seconds at the server's negotiated 60 fps. The profiles set 20 ms and 10 ms
  adaptive audio buffer floors. Live audio, 4:4:4, mode-specific encoder rate control and
  controller input still need verification or their respective feature work.

**C1.2 · The mode follows what is on screen.**
As a user, when I start a game in a session, xv switches to play, and back again when I leave it.
- **Done when:**
  - The server reports when a full-screen application has focus and when the cursor is hidden
    (Streetlight).
  - The viewer offers play mode the first time for each application, and remembers the answer.
  - Switching needs no reconnect: the encoder is reconfigured with at most one keyframe.

**C1.3 · A hotkey to switch.**
As a user, Ctrl+Alt+Shift+P toggles work and play in the running session.
- **Done when:** the switch takes effect within 500 ms, and the title or overlay (BL-210) names the
  current mode.

- **Status (2026-12-11) · Viewer switch verified.** The shortcut switches presentation
  and the adaptive audio buffer policy, updates the title and preserves the connection.
  On a freya XWayland loopback, the title changed in 92.9 ms into play and 84.1 ms back to
  work. The renderer switched from Mailbox to Immediate and back, and the viewer showed
  475 frames in eight seconds. Server capture and encoder settings still need live
  reconfiguration. The timing run used a video-only session.

**C1.4 · Per-host defaults.**
As a user, `xv freya` defaults to play from the TV and to work from the MacBook.
- **Done when:** a profile can be keyed by host, by viewer device and by network. "Pi on the
  living-room network → play" works with no flags.

### C2 · Windows, both roles

Most games and much work software run on Windows, so a daily driver needs Windows as a server
and as a viewer. This epic finishes plan.md E7 and M3, and adds what play needs on top. Builds on
Streetlight's `backlog-windows.md` and `plan-desktop.md` DT-401/402.

The Windows controller review for P3.6 starts from the two backends documented by
Sunshine in December 2026. ViGEmBus is end-of-life and covers Xbox 360 and DualShock 4.
Virtual HID Broker is a separately installed paid option. [Sunshine's Windows setup guide](https://docs.lizardbyte.dev/projects/sunshine/master/md_docs_2getting__started.html?lng=en)

**C2.1 · plan.md E7 and the Windows viewer pass the plan.md checklist.**
- **Done when:** all nine OS pairs pass XV-1301's checklist (M5), including the Windows machine
  both ways.
- **Status (2026-12-11) · In progress.** The control channel used on Windows preserves
  the first request when it arrives with the authentication token. The host has DXGI
  Desktop Duplication with Windows Graphics Capture fallback, Media Foundation H.264,
  SendInput, WASAPI loopback with default endpoint changes, and an explicit private-network
  firewall command. The viewer has D3D11VA and Win32 clipboard support. The Windows x64 binary
  linked and ran on Windows 11. Native smoke tests verified Session 0 capture refusal, PIN
  pairing, headless frame delivery, reconnect and clean stop after fixing the IPv6-only
  defaults on both host sockets. The AMD Media Foundation encoder produced an Annex B IDR,
  and the audio resampler passed at 44.1 kHz input. The `xv send`, `xv recv`, and
  `xv server files` commands use Streetlight's session grants and require the host to approve
  each upload destination. Native Windows and Linux fake-capture sessions passed uploads and
  downloads. The Windows filesystem tests verified junction and hard-link rejection, cancellation
  cleanup, and a destination created after approval. The Windows viewer paired to the Linux
  host over the LAN, received headless frames, and transferred 199,680 bytes in each direction.
  The reverse connection timed out. Interactive capture, input, audio endpoint changes, and
  the full nine-pair checklist remain open. The builds used the local Streetlight checkout.
  Updating the dependency pin requires a published Streetlight revision.
  [XV-1301 verification matrix](docs/MATRIX.md)

**C2.2 · Full-screen games are captured.**
As a player, a game in exclusive or borderless full screen on the Windows machine streams
without black frames.
- **Done when:**
  - Windows.Graphics.Capture or Desktop Duplication captures exclusive full screen.
  - Mode changes are followed with one keyframe.
  - Three games of different engines are checked.
- **Status (2026-12-11) · In progress.** Windows now requests the SDR capture format through
  DXGI's full-screen duplication API and keeps the original Desktop Duplication and Windows
  Graphics Capture paths as fallbacks. After DXGI loses access, capture reopens on the next
  frame interval and waits for fresh pixels. The restarted encoder receives frames at the
  session rate and withholds output until its first Annex B IDR. A native Windows test with the
  AMD Media Foundation encoder passed for 640×480 and 800×600 synthetic inputs at a fixed
  640×480 output. Each encoder start produced one Annex B IDR within the first six packets.
  Exclusive and borderless capture still need testing in three games on a dedicated desktop.
  [Windows full-screen verification](docs/MATRIX.md#windows-full-screen)

**C2.3 · The GPU's own encoder.**
As a Windows server owner, xv encodes with NVENC, AMF or Quick Sync (whichever the GPU has), not
Media Foundation's generic path, when it is faster.
- **Done when:**
  - The encoder is chosen by a startup probe; `xv doctor` names it.
  - Low-latency presets are used in play mode (P1.2).
  - `--encoder` overrides the choice.
- **Status (2026-12-11) · AMD verified.** The Windows startup probe ranks working NVENC,
  AMF, Quick Sync, and hardware Media Foundation encoders by median frame-to-packet latency.
  Windows uses the low-latency presets for every session, including play. `xv doctor` reports
  the probe or the running server's encoder. `xv server --encoder NAME` probes only the
  requested backend. On the native Windows lab machine, three synthetic 1080p60 runs
  selected AMD AMF at 6.41–6.62 ms versus 9.56–9.60 ms for hardware Media Foundation. A native
  test forced Media Foundation and verified that its selection contained only that backend.
  Successful NVENC and Quick Sync encodes and a live play session remain open. The lab NVIDIA
  driver exposed NVENC API 12.2, and the FFmpeg build required 13.1. The lab had no Intel
  Quick Sync adapter available. [Windows encoder verification](docs/MATRIX.md#windows-encoders)

**C2.4 · Elevated windows can be controlled when I choose.**
As a Windows server owner, I can control installers, UAC-elevated games and launchers.
- **Done when:** `xv server --elevated` runs as administrator with a warning. Without it, `xv
  doctor` names the elevated window that input cannot reach, instead of input silently doing
  nothing. The secure desktop stays out of scope until W8.
- **Status (2026-12-11) · Implemented, live UAC check pending.** `--elevated` requests
  administrator access through Windows UAC and prints a warning when the server runs as
  administrator. The input check compares process token integrity levels. `xv doctor` names
  the higher-integrity foreground window or the last confirmed rejection recorded by the
  server. Native tests covered Windows argument quoting, process-token queries, the explicit
  CLI flag, and the diagnostic with a recorded title. An already-elevated Session 0 process
  printed the warning and refused real capture. A dedicated interactive session is still
  needed to check consent and input to an elevated application. [Windows elevation verification](docs/MATRIX.md#windows-elevation)

### C3 · Every codec the hardware has

Each pair of machines uses the best codec both ends handle in hardware: AV1 or HEVC where
possible, H.264 everywhere else. Gathers BL-111 and plan.md's `Codec::Auto`.

**C3.1 · Capabilities, not guesses.**
As a user, each side reports which codecs, profiles and bit depths it encodes and decodes in
hardware, and xv picks the best common one.
- **Done when:**
  - The order is AV1, then HEVC, then H.264, where all are in hardware on both ends.
  - Software is used only with `--codec`.
  - The connect line names the codec and why it was chosen.
  - `xv doctor` lists the codecs per machine (freya's RX 9070 XT should show AV1 encode through
    VA-API; check with `vainfo`).
- **Status (2026-12-11) · Linux verified, cross-platform checks pending.** Paired peers exchange
  hardware profiles and bit depths. Automatic SDR matches exact 8-bit profiles in AV1, HEVC,
  H.264 order and requires hardware at both ends. The connection prints the selected profile
  and reason. An explicit `--codec` permits software. Freya selected AV1 on a live KDE loopback,
  and explicit HEVC and H.264 also rendered through VA-API with zero decode errors. `xv doctor`
  and `vainfo` both confirmed AV1 encode on the RX 9070 XT. Native Windows diagnostics confirmed
  D3D11VA decode profiles and AMF H.264 encode. Interactive Windows playback and native macOS
  negotiation remain open. macOS HEVC stays explicit until xv can require hardware in the
  VideoToolbox decoder. The verified build uses the local Streetlight changes. The pinned
  revision still needs the upstream capability exchange. [Verification details](docs/MATRIX.md#hardware-codec-negotiation)

**C3.2 · HEVC and AV1 on every server.**
- **Done when:**
  - VA-API (freya, apollo), VideoToolbox HEVC, and NVENC/AMF/QSV (C2.3) each encode HEVC and,
    where the GPU can, AV1.
  - Each runs the PF-002 scenarios at 1080p60 with zero decode errors on every viewer.
- **Status (2026-12-11) · Linux scenarios and native Windows HEVC verified.** Windows probes
  NVENC, AMF and Quick Sync per codec, ranks working encoders, and tries hardware Media
  Foundation for HEVC. macOS has a VideoToolbox HEVC path with parameter sets on keyframes.
  Both platforms advertise only the hardware profiles their probes accept. The five PF-002
  scenes negotiated 1080p60 through live KDE capture on freya with AV1 and HEVC and on apollo
  with HEVC. All 15 runs had zero decode errors. Apollo's VA-API driver exposed HEVC encode.
  On Windows, AMF and hardware Media Foundation each produced independently decodable 1080p60
  HEVC after a forced keyframe. D3D11VA also decoded the freya AV1 fixture with zero errors.
  The Apple Silicon cross-check passed. Native macOS capture, interactive Windows capture and
  viewer runs, and successful NVENC, Quick Sync and Windows AV1 encode remain open.
  [Verification details](docs/MATRIX.md#hevc-and-av1-server-coverage)

**C3.3 · 10-bit throughout.**
As a viewer, 10-bit streams decode and render without banding.
- **Done when:**
  - P010 is uploaded and rendered by the wgpu shader.
  - A gradient test shows no banding in 10-bit work mode.
  - This is required by P5 (HDR).
- **Status (2026-12-11) · P010 playback verified, live 10-bit desktop capture pending.**
  Work can request 10-bit BT.709 SDR with `--bit-depth 10` or `bit_depth = 10` in
  `[modes.work]`. A loopback Main10 gradient negotiated HEVC and presented 61 frames
  through VA-API and a 10-bit Vulkan surface with zero decode errors. Windows D3D11VA
  recovered all 877 luma steps from the same gradient as P010. Vulkan and DX12 readbacks
  retained all 877 distinct steps and verified dithering on 8-bit output. The nested KDE capture probe did not
  offer a compatible 10-bit source format. Live 10-bit desktop capture, interactive Windows
  and macOS presentation, and the Streetlight revision update remain open.
  [Verification details](docs/MATRIX.md#10-bit-sdr)

**C3.4 · Codec changes mid-session.**
As a user, moving from the TV (HEVC only) to the MacBook mid-session, through take-over (BL-303),
renegotiates the codec without a new pairing or a restart.
- **Done when:** a codec switch costs one keyframe and under 500 ms of picture.

### C4 · Measured on both days

Nothing in this backlog is done until its number is measured. backlog-performance.md's PF-0xx
tools come first. This epic adds the measures that play and daily use need.

**C4.1 · A play scenario in the bench.**
As a developer, `xv bench` (PF-002) also runs a game-like scenario: 120 fps of full-screen
motion, with relative mouse input at 1000 Hz and a controller stick sweep.
- **Done when:** the bench reports frame-time p50, p95 and p99, frame gaps over two frame times,
  and input-to-photon for mouse and controller separately.

- **Status (2026-12-11) · Loopback verified.** `xv bench play --seconds 5` on freya
  streamed 600 of 600 frames at 640×360 with zero decode errors. Frame intervals were
  8.31 / 9.93 / 10.94 ms (p50 / p95 / p99), with zero gaps over two frame periods. The
  viewer queued 4,957 relative mouse events and 561 controller snapshots. The mouse sample
  was 7.88 / 10.32 / 10.61 ms and the controller sample was 4.86 / 10.67 / 11.78 ms, with
  20 of 20 probes seen for each kind. These figures end at the decoded marker. Display
  presentation and physical input latency still need measurement. The run used the local
  Streetlight checkout, which supplies xv's existing missing APIs and adds opt-in
  controller dispatch for the synthetic source. The workspace pin still needs updating.

**C4.2 · Input-to-photon for every input kind.**
As a developer, PF-005's glass-to-glass test covers a key, a mouse click, a relative mouse move
and a controller button.
- **Done when:**
  - Each kind has its own figure.
  - The test runs on loopback in CI (PF-006) and on the home machines from a single command.

- **Status (2026-12-11) · Loopback verified, CI pending.** `xv bench input --seconds 5` on
  freya measured key at 5.50 / 9.22 ms, mouse click at 5.31 / 10.39 ms, relative mouse at
  5.47 / 9.42 ms and controller button at 5.45 / 9.48 ms (p50 / p95 to the decoded marker).
  All 78 probes were seen and all 600 measured frames decoded without errors. The
  `input_latency` integration test passed. The normal CI matrix currently excludes xv
  pending a Streetlight revision that supplies the required APIs. Runs on the other home
  machines remain open.

**C4.3 · A frame-time overlay.**
As a player, Ctrl+Alt+Shift+S shows a frame-time graph alongside BL-210's numbers.
- **Done when:**
  - The graph shows each frame's capture-to-present time over the last 5 s, with stalls coloured
    by cause (PF-004).
  - It costs under 0.2 ms a frame to draw.
- **Status (2026-12-23) · Built, not seen in a live session.** The panel is redrawn 10 times a second
  and took 0.06 ms each time on an Apple silicon Mac. Where the clocks cannot be compared, the graph
  shows arrival to screen and says so. GPU time on the Pi is not measured.

**C4.4 · A dogfood log.**
As the owner, every time I reach for another tool, or retry in xv, it is written down.
- **Done when:**
  - `xv note "TEXT"` appends to a local friction log with the session's stats attached.
  - A two-week run on the home machines, for both work and play, produces the next round of
    stories.
- **Status (2026-12-23) · Command built, the two-week run is Sanjee's.** `xv note TEXT` adds a line
  to `notes.jsonl` with the running session's report, or the latest one's from the past hour.
  `xv note` lists them.

### C5 · The viewer as an app (after v1)

The terminal is fine for starting a session, but not from the couch with a controller, or for
someone who isn't at a terminal. This epic follows plan.md's v2 GUI and makes it work for both
days.

**C5.1 · A launcher.**
As a user, bare `xv` (BL-201) and the GUI launcher show saved and discovered hosts. Each host
shows its state (awake, asleep, in use), and its games when it has an app list (P7).
- **Done when:** the launcher lists the same hosts as `xv hosts --json` and adds no state of its
  own.

**C5.2 · Usable with only a controller.**
As a player on the TV, I can pick a host, wake it, start a game and quit, using only the
controller.
- **Done when:**
  - The launcher and the in-session menu are fully navigable with a D-pad, A and B.
  - The in-session menu opens with a held Guide plus Start, which is configurable.
- **Status (2026-12-11) · Implemented and verified in Linux fixtures.** The launcher
  and the windowed and direct KMS session menus accept D-pad, A, and B. Guide + Start
  opens the menu after 500 ms by default. `menu_buttons` and `menu_hold_ms` override
  the chord and hold time. Resume and Disconnect stay local, and held buttons are
  suppressed until release. A simulated SDL controller selected a saved game, woke
  a stopped-server fixture, launched it through gamescope, and used the rendered
  window to resume and disconnect. VKMS verified menu flips and restoration of video
  and the console. Physical controller and Pi HDMI testing remain open.
  [Verification details](docs/MATRIX.md#controller-only-launch-and-session-menu)

**C5.3 · An in-session menu.**
As a viewer, one shortcut opens a small menu: mode, display, scaling, audio device, mute, view
only, send file, disconnect.
- **Done when:** every item has a keyboard shortcut and a `config.toml` key. The menu adds no
  setting that has neither.
- **Status (2026-12-23) · Built, except "send file"; not seen in a live session.** The menu also shows
  the connection, types the clipboard and saves a replay. Sending a file waits for BL-209. Switching
  displays (plan.md XV-803) starts the stream again on the same connection. Tests cover the choice
  of display, the scaling and the menu, but not a switch on a server with several monitors.

**C5.4 · A tray item on the server.**
As a server owner, a tray or menu-bar item shows sharing state, who is connected and in which
mode, with approve, deny and kick (BL-211, BL-214).
- **Done when:** the tray is a client of the `xv-ctl` socket, with no logic of its own.

### C6 · Reachable from anywhere

A daily driver works from a café and a hotel too. Gathers BL-213 (wake) and BL-309 (from
anywhere), and plan.md v2's NAT traversal.

**C6.1 · No VPN needed.**
As a user away from home, `xv freya` connects directly through NAT when it can, and through a
relay I run myself when it can't.
- **Done when:**
  - Hole punching (iroh, as xs-helper does) is tried first.
  - A self-hosted relay is the fallback.
  - The connect line says which path was used.
  - No third party is involved by default.
- **Status (2026-12-11) · Implemented and verified across two isolated Linux NATs.**
  With peer UDP blocked, `xv facility` paired and streamed through a self-hosted iroh
  relay. With peer UDP allowed, the same saved host streamed over a direct path without
  a new pairing. Cutting peer UDP during a stream triggered a reconnect over the relay.
  The viewer reported each selected path. Native routes take precedence, and iroh is
  opt-in. The published Streetlight pin still needs the new
  forwarded-socket API. [Verification details](docs/MATRIX.md#outside-network-direct-and-relay-paths)

**C6.2 · Bandwidth presets that follow the path.**
As a user on hotel Wi-Fi or a phone hotspot, the stream fits the link without my tuning it.
- **Done when:**
  - Off-LAN paths start with a capped-bitrate preset, AV1 where available.
  - Play mode on a weak path asks before dropping below 60 fps.
  - Both modes recover full quality when the path improves.
- **Status (2026-12-11) · Implemented and verified on isolated Linux links.**
  Off-LAN sessions start at a 6 Mbit/s ceiling or the profile's lower value and
  still prefer shared hardware AV1. Under sustained packet loss, Work lowered
  its frame-rate limit to 30 fps. Play held 60 fps until the controller selected
  30 fps in the viewer. Both restored a 7 Mbit/s ceiling and their original 60 fps
  limit on the same stream after loss was removed. The KDE Play run verified
  hardware AV1 and the encoder's return to 7 Mbit/s. The published Streetlight
  pin still needs live quality control. [Verification details](docs/MATRIX.md#bandwidth-presets-and-frame-rate-confirmation)

**C6.3 · Wake from anywhere.**
As a user, `xv apollo` from outside wakes apollo through another machine at home that is awake.
- **Done when:** Wake-on-LAN (BL-213) can be sent by any paired, awake xv server on apollo's LAN,
  at the viewer's request, behind a per-device grant.
- **Status (2026-12-12) · Implemented and verified across isolated Linux NATs.**
  `xv apollo` asked a paired server on Apollo's LAN to send the wake packet,
  then streamed over iroh using Apollo's saved identity. `xv wake apollo`
  used the same path. An awake server on the wrong LAN could not send it.
  The LAN helper denied the request before `xv server allow DEVICE wake`
  and after revocation. It resent the packet while Apollo was offline, and
  xv rejected a different certificate on Apollo's iroh endpoint. The fixture
  restarted Apollo after receiving the packet. Physical sleep and resume
  still need a hardware run. The published
  Streetlight revision still needs the control-protocol extension.
  [Verification details](docs/MATRIX.md#remote-wake-on-lan)

---

## Work

### W1 · Text as sharp as local

Code, terminals and documents are the whole work day. Gathers BL-203 (4:4:4 and lossless
refinement) and BL-204 (fit the window). This epic adds what's needed to call text "as local".

**W1.1 · Native pixels, always.**
As a viewer on a HiDPI screen, the remote desktop is rendered at my screen's native pixels and
scale, never scaled twice.
- **Done when:**
  - With `--resize-remote` (BL-204), the server's virtual display has the viewer window's pixel
    size and scale factor: KDE today; macOS and Windows virtual displays as plan.md v2 lists.
  - A 1:1 pixel test pattern survives the round trip on each OS pair.

- **Status (2026-12-11) · Viewer request verified.** `--resize-remote` requests the
  initial window's pixel dimensions and display scale. The request test preserved
  2280×1280 pixels at scale 1.5, and a paired mirror-only server returned a capability
  error. A follow-up KDE session created a single 800×600 virtual monitor at 1×,
  showed 32 decoded frames, and removed the virtual output on disconnect. Live
  resize and the 1:1 pattern checks across OS pairs remain open.

**W1.2 · Colours that match.**
As a designer or photographer, colours on the remote screen match the local screen.
- **Done when:**
  - The stream's colour space (BT.709, Display P3) is signalled.
  - The viewer converts it to its display's colour space.
  - A colour chart is compared side by side, Mac to Mac and KDE to Mac.

**W1.3 · Text stays sharp while it scrolls.**
As a programmer, scrolling code is readable during the scroll, not only after it.
- **Done when:**
  - Work mode spends bits on text regions during motion: region-of-interest QP where the encoder
    has it, otherwise a higher bitrate floor.
  - The PF-002 "scrolling code" scenario is scored with a text-sharpness metric before and after.

**W1.4 · Fonts render once.**
As a programmer, the remote side's font smoothing is not smeared by the video.
- **Done when:** `xv doctor` notes when the server uses subpixel (RGB) font smoothing, which video
  fringes, and work mode suggests turning it to greyscale.

### W2 · Your monitor layout, remotely

A work desk has several monitors, and the remote machine should fill them as a local one would.
Gathers BL-205 (a window per display) and XV-803.

**W2.1 · Match my layout.**
As a user with two monitors, `xv mac --displays match` gives the remote machine virtual displays
with the size, scale and arrangement of mine, each full screen on its own monitor.
- **Done when:**
  - This works on KDE servers through Streetlight's virtual outputs, and on macOS and Windows when
    their virtual displays exist.
  - Moving the pointer across the boundary works as it does locally.

- **Status (2026-12-11) · KDE layout and fullscreen presentation verified.**
  `--displays match` uses one capture of the session's KWin virtual outputs and
  opens one fullscreen viewer window per monitor. Two isolated KDE sessions
  reproduced 800×600 at 1× and 640×480 logical at 1.25×, offset by 120 logical
  pixels. The viewer requested fullscreen on two distinct outputs and showed 33
  frames from the 1800×750 stream with zero decode errors. Both server outputs
  disappeared on disconnect. A unit test checks pointer coordinates on both
  sides of the shared edge. Live pointer crossing on a two-monitor desk and
  macOS and Windows virtual-display hosts remain open. Mixed-DPI Windows viewers
  are currently rejected. Builds use the local Streetlight checkout pending a
  published dependency revision.

**W2.2 · Mix local and remote.**
As a user, one monitor shows the remote machine and the others stay local, and the pointer moves
between them across the window's edge.
- **Done when:** in windowed and full-screen modes, the remote display can be entered and left by
  the pointer without a click, when this is turned on. Keyboard focus follows the pointer.

**W2.3 · Layouts remembered.**
As a user, each host reopens on the monitors and at the positions where I left it.
- **Done when:** window positions, sizes and display assignments are saved per host and per local
  monitor layout. Unplugging a monitor moves its window to a remaining one.

### W3 · One desktop across two machines

Copy, paste and files should not care which machine they came from. Gathers BL-207 (type the
clipboard), BL-208 (rich clipboard), BL-209 (drop files) and BL-307 (open on the other side).

**W3.1 · Drag out of the window too.**
As a user, dragging a file from the remote desktop onto my local desktop copies it here.
- **Done when:**
  - A drag that leaves the viewer window starts a transfer (plan.md XV-1002) and drops the file
    where it is released.
  - Large files show progress.
  - This works where the server OS can report a drag in progress: macOS and Windows first.

- **Status (2026-12-11) · macOS drag path written, transfer verified on loopback.**
  A windowed macOS viewer can claim one item from the remote Mac's active drag
  with the `control` and `file-send` grants. The viewer uses an AppKit file promise
  for the destination and prints progress for files of at least 8 MiB. The
  loopback test exercised stale-session and missing-control rejection, a renamed
  destination, collision protection, cancellation cleanup, and a byte-exact
  8 MiB transfer with progress callbacks.
  The full Apple Silicon `xv` target passed `cargo check` from Linux with Zig
  and local FFmpeg headers.
  Live Finder drag, drop, cancellation and progress still need a two-Mac run.
  The Windows backend is still outstanding.

**W3.2 · Files without the window.**
As a user, `xv cp`, `xv ls HOST:~/Downloads` and `xv get HOST:PATH` work from a script without
opening a window.
- **Done when:** they reuse the device's `files` grant. Folders use xs-rs for large trees (plan.md
  "v2 and later").
- **Status (2026-12-23) · Built and tested on loopback, except large trees.** They reach only the
  server's shared folder, Downloads by default, not the whole disk. A folder can hold at most 256
  entries, Streetlight's limit; xs-rs is not used yet. Like `xv send`, they need the server to be
  free of other viewers.

**W3.3 · A shared drop folder.**
As a user, anything I put in `~/xv/HOST/` appears in that machine's `~/xv/VIEWER/`, and the
reverse, while a session is open.
- **Done when:** it is off by default and set per host. Both sides show what was sent. Conflicts
  keep both copies.

**W3.4 · Links open where I am.**
As a user, a link clicked on the remote machine can open in my local browser instead.
- **Done when:**
  - A per-host setting installs a small URL handler on the server that forwards `http`, `https`
    and `mailto` to the viewer, through BL-307's grant.
  - The viewer asks once per host.

### W4 · Keyboards, input methods and pens

Typing and pointing should feel local, in any language and with any device. Gathers BL-206 (Mac ⇄
Linux keyboards), BL-207 and XV-903 (keyboard grab).

**W4.1 · Dead keys, Compose and AltGr.**
As a user with a non-US layout, every character I can type locally types on the remote machine.
- **Done when:** the XV-901 table test is extended with US-International, German, French and UK
  layouts on each server OS, plus dead keys and AltGr. Compose on Linux viewers is checked by hand.

- **Status (2026-12-11) · Linux layout matrix verified.** Ten `xv-keymap` tests
  passed. The Linux cases feed the viewer's mapped keys through real XKB layouts
  for US-International, German, French and UK and cover dead keys, AltGr,
  Compose and ISO punctuation. The Mac table verifies the corresponding virtual
  key positions and cross-checks on Apple Silicon. Text entry on native macOS
  and Windows and a manual Compose check through a Linux viewer remain open.

**W4.2 · Input methods.**
As a user of an input method (Japanese, Chinese, Korean), I compose text where I'm used to.
- **Done when:**
  - Option A (default): the remote machine's IME composes, from key codes, as today.
  - Option B (`--local-ime`): the viewer's IME composes, and the committed text is typed as
    Unicode (BL-207).
  - Both are checked with one CJK input method per OS.

**W4.3 · Pen and tablet.**
As an artist, a Wacom tablet or Apple Pencil drives the remote machine with pressure and tilt.
- **Done when:**
  - Pen events (position, pressure, tilt, eraser, barrel buttons) are in the protocol
    (Streetlight).
  - The server injects them as a tablet: a uinput tablet on Linux, a tablet event on macOS, Windows
    Ink.
  - Pressure curves are checked in Krita.

**W4.4 · Trackpad gestures.**
As a MacBook user, pinch to zoom and two-finger swipes do on the remote machine what they do
locally.
- **Done when:** pinch, rotate and swipe gestures are forwarded (Streetlight) and injected as each
  server OS's own gestures where it accepts them. Elsewhere they become Ctrl+scroll and
  back/forward.

### W5 · Calls and meetings on the remote machine

People take calls on whichever machine has the meeting open. Gathers BL-215 (microphone).

**W5.1 · Webcam to the remote machine.**
As a user in a meeting run on the remote machine, my local webcam is its camera.
- **Done when:**
  - `--camera` sends the local camera as a second video stream at up to 720p30.
  - The server presents it as a virtual camera: v4l2loopback or PipeWire on Linux, a Camera
    Extension on macOS (check whether it needs a paid account; if so, Linux and Windows only), and
    a virtual camera on Windows 11.
  - It is behind a per-device `camera` grant.

**W5.2 · Echo-free audio both ways.**
As a user on a call, the other side doesn't hear themselves.
- **Done when:**
  - With `--mic`, the viewer runs echo cancellation against the audio it plays (WebRTC AEC or the
    OS voice-processing path).
  - A loopback test of the call's own audio shows over 30 dB of echo suppression.

**W5.3 · Lip sync.**
As a user watching someone talk, sound and picture line up.
- **Done when:**
  - Audio and video share the capture clock.
  - The viewer delays the earlier of the two to align them within 40 ms.
  - This is measured with a clap test pattern.

### W6 · Remote apps as local windows

Sometimes one application is all that's needed from a remote machine, and it should sit among
local windows like any other. Extends BL-304 (share one window).

**W6.1 · One remote app, one local window.**
As a user, `xv mac --app Xcode` opens each of the app's windows as its own local window with its
own taskbar or Dock entry, sized as on the remote machine.
- **Done when:**
  - It uses per-window capture (ScreenCaptureKit; Windows.Graphics.Capture; KWin per-window
    screencast).
  - Each window is a stream.
  - Input goes to the window that has local focus.
  - New and closed remote windows appear and disappear locally.

**W6.2 · Resizing goes both ways.**
As a user, resizing the local window resizes the remote window.
- **Done when:** a local resize is forwarded and the remote window follows (Accessibility API on
  macOS, `SetWindowPos` on Windows, a KWin script on KDE). Windows that refuse to resize are
  letterboxed.

**W6.3 · Menus and popups.**
As a user, menus, tooltips and dialogs of the remote app appear where they belong.
- **Done when:** child and popup windows are streamed with the parent, positioned relative to it,
  and closed when it closes.

### W7 · Privacy at the remote desk

Working remotely on a machine in a shared room should not show the room what is on screen.
Gathers BL-211 (server indicator), BL-311 (audit) and BL-312 (guests).

**W7.1 · Curtain mode.**
As a user working remotely on freya, its own monitors show a "in use remotely" screen, not my work.
- **Done when:**
  - `--curtain` (per-device grant) blanks the physical displays while virtual or captured
    displays keep streaming. KDE uses its output state; Windows and macOS follow where they allow
    it.
  - The local keyboard and mouse are ignored while it's on, unless `--curtain-local-input` is set.
- **Status (2026-12-12) · Implemented on KDE Wayland and verified in an isolated compositor.**
  The per-device grant starts off. Once enabled, `xv desk --curtain` disabled
  both baseline outputs. The fixture received video from both xv's virtual
  display and an independent gamescope capture. A kernel evdev grab
  suppressed events from the synthetic keyboard. The override
  kept it usable. Disconnect, grant revocation, and a killed server each
  restored the fixture's outputs and released input. Physical monitors and
  input devices still need a hardware run. Windows and macOS curtain backends
  remain open. The published Streetlight pin still needs the curtain extension.
  [Verification details](docs/MATRIX.md#kde-curtain-mode)

**W7.2 · Lock on leave.**
As a user, the remote machine locks itself when my session ends, unless I say otherwise.
- **Done when:** this is a per-host setting, default on for hosts reached from outside the LAN
  (C6). A kicked or lost session locks too, after a 30 s grace period for reconnecting.
- **Status (2026-12-12) · Implemented and verified on isolated KDE desktops.**
  The host uses `[server].lock_on_leave` to override the outside-LAN default.
  Same-subnet sessions stayed unlocked by default, including direct iroh.
  An outside-LAN stream relayed through iroh locked KDE on exit. An
  unrecovered kick or loss triggered a lock after 30 seconds. A replacement
  stream within the grace period canceled the original timer. Windows and
  macOS passed target checks and still need native lock checks. The published
  Streetlight revision still needs the session lifecycle hooks.
  [Verification details](docs/MATRIX.md#lock-on-leave)

**W7.3 · Notifications stay private.**
As a user sharing one window (W6, BL-304), desktop notifications from other apps don't show up in
it.
- **Done when:** window and app captures exclude notification and system overlay windows.
- **Status (2026-12-12) · Implemented and verified on KDE Wayland.**
  `xv server --window TITLE|ID` shares one existing window. Decoded video from
  the window and from an isolated gamescope app excluded both overlays that
  were visible in the desktop capture. Closing the window ended sharing.
  A replacement with the same title remained private. Windows app launch
  now selects an installed game's own window for capture. Windows and macOS
  window capture still need native runtime checks. The published Streetlight
  pin still needs the window capture source.
  [Verification details](docs/MATRIX.md#notification-privacy-in-window-and-app-capture)

### W8 · Machines nobody is sitting at (after v1)

A daily driver reaches a machine after a reboot, at the login screen, or with no monitor
attached. All of this is out of scope for v1 (plan.md).

**W8.1 · Headless.**
As a user, apollo with no monitor plugged in still gives a full desktop at my viewer's size.
- **Done when:** the server creates a virtual display when none is attached: KDE virtual output, a
  macOS virtual display, and a Windows indirect display driver (a signed driver; decide in
  "Decisions").

**W8.2 · The login screen.**
As a user, after apollo reboots, I can sign in from the viewer.
- **Done when:**
  - A system-level service, separate from the user server, captures the greeter (SDDM, the macOS
    login window, the Windows Winlogon desktop) and hands over to the user's server after sign-in.
  - It is off by default, with its own grant.

**W8.3 · Survive reboots.**
As a user, `xv apollo --reboot` restarts apollo and reconnects to it when it's back, at the login
screen or the desktop.
- **Done when:** the viewer waits up to 3 minutes, shows progress, and reconnects without
  re-pairing.

### W9 · Several machines at once

Work often spans machines: a build on freya, a browser on the Mac, a VM on apollo. Gathers BL-301
(a wall of hosts) and BL-302 (switch with a keystroke).

**W9.1 · xv as a software KVM.**
As a user with the MacBook beside freya's monitors, pushing the pointer off freya's screen edge
moves it onto the MacBook's own screen, and the keyboard follows, with no video.
- **Why:** at a desk with both machines in view, video is wasted. Input over the existing paired,
  encrypted control channel is all that's needed. This is what Barrier and Synergy do, with xv's
  trust model.
- **Done when:**
  - `xv kvm mac --right-of freya` captures the edge on the viewer side.
  - Input is sent over the control channel; clipboard (BL-208) follows the pointer.
  - A hotkey brings the pointer back.
  - Under 5 ms added input latency on wired LAN.
- **Status (2026-12-12) · Implemented, physical wired LAN and MacBook verification open.**
  Isolated KDE Wayland and X11 sessions forwarded keys and pointer motion over the paired
  channel without video. Ctrl+Alt+Shift+Esc returned control, and the next push at the edge
  entered again. Across two virtual Ethernet runs per source, viewer-to-host p95 for
  100 keydowns ranged from 2.95 to 3.37 ms on Wayland and 2.45 to 2.90 ms on X11.
  Individual samples exceeded 5 ms on both sources.
  Text clipboard handoff worked in both directions between the isolated KDE desktop and a
  paired test host using the existing clipboard grant. The Apple Silicon and Windows
  receiving paths passed compile checks. The published Streetlight pin still needs the
  input-only protocol changes. [Verification details](docs/MATRIX.md#software-kvm)

**W9.2 · Sessions in tabs.**
As a user, several sessions live in one window as tabs, and Ctrl+Alt+Shift+1–9 picks one.
- **Done when:** this builds on BL-302's single process. Background tabs keep a 1 fps thumbnail
  and resume at full rate with one keyframe.

**W9.3 · Copy between two remote machines.**
As a user with two sessions open, copying in one and pasting in the other works.
- **Done when:** the viewer relays clipboard between its own sessions, respecting each device's
  `clipboard` grant.

---

## Play

### P1 · Latency first

In play mode every millisecond counts, and the pipeline is set up for that rather than for
bandwidth. Gathers PF-101 to PF-106, PF-202, PF-203 and BL-308. This epic sets play mode's
settings and its target.

**P1.1 · A latency budget for play mode.**
As a player, a click on wired LAN at 120 fps shows on screen in under 20 ms p50.
- **Done when:** C4.2 measures it, and each stage stays within its budget at p95:
  - input to server: 1 ms
  - capture: 2 ms
  - encode: 4 ms
  - network: 1 ms
  - decode: 3 ms
  - present: 4 ms

  The budget is written down, and the bench fails when a stage exceeds it.

**P1.2 · Encoder set up for games.**
As a player, the encoder never makes a frame wait for another.
- **Done when:**
  - Play mode uses no B-frames and one reference frame where that helps, with each encoder's
    low-latency tuning (VA-API, VideoToolbox real-time, NVENC ultra-low-latency, AMF
    low-latency).
  - Each choice is kept or dropped on measured numbers (PF-103).

- **Status (2026-12-11) · VA-API baseline measured on freya.** The xv path uses async depth one,
  zero B-frames and one reference frame. The live 1080p60 play loopback logged 245 access
  units. Import, conversion and encode took 2.82 / 6.04 / 11.27 ms (p50 / p95 / p99).
  In a separate three-second FFmpeg VA-API test, VBR and CBR had nearly identical encode p95
  (3.79 and 3.82 ms). CBR used 14.24 Mbit/s against VBR's 12.08 Mbit/s, so VBR remains the
  xv default. The test was short and used unequal measured bitrates. A longer matched-quality
  comparison and measurements for VideoToolbox, NVENC and AMF remain open.

**P1.3 · Intra refresh instead of keyframes.**
As a player, recovering from loss doesn't cause a big keyframe spike and stutter.
- **Done when:**
  - Where the encoder supports intra refresh (NVENC, x264, VA-API on some drivers), play mode uses
    it.
  - Loss recovery refreshes stripes over a few frames.
  - The p99 frame size stays under 3× the median during recovery.

**P1.4 · Frames shown the moment they're ready.**
As a player, a finished frame is presented immediately: with tearing allowed when I ask, or VRR
when the display has it.
- **Done when:**
  - Play mode presents with Mailbox or Immediate (PF-202), and uses VRR on viewers with
    FreeSync, G-Sync or ProMotion.
  - `--vsync on|off|vrr` overrides this.
  - Frame pacing is checked with C4.3's graph.

- **Status (2026-12-11) · Presentation override verified on KDE.** `--vsync on|off|vrr`
  takes priority over the profile. Three freya loopbacks selected FIFO, Immediate and FIFO
  respectively, showing 242 frames per run. The presentation submission p95 was 1.65,
  1.57 and 1.76 ms respectively. The VRR setting leaves adaptive sync to the compositor
  and display. Actual panel refresh, other platforms and the C4.3 graph remain open.

**P1.5 · The server renders as fast as I see.**
As a player, the virtual display, and gamescope when it is used, runs at the viewer's refresh rate.
Capture is driven by the game's frames, not a timer.
- **Done when:** a 120 Hz viewer gets a 120 Hz virtual output (Streetlight). Capture is
  frame-driven on each server OS (PF-101, PF-104).

### P2 · Mouse aim that feels local

Shooters and strategy games need a relative, unaccelerated mouse that never leaves the window.
The protocol already has relative moves (`MouseMove { dx, dy }`). The viewer and the server have
to use them.

**P2.1 · Pointer lock.**
As a player, in play mode the viewer locks the pointer and sends raw relative motion.
- **Done when:**
  - The viewer uses winit cursor grab, plus raw device motion: Wayland relative-pointer and
    pointer-constraints, macOS `CGAssociateMouseAndMouseCursorPosition`, Windows raw input with
    `ClipCursor`.
  - The server injects relative moves: uinput `REL_X/REL_Y`, `SendInput` relative, and
    `CGEvent` deltas on macOS.
  - Ctrl+Alt+Shift+G or Escape held for 1 s releases the lock.

- **Status (2026-12-11) · Viewer capture and release verified on XWayland.** Play captures
  the pointer while focused with control permission. The shortcut released and recaptured it,
  and holding Escape released it after about 1.04 seconds. A local fake server received the
  relative move without injecting it into the desktop. One XTest warp produced two identical
  raw events, so physical count fidelity remains open for P2.3. Linux uses the existing
  uinput relative path. The new macOS CGEvent path, native Wayland capture and Windows
  server injection still need platform verification or implementation.

**P2.2 · Lock when the game hides the cursor.**
As a player, the pointer locks by itself when the game hides its cursor, and unlocks when a menu
shows it again.
- **Done when:**
  - The server reports cursor visibility and confinement (Streetlight).
  - The viewer follows it within one frame.
  - Desktop apps that hide the cursor while typing do not trigger it: only full-screen or
    play-mode sessions do.

- **Status (2026-12-23) · Implemented, not yet tried with a game.** KWin's cursor metadata goes to
  the viewer, which draws the pointer and locks its own once the app has hidden it for 100 ms (the
  delay is Streetlight's). It unlocks on the next pass, at most 8 ms after the news arrives. The
  shortcut and the held Escape win until the game's next change. A test on Metal checks how the
  pointer blends. Gamescope and servers on macOS or Windows report no visibility, so play mode
  locks from the start there. Still open: a real game on KDE, and native Wayland.

**P2.3 · Every count arrives.**
As a player with a 1000 Hz, high-DPI mouse, no motion is lost, and none is added.
- **Done when:**
  - Relative motion is batched per frame or every 1 ms, whichever is sooner, with sub-count
    remainders carried over and no rounding loss.
  - Neither side adds acceleration. The server turns off its own pointer acceleration for the
    virtual device where the OS lets it.
  - A test sweep of 10,000 counts arrives exactly.

- **Status (2026-12-11) · Viewer batching and count sweep verified.** Raw fractional
  deltas carry into the next event. The viewer flushes the batch on redraw, after 1 ms,
  or before forwarding a key, click or scroll. The viewer test preserved +10,000 and
  −10,000 counts across fractional samples. `xv bench sweep --seconds 2` delivered the same
  totals through the control channel to its local synthetic server. The physical high-DPI
  mouse check and server-side pointer acceleration settings remain open.

**P2.4 · Mouse buttons and wheels gamers use.**
As a player, side buttons, wheel tilt and high-resolution wheels work in games.
- **Done when:** buttons 1–8 and horizontal scroll are forwarded and injected. A table test covers
  them, as XV-901 does for keys.

### P3 · Controllers

A controller should work as if it were plugged into the remote machine: any number of them,
hotplugged, with rumble. Streetlight has one Xbox-layout pad over uinput. Everything else is new,
and protocol changes land in Streetlight first.

**P3.1 · Pads in xv's viewer.**
As a player, a controller connected to my viewer appears on the remote machine.
- **Done when:**
  - The viewer reads pads through SDL3's gamepad API (one mapping database on every OS), or the
    OS APIs: GCController on macOS, Windows.Gaming.Input, evdev.
  - Pads are sent as `Gamepad(GamepadState)`.
  - The device needs a new `gamepad` grant.
  - The keyboard shortcuts gain a controller combination for the menu (C5.2).

- **Status (2026-12-11) · SDL3 loading and the new grant verified.** Play polls one SDL3
  controller and sends mapped Xbox-layout snapshots. A focused XWayland viewer loaded
  the installed SDL3 library. The loopback tests delivered controller input with the
  grant and rejected it with keyboard and mouse control alone. The CLI granted and
  revoked `gamepad` while preserving `control`. The local Streetlight change advertises
  grant enforcement and defaults existing devices to denied. A physical controller,
  other viewers and standalone SDL3 packaging remain open. C5.2 tracks menu verification.

**P3.2 · Four pads, hotplugged.**
As players on the couch, up to four controllers join and leave during a session.
- **Done when:** each pad keeps its slot, so player 2 stays player 2 after a reconnect.
  `GamepadDisconnected` removes only that pad. Checked with four pads on the Linux server.

- **Status (2026-12-11) · Four SDL3 virtual pads verified.** The native SDL3 test assigned
  slots 0–3, preserved all slots on resume, removed only slot 1 on unplug and reused that
  slot for the replacement. The button and vertical-axis mapping were also checked. The
  Linux server teardown test verified that every remaining slot gets its own disconnect.
  A four-controller run against a live Linux server remains open.

**P3.3 · Rumble comes back.**
As a player, rumble from the game reaches my controller.
- **Done when:**
  - Force-feedback events from the virtual pad (uinput `FF_RUMBLE`, the Windows virtual pad's
    vibration) go back to the viewer as a new message (Streetlight).
  - The viewer plays them on the physical pad within one frame.

- **Status (2026-12-11) · Linux feedback path verified in pieces.** On freya, a uinput
  effect produced the expected 1,000/2,500 motor values for 275 ms, then a zero-motor
  stop and clean device removal. The authenticated loopback delivered rumble for the
  granted session and refused it without the grant. An SDL3 virtual pad received both
  motor values. One-frame latency on a physical pad and the Windows feedback path remain open.

**P3.4 · DualSense and Switch Pro as themselves.**
As a player with a DualSense, the game sees a DualSense: touchpad, gyro, adaptive triggers and
lightbar, not a generic pad.
- **Done when:**
  - The protocol carries a pad type, motion, touchpad points and output reports (Streetlight).
  - The Linux server presents a matching device through uhid, as inputtino does for Sunshine.
  - Windows follows in P3.6.
  - Steam Input recognises the pad as a DualSense.

**P3.5 · Pads on a Linux server.**
As a player streaming from freya, virtual pads are created and removed cleanly, and
`/dev/uinput` and `/dev/uhid` permissions are checked by `xv doctor`.
- **Done when:** this works under KWin and inside headless gamescope (GAMESCOPE.md: games read
  evdev and hidraw directly).

- **Status (2026-12-11) · Linux virtual devices and doctor checks verified.** On freya,
  the uinput backend created four real kernel gamepad nodes, removed one, restored the
  fourth, then removed all four at teardown. `xv doctor --json` reported usable
  `/dev/uinput` and permission denied on `/dev/uhid`. Reading the controllers inside
  a headless gamescope session remains open.

**P3.6 · Pads on a Windows server.**
As a player streaming from the Windows machine, pads appear as Xbox controllers (and DualSense
with P3.4).
- **Done when:** a virtual-pad driver is chosen ("Decisions"), installed by `xv server
  --install-gamepad-driver` with a clear prompt, and found by `xv doctor`.
- **Status (2026-12-11) · Implemented, live XInput verification pending.** Chose the final
  signed ViGEmBus 1.22.0 release from Nefarius. `xv server --install-gamepad-driver` asks for
  local confirmation and administrator access, then verifies the installer hash and signature.
  `xv doctor` probes the bus and shows the install command when it is absent. The Windows
  backend presents up to four Xbox 360 controllers after the existing control and gamepad
  grants, relays rumble, and releases the virtual devices at stream teardown. Native tests passed
  for confirmation, CLI parsing and Xbox report mapping. The native host reported the missing
  bus and verified the installer signature. Interactive installation, in-game enumeration and
  rumble need a desktop with ViGEmBus. DualSense remains in P3.4.
  [Verification details](docs/MATRIX.md#windows-virtual-controllers)

**P3.7 · No pads on a macOS server: said plainly.**
As a player, I'm told why a Mac can't receive controllers.
- **Why:** creating a virtual HID device on macOS needs a DriverKit extension and Apple
  entitlements. plan.md decided against a paid developer account.
- **Done when:** a Mac server refuses the `gamepad` grant with that reason. The Mac remains a
  first-class *viewer* for games.

### P4 · High refresh, high resolution

The viewer's display sets the stream: 1440p at 165 Hz on a desk monitor, 4K at 120 Hz on a TV.
Gathers PF-503.

**P4.1 · Refresh rates above 60.**
As a player with a 120, 144 or 165 Hz display, the stream runs at that rate.
- **Done when:**
  - `--fps` takes any rate the server can drive.
  - Play mode defaults to the viewer display's refresh rate.
  - The bench shows the rate held for 10 minutes on wired LAN at 1440p.

- **Status (2026-12-11) · 1440p120 negotiation verified, throughput target open.**
  `--fps` overrides the profile and `--size` sets the requested pixel limit. A live
  freya KDE loopback negotiated 2560×1440 at 120 fps and presented 791 frames in 12
  seconds (65.9 fps), with zero decode errors. Decode p50 was 13.51 ms and p95 was
  27.90 ms. This run fell short of 120 fps. The ten-minute wired-LAN run remains open.

**P4.2 · Resolution matched to the screen.**
As a player, the game renders at my display's resolution, not the server monitor's.
- **Done when:** play mode creates the virtual output (or gamescope) at the viewer's resolution
  and refresh rate, and the game's own resolution settings see it.

**P4.3 · Bitrates for 4K120.**
As a player on a 4K120 TV over wired LAN, the bitrate is high enough to look clean.
- **Done when:**
  - The adaptive bitrate's ceiling scales with pixels per second, up to 150 Mbit/s where the
    path allows.
  - FEC and pacing (PF-303, PF-402) keep loss under 0.1% at that rate.

### P5 · HDR

Games and video in HDR look as intended on HDR displays, and correct on SDR ones. Streetlight's
KWin HDR path is the start. gamescope streams stay SDR (GAMESCOPE.md).

**P5.1 · HDR from a KDE server.**
As a player, an HDR game on freya streams in HDR10.
- **Done when:**
  - xv carries Streetlight's KWin HDR capture to a 10-bit HEVC or AV1 stream with PQ transfer,
    BT.2020 primaries and mastering metadata (C3.3).
  - It is checked with an HDR test pattern.
- **Status (2026-12-11) · Implemented, live capture blocked.** xv negotiates HDR10 with a
  10-bit hardware profile on KDE when the viewer opts in. The server validates configured
  mastering metadata and passes it to Streetlight's encoder. On freya, the RX 9070 XT encoded a
  generated PQ RGB pattern to HEVC Main 10. Decoded levels matched the pattern and FFprobe
  confirmed BT.2020/PQ, mastering display metadata, MaxCLL, and MaxFALL. The xv headless
  transport check received 62 frames from a Streetlight fixture using that bitstream. SDR
  streaming still works with HDR configured. A nested KWin 6.8.3 server reached capture
  negotiation and refused the HDR request because its screencast source could not supply
  10-bit BT.2020/PQ. The live game check on freya needs a KWin source that exports that format.
  Builds used a local Streetlight override. Updating the published dependency remains open.
  See [HDR10 on KDE](docs/MATRIX.md#hdr10-on-kde).

**P5.2 · HDR from a Windows server.**
- **Done when:** Windows.Graphics.Capture in FP16 or 10-bit is encoded as HDR10 when the Windows
  desktop has HDR on.
- **Status (2026-12-11) · Implemented, live HDR capture pending.** On a selected desktop with
  Windows HDR active, xv requests FP16 scRGB from Windows Graphics Capture, converts it to
  limited-range BT.2020/PQ P010, and encodes HEVC Main 10 with the configured mastering and
  light-level metadata. Native AMD AMF encoded 30 frames of the test pattern. FFprobe verified
  HDR10 signaling and FFmpeg decoded 15 frames starting from the requested keyframe. The
  signed-in test display reported HDR off, so live HDR capture still needs a display with HDR
  enabled. The build used the local Streetlight checkout. [Verification details](docs/MATRIX.md#hdr10-on-windows)

**P5.3 · HDR viewers.**
As a viewer with an HDR display, HDR streams show in HDR.
- **Done when:** the wgpu renderer outputs an HDR surface on macOS (EDR, `CAMetalLayer` with
  extended range), Windows (scRGB or HDR10 swapchain), and KDE Plasma 6 (Wayland colour
  management).
- **Status (2026-12-11) · Implemented, live HDR verified on KDE.** `xv HOST --hdr` checks for an
  HDR surface before negotiating playback. The viewer targets Metal EDR on macOS, an HDR10 or
  scRGB DX12 swapchain on Windows, and Vulkan colour management on Wayland. On freya's
  HDR-enabled DP-3, xv presented 62 frames from the HDR10 test stream without decode errors.
  The Wayland trace confirmed that KWin accepted the BT.2020/PQ surface description. Vulkan
  and native DX12 readbacks matched the shader's PQ and scRGB expectations. The Windows test
  display had HDR off and xv refused the request before connecting. The Apple Silicon
  cross-check passed. Live Windows and macOS HDR presentation still need verification.
  [Verification details](docs/MATRIX.md#hdr-viewer-presentation)

**P5.4 · SDR viewers still look right.**
As a viewer on an SDR screen, an HDR stream is tone-mapped, not washed out.
- **Done when:** the viewer tone-maps PQ to SDR in the shader (BT.2390). Alternatively the server
  sends SDR when the viewer says it can't show HDR, which is the default. Both are checked with the
  same pattern.
- **Status (2026-12-11) · Implemented, both paths verified on KDE.** With `--hdr`, xv selects
  SDR tone mapping when its display cannot present HDR. `--hdr --tone-map` selects it explicitly.
  The shader uses BT.2390 with a 100 cd/m² SDR target and reads source luminance from HDR10
  metadata. Vulkan and native Windows DX12 readbacks reproduced the four test bars. A nested
  SDR viewer presented 61 frames of the original HDR10 pattern with zero decode errors. Using
  that same pattern on a PQ surface, an HDR-configured KDE server sent 8-bit BT.709 to a default
  SDR viewer and retained all four levels. The Apple Silicon cross-check passed.
  [Verification details](docs/MATRIX.md#hdr10-on-sdr-displays)

### P6 · Game audio

Games need surround sound, voice chat, and sound in step with the picture, at lower latency than
work mode's Wi-Fi-safe buffer. Gathers BL-110 and BL-215.

**P6.1 · Surround.**
As a player with a 5.1 or 7.1 setup, positional audio comes through.
- **Done when:** the server captures the channels the game outputs (PipeWire, WASAPI; macOS stays
  stereo), Opus multistream carries them, and the viewer plays them on a matching device or
  downmixes.
- **Status (2026-12-11) · Implemented, verified on PipeWire.** The host and viewer negotiate
  stereo, 5.1, or 7.1. In isolated PipeWire runs, all six and eight test tones reached their
  intended speakers, and a stereo sink received a two-channel downmix. The service test also
  decoded stereo with the existing single-stream Opus decoder. Windows host and viewer builds
  and their audio tests cross-compiled. Native Windows tests and a playback run on a physical
  surround endpoint remain open. Builds used the local Streetlight checkout.
  [Verification details](docs/MATRIX.md#surround-audio)

**P6.2 · A low-latency audio mode.**
As a player on wired LAN, sound lags the picture by no more than 20 ms.
- **Done when:**
  - Play mode starts BL-110's adaptive buffer at 10 ms on wired paths, with a lower ceiling.
  - Play mode uses 5 ms Opus frames.
  - A/V offset is measured as in W5.3.

**P6.3 · Voice chat.**
As a player in a party, my headset microphone reaches the game's voice chat with low delay.
- **Done when:** BL-215's microphone uses 10 ms frames in play mode, with echo cancellation off by
  default in play (headsets), and is heard in Discord on the server.

### P7 · Launch and play

Picking a game should start it, sized to the stream, and stopping should clean up. Streetlight's
app list and gamescope capture do the work; xv exposes them.

**P7.1 · Games from the command line.**
As a player, `xv play freya "Hades II"` starts the game and opens a session on it.
- **Done when:**
  - xv reads the server's app list (Streetlight docs/APPS.md).
  - `xv apps HOST [--json]` lists it.
  - Launch and stop policies are honoured.
  - The session opens in play mode (C1).

- **Status (2026-12-11) · CLI and app selection verified over loopback.** `xv apps --json`
  read the paired server's app list. `xv play` resolved an app by name, selected the play
  profile, and started the stream. An unknown name returned a usage error. The client sends
  the selected app ID through Streetlight's existing request, so the server owns the launch
  and stop policy. The loopback server announced Desktop only. A real game launch and
  stop-policy run on freya remain open.

**P7.2 · Steam's library, without typing it in.**
As a player, the server's installed Steam games appear in its app list.
- **Done when:**
  - The Linux and Windows servers read Steam's library manifests and offer each game as
    `steam://rungameid/<id>` with its name and art.
  - The list is filtered to installed games.
  - It is off for devices without the `apps` grant.
- **Status (2026-12-11) · Implemented, Linux discovery and launch dispatch verified.**
  `xv apps --json` returned 11 games from the local Steam libraries with launch and artwork
  URLs. A two-library fixture verified filtering, deduplication, and URI dispatch through
  `xv play` using a test launcher. Paired clients saw only Desktop without the `apps` grant,
  and the service rejected direct game requests after revocation. The Windows executable
  cross-built. Live Windows discovery and launch remain unverified. Builds used the local
  Streetlight checkout.
  [Verification details](docs/MATRIX.md#steam-library)

**P7.3 · Games in their own display.**
As a player streaming from freya, a game runs in its own headless gamescope at my resolution and
refresh rate, never on the PC's monitors.
- **Done when:** xv uses Streetlight's gamescope paths (GAMESCOPE.md §2, A and B), including
  libei input and the "quit Steam on the PC first" refusal, and says which path was used.
- **Status (2026-12-11) · Implemented, both gamescope paths verified with a fixture.** At
  960×540@75, the host-started and Steam-wrapper paths both streamed from headless gamescope
  and delivered a viewer key through libei. The KWin output list was unchanged throughout.
  The server reported which path it used and refused to send a launch URI when Steam was
  running without the wrapper. The Steam-wrapper run used a simulated Steam launcher.
  A game launched by the real Steam client remains unverified. Builds used
  the local Streetlight checkout. [Verification details](docs/MATRIX.md#headless-gamescope)

**P7.4 · Stop cleanly.**
As a player, leaving the stream leaves the game as the app's policy says, and the server's
monitors and resolution are restored.
- **Done when:** after 20 start/stop cycles, no virtual output, gamescope or orphan process is
  left behind.

### P8 · Couch and handheld

Play happens away from desks: a TV with a Pi 5, a Steam Deck, an iPad. Streetlight already has Pi,
iPad and Android viewers that can reach an `xv server` (plan.md). This epic makes xv's own
viewer good there, and keeps the others working.

**P8.1 · The Pi 5 on the TV.**
As a player on the TV, the Pi 5 runs xv's viewer full screen, at 4K60 HEVC, with a controller.
- **Done when:**
  - BL-111 (HEVC on the Pi) is done.
  - KMS direct presentation is used without a desktop session.
  - C5.2's controller navigation works.
  - It matches Streetlight's Pi numbers (p95 decode about 3 ms, 4K60 soak with no loss).
- **Status (2026-12-11) · Direct playback implemented, Pi verification open.** On Linux,
  `--kms` negotiates 8-bit HEVC, uses the Pi V4L2 Request decoder, and sends its NV12
  buffers directly to KMS. A QEMU VKMS guest verified linear NV12 imports, page flips
  with monotonic timestamps, and restoration of the prior display state. SDL controller
  forwarding is wired in. C5.2 verified the KMS menu through VKMS. Controller navigation
  on the physical Pi, live Pi decode and HDMI scanout, and the 4K60 soak with a measured
  decode p95 remain open. The Pi's recorded address was unreachable.
  [Verification details](docs/MATRIX.md#direct-kms-tv-playback)

**P8.2 · Steam Deck and other handhelds.**
As a player on a Steam Deck, the built-in controls are a pad on the remote machine and the screen
runs at 800p 90 Hz.
- **Done when:**
  - xv's Linux viewer runs in Game Mode as a non-Steam game, under gamescope, with the Deck's
    controls read through SDL (P3.1).
  - Suspend and resume reconnect (BL-212).

**P8.3 · Wake the PC from the couch.**
As a player, picking freya on the TV wakes it, starts Big Picture or the game, and opens the
stream.
- **Done when:** BL-213's Wake-on-LAN, P7's launch and C5's launcher chain together with one
  button, in under 30 s from a sleeping PC.
- **Status (2026-12-11) · One-button launch verified in an isolated network.** A controller
  A press on a saved host's configured game sent Wake-on-LAN, waited for the pinned server,
  and received the game's first 15 stream frames in 5.04 s. The fixture started the server
  after receiving the magic packet. A server with a different certificate was rejected.
  Physical standby-to-picture timing on freya and the TV remains open.
  [Verification details](docs/MATRIX.md#wake-and-launch)

**P8.4 · Every Streetlight viewer still works.**
As a player with the iPad or Android viewer, I can play on an `xv server`.
- **Done when:** the iPad and Android viewers pass a short checklist against `xv server` on
  freya: picture, audio, touch, pad, reconnect. Protocol changes from this backlog keep them
  working.

### P9 · Networks for play

Play suffers on networks that work fine for work. Gathers PF-303, PF-402 and PF-403 (FEC, pacing,
Wi-Fi power saving), BL-103 (fastest path) and BL-104 (`xv doctor` on the network).

**P9.1 · Bitrate adaptation tuned for play.**
As a player, a congested link lowers quality before it lowers frame rate, and recovers quickly.
- **Done when:**
  - Play mode uses delay-based adaptation (BL-110's follow-up), which reacts within 100 ms of
    queueing delay growing.
  - It holds frame rate before resolution, and resolution before dropping below a quality floor.
  - Each mode has its own tuning.

**P9.2 · Media marked for the fast queue.**
As a player on Wi-Fi, game audio and input go out in the Wi-Fi voice queue, and video in the video
queue.
- **Done when:** DSCP marking (EF for audio and input, AF41 for video) is set where the OS allows
  it. Before-and-after numbers on Wi-Fi show whether it helps; if it doesn't, it is dropped.

**P9.3 · `xv doctor --play`.**
As a player, one command tells me what holds my stream back.
- **Done when:** it checks the following, each with a fix:
  - the wired link and its speed;
  - the Wi-Fi band and channel width, and whether power saving is on;
  - the viewer display's refresh rate and VRR;
  - the server's power profile and GPU clocks under load;
  - the encoder chosen;
  - a 10 s 120 fps test stream.

### P10 · Compatibility and fair play

Some games and launchers behave differently when streamed. The user should know in advance, not
after an hour of debugging.

**P10.1 · Anti-cheat, honestly.**
As a player, xv tells me which games may refuse virtual input devices.
- **Why:** kernel anti-cheat can flag or ignore uinput, uhid and virtual Windows pads. xv will not
  try to hide its devices.
- **Done when:** `docs/GAMES.md` lists what is known per game (works, works with a pad only,
  refuses), from the dogfood log (C4.4), with a short way to add an entry.

**P10.2 · Games that read scan codes.**
As a player, games that bind keys by position (WASD on AZERTY) get the right keys.
- **Done when:** play mode sends physical key positions, which xv already does (XV-901), and the
  Windows server injects scan codes, not virtual keys. This is checked in one game per server OS.
- **Status (2026-12-11) · Physical key path verified, live OS matrix pending.** An AZERTY xv
  play viewer sent the four WASD positions to the Linux server. Its evdev reports had the
  expected press and release codes. An isolated relay fed those reports to Freedoom, whose
  recorded demo verified forward, strafe left, back and strafe right. The native Windows test
  verified scan-code records for WASD, Up Arrow, keypad 8 and right Ctrl. The Linux run used a
  relay to keep input off the active desktop. Native in-game runs on Windows and macOS and a
  Linux run through normal compositor input remain open. [Verification details](docs/MATRIX.md#physical-keys-in-games)

**P10.3 · Launchers and overlays.**
As a player, Steam, Epic and Battle.net launchers, and in-game overlays, are captured and can be
controlled.
- **Done when:** each is checked on the Windows server, including the overlay's hotkey (W4 grab).
  Problems go into docs/GAMES.md.

### P11 · Clips and stats for players

Players want to keep a great moment, or show why a stream felt bad. Extends BL-306 (screenshots
and recordings).

**P11.1 · Instant replay.**
As a player, Ctrl+Alt+Shift+R saves the last 30 seconds of the stream as an MP4.
- **Done when:**
  - The viewer keeps a ring buffer of received, already-encoded video and audio from the last
    keyframe or intra-refresh point, and remuxes it without re-encoding.
  - It costs under 1% CPU while it is armed.
  - It is off by default and needs the server's `view` grant only.
- **Status (2026-12-23) · Built, with Ctrl+Alt+Shift+I.** R already captures the pointer. A server
  sends keyframes only when asked, so an armed viewer asks for one every 10 seconds and a clip holds
  30 to 40 seconds. Arming copies no video, but its CPU use has not been measured in a live session.

**P11.2 · A session report.**
As a player after a session, `xv last` shows how it went: frame-time percentiles, worst stalls
with their causes, codec, bitrate, path and input latency.
- **Done when:** the report is written from `--stats-json` at the end of every session and kept for
  the last 20 sessions per host.
- **Status (2026-12-23) · Built, input latency left out.** Every session writes a record under the
  viewer's folder, whether or not it was started with `--stats-json`, and rewrites it every 10
  seconds so a viewer that crashes still leaves one. `xv last [HOST]`, `--list` and `--json` read
  them. Input latency needs a known picture on the server (`xv bench input`), so an ordinary
  session cannot report it. Checked on macOS over loopback with placeholder frames; a windowed
  session on a real link is still to be looked at.

---

## Order of work

Each phase ends with something usable on both days where it can.

| Phase | Epics and stories | At the end of it |
|---|---|---|
| 1. Measure | C4.1, C4.2, PF-001 to PF-005 | Every later change is a number. Play-mode latency is known, not guessed |
| 2. Play on Linux | C1.1, C1.3, P1.2, P1.4, P2.1, P2.3, P3.1 to P3.3, P3.5, P4.1, P7.1 | A game on freya, played from the MacBook with a locked mouse and a pad with rumble, at 120 Hz |
| 3. Work comfort | W1.1, W2.1, W3.1, W4.1, BL-203, BL-206, BL-208 | A full work day across freya and the Mac with no other tool |
| 4. Windows | C2, C3.1, C3.2, P3.6, P10.2 | The Windows machine as a server and a viewer, for both days |
| 5. Couch and HDR | C3.3, P5, P6.1, P7.2, P7.3, P8.1, P8.3, C5.2 | From a sleeping PC to an HDR game on the TV with one controller |
| 6. Beyond the desk | C6, W7, W9.1, P9 | From a café without a VPN; freya and the Mac as one desk |
| 7. The rest | W5, W6, W8, P8.2, P10.1, P10.3, P11, C5 | Remote apps as windows, calls, unattended machines, clips |

### Phase 1 progress

- [PF-001](backlog-performance.md#pf-001--every-stage-of-every-frame-is-timed) (2026-12-11).
  Viewer timing verified on a live KDE loopback. Host timestamps and compositor presentation
  remain open.
- [PF-002](backlog-performance.md#pf-002--repeatable-scenarios-and-a-bench-command) (2026-12-11).
  Five synthetic workloads and the comparison script verified. Per-peer CPU and GPU
  measurements remain open.
- [PF-003](backlog-performance.md#pf-003--clocks-the-two-machines-agree-on) (2026-12-11).
  Clock error measured on freya in both synthetic and separate-process loopback runs.
  The checked-in Streetlight revision still needs the clock change.
- [PF-004](backlog-performance.md#pf-004--explain-every-frame-gap) (2026-12-11).
  Frame origin and viewer gap classification verified. Capture and encode stall
  attribution remain open.
- [PF-005](backlog-performance.md#pf-005--glass-to-glass-latency) (2026-12-11).
  Ten-second camera-free run detected all 158 input-triggered markers. Actual display
  latency remains unmeasured.

### Phase 3 progress

- [BL-203](backlog.md#bl-203--crisp-text-444-and-lossless-refinement) (2026-12-11).
  Live KDE Work and Play measurement.
- [BL-206](backlog.md#bl-206--mac--linux-keyboards-just-work) (2026-12-11).
  Keyboard capture and key mapping verification.
- [BL-208](backlog.md#bl-208--clipboard-both-ways-beyond-plain-text) (2026-12-11).
  Clipboard exchange and focus controls verified between two KDE desktops.

---

## Decisions for the owner

| Question | Options | Suggested |
|---|---|---|
| Should play be a goal at all? It reverses plan.md's "v2 and later" | Yes / no | Yes, as this backlog sets out; record it in plan.md's decisions log |
| On freya, does `xv server` replace `streetlight-host` for play? | Replace it / run both on their own ports, as now | Run both until P7 and P8.4 pass, then decide on numbers |
| The Windows virtual-pad driver | ViGEmBus (retired upstream, still widely shipped) / a maintained fork / a new driver | ViGEmBus 1.22.0 for Xbox 360 emulation, downloaded only after local confirmation. [Upstream release](https://github.com/nefarius/ViGEmBus/releases/tag/v1.22.0) |
| A Windows virtual-display driver for W8.1 and P4.2 | An existing signed indirect-display driver / write one | An existing one, if its licence allows |
| macOS server: virtual pads, camera and displays that need Apple entitlements | Stay without a paid account / pay | Stay; the Mac remains a first-class viewer (P3.7) |
| How much GUI, and when | Keep CLI only through v1 / pull C5.2 forward for the TV | Keep v1 CLI only; C5 starts right after v1, controller navigation first |
| Pad input library in the viewer | SDL3 (one mapping database everywhere) / each OS's API | SDL3, unless it costs the single-binary build |
