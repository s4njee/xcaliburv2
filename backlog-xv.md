# xv app backlog: a remote desktop app on GPUI, designed like xxplorer

> **Moved (2026-12-23).** The app is called **xxvnc**. Its plan, with these stories brought up to date
> under the same IDs, and its screens are in [apps/xxvnc/](apps/xxvnc/plan.md). Work from there.
> This file is kept for its reasoning.

*Goal:* a desktop app for [xv](tools/xv/) that is as good to use as the stream is to watch. It should
open to your machines, connect with one click, and stay out of the way during a session. You can
pair, share, send files and switch between machines without a terminal, and it looks and behaves
like the rest of the suite's desktop apps.

*Design reference:* [xxplorer](xxplorer/). It is the suite's most finished GUI. It provides the
window frame, the sidebar, the header bar, list and tile views, the status bar, context menus,
themes, keyboard handling and the way the design is specified and checked (§3).

*Scope:* the app, called **xv app** below. Its binary name is decided in §9. It is written in Rust
on the same GPUI (`gpui-pre =0.3.5`) and the suite's GUI kit
[`crates/gui/blackbird`](crates/gui/blackbird/src/lib.rs). The stream, the protocol, the server
backends and the CLI stay as they are. [tools/xv/plan.md](tools/xv/plan.md),
[tools/xv/backlog.md](tools/xv/backlog.md), [tools/xv/backlog-performance.md](tools/xv/backlog-performance.md) and
[tools/xv/backlog-xv.md](tools/xv/backlog-xv.md) still own them. This backlog is the GUI from plan.md's "v2
and later", and it takes over epic C5 of tools/xv/backlog-xv.md ("The viewer as an app").

**How to read it:**

- **IDs.** An epic has an ID (`G4`) and a goal. A story has an ID (`G4.2`), a user story,
  sometimes a why, and the condition for done.
- **References.** Stories already written elsewhere are referenced, not repeated: plan.md
  (`XV-NNN`), backlog.md (`BL-NNN`), backlog-performance.md (`PF-NNN`), backlog-xv.md (`C5.1`,
  `W9.2`, `P7.1` and so on), and the root [plan.md](plan.md) (`MONO-12`, `BLACKBIRD`).
- **Priorities.** P1 means the app is not worth shipping without it, P2 completes it, and P3 is
  nice to have.
- **Sizes.** Rough proposals: S is up to a day, M a few days, L a week or more.

"Today" below was checked on 2026-12-15 by reading the source and the pinned crates. Nothing in
this backlog has been built or run yet.

---

## 1. Where things stand (2026-12-15)

| Piece | Today | What the app needs |
|---|---|---|
| Viewer window | `xv-viewer`: winit 0.30 and wgpu 31, about 7,000 lines. It decodes, presents, captures input, plays audio and draws its own session menu | The same video quality and latency, inside an app window with chrome |
| Launcher | A terminal launcher (`xv/src/launcher.rs`, crossterm) and a controller menu, both over the paired host store | A graphical home for hosts, pairing and games |
| Server control | The `xv-ctl` socket (JSON lines): status, pairing, devices, grants, kick, stop | A sharing page and a tray item that are clients of it (C5.4) |
| GPUI video | `gpui::surface()` takes only a macOS `CVPixelBuffer`. The wgpu renderer used on Linux skips surfaces ("macOS-only for video playback", `gpui-pre-wgpu-0.3.5/src/wgpu_renderer.rs`). Windows has its own DirectX renderer, not checked | Video in a GPUI window on all three platforms, or a way around it (G1) |
| GPUI wgpu version | `gpui-pre-wgpu` uses wgpu 29, while xv's viewer uses wgpu 31 | The two cannot share textures directly. One of them must move, or frames cross as DMA-BUF and IOSurface handles |
| GPUI input | No pointer lock or confinement, no keyboard-shortcut inhibit, and `Keystroke` carries the key's character, not its physical code | Physical key codes, a locked pointer for games, and Alt+Tab or Super going to the remote machine |
| Build graph | xv cannot build with GPUI in one graph: `streetlight-host` turns on ashpd's `tokio` backend and GPUI its `async-io` one (MONO-12) | An app that does not link `streetlight-host`, or MONO-12 done |
| Kit | Blackbird: five themes plus System, client-side decorations, scale, fonts, widgets, a per-app accent (amber, red, indigo) | A new accent for xv, and the kit's tokens readable without GPUI (G0.4) |

### 1.1 What this means for the shape of the app

GPUI cannot show the stream today, nor capture input the way a remote desktop must. So the first
epic (G1) is a measured decision between two shapes:

- **A. Everything in GPUI.** Patch GPUI the way xxplorer already patches `gpui-pre-linux` for
  drag and drop. The patches would add an external video surface on Linux and Windows, pointer
  lock, shortcut inhibit and physical key codes, on three platforms.
- **B. A GPUI app with a separate session process.** The app is GPUI. Each session is today's
  `xv-viewer` in its own process, started and driven by the app over a pipe. The viewer draws its
  in-session chrome itself, with Blackbird's tokens. A crash in a session cannot take down the
  app, and the app never links Streetlight's host crates, so MONO-12 does not block it.

**Suggested:** build B first, because it ships the app without risking the stream. Run A's spike
in parallel, and move the session into GPUI only if it meets G1's bar on all three platforms.

---

## 2. The bar

Measured on the home machines: freya (KDE Wayland, Radeon RX 9070 XT), the MacBook Pro and the
Windows machine. The release must not make any of these worse than the `xv HOST` command line.

| Measure | Target |
|---|---|
| Latency the app adds to a session | 0 ms at p50, 0.5 ms or less at p95 (PF-001 stage timing, PF-005 glass to glass) |
| Frames dropped by the app | None at 4K60 and 1440p120 on freya, at the viewer's refresh rate |
| From a click on a host to the first frame | No more than 50 ms over `xv HOST` |
| Cold start to the host list | 300 ms or less, with 50 saved hosts |
| Scrolling and resizing | At the display's refresh rate (xxplorer's `uniform_list` bar: 144 Hz) |
| Idle, no session, window in the background | No CPU use between mDNS and status updates |
| Memory with no session | 150 MB or less |
| Accessibility | Every control reachable by keyboard and named for screen readers (AccessKit), WCAG AA text in every theme |
| Fractional scaling | Crisp at 1.25, 1.5 and 2.0 on KWin, and Retina on macOS |

---

## 3. What to take from xxplorer

xxplorer's [plan.md](xxplorer/plan.md) §2.2 and §3 is the reference. Its rules apply here as
written:

- **The design is checked in and is the spec.** HTML mockups with inline styles, one file per
  screen, plus the tokens (`xxplorer/design/*.dc.html`, `mkit-tokens.json`). The xv app gets its
  own `xv/design/` the same way (G0.2) before any screen is built. Don't invent chrome.
- **The window.** Client-side decorations with Blackbird's frame (`blackbird::csd`). A sidebar
  of 220 px, resizable from 180 to 360. A header bar of at least 48 px with the window controls on
  the right. A 28 px status bar in muted 12 px text with mono, tabular numbers.
- **Rows and tiles.** 32 px rows with a 2 px inset bar for the selection, a sortable column
  header, and `uniform_list` with `w_full()` rows. Tiles in a `minmax(112px, 1fr)` grid, with a
  zoom slider.
- **Menus and keys.** Context menus 260 px wide, with icons and key hints. Every action has a
  shortcut and a menu entry. The focus ring is 3 px.
- **Themes.** The five Blackbird themes plus System, picked in Settings or with a config key and
  an environment variable, as in [docs/themes.md](docs/themes.md). Colours come only from the
  palette.
- **GPUI facts already learned.** Never set a hover style twice, use `cx.open_url` for activation
  tokens, and drive spinners with `cx.on_next_frame` (xxplorer plan.md §2.2).
- **Proof.** GPUI `test-support` tests for views, and a headless screenshot script per theme like
  `xxplorer/scripts/e2e/blackbird-themes.sh`.

**Mapped to the xv app:**

| xxplorer | xv app |
|---|---|
| Places and Devices in the sidebar | Machines (saved), Nearby (mDNS), Sharing (this machine), Games, Transfers |
| A folder's listing | The machines in a group: list view or live tiles |
| The column view's preview pane | A machine's detail pane: state, route, displays, grants, actions |
| Breadcrumb | The current group or machine, and the session's display |
| Connect to Server (`design/ConnectToServer.dc.html`) | Add a machine: address, `user@host` over ssh, or xsh name |
| My Computer (`design/MyComputer.dc.html`) | This machine: sharing state, who is connected, grants |
| The job bar in the status bar | File transfers and wake requests |
| Tabs and split view (xxplorer M3) | Sessions in tabs, two sessions side by side (W9.2) |

---

## 4. The epics

| Epic | What | Priority | Size |
|---|---|---|---|
| G0 | Groundwork: crate, design canvas, accent, identity, checks | P1 | M |
| G1 | The session surface: video and input, decided by measurement | P1 | L |
| G2 | Home: your machines, nearby machines, one click to connect | P1 | L |
| G3 | Pairing and trust without a terminal | P1 | M |
| G4 | The session window and its chrome | P1 | L |
| G5 | Several machines: tabs, split view, a wall | P2 | L |
| G6 | Files and clipboard you can see | P2 | M |
| G7 | Sharing this machine: the sharing page and the tray | P1 | M |
| G8 | Play: games, the controller and the TV | P2 | L |
| G9 | Settings and per-machine profiles | P2 | M |
| G10 | macOS and Windows | P2 | L |
| G11 | Quality: accessibility, speed, tests, docs | P1 | M |

```
G0 ── G1 ──┬── G4 ── G5
           │         └─ G6
G0 ── G2 ──┼── G3
           ├── G7
           ├── G8
           └── G9
G10 after G4 on Linux; G11 runs alongside everything
```

---

## 5. Foundations

### G0 · Groundwork

**G0.1 · A crate that can build.** (S)
As a developer, `cargo build -p xv-app` builds the app on Linux.
- **Why:** MONO-12 keeps xv out of a graph with GPUI. Under shape B the app needs only `xv-ctl`,
  the host store and discovery, not `streetlight-host`.
- **Done when:**
  - `xv/crates/xv-app` is the only xv crate that depends on GPUI or Blackbird.
  - The parts of the `xv` crate that the app needs (saved hosts, mDNS discovery, Wake-on-LAN,
    config) move into a library crate that pulls in no Streetlight host crate.
  - `cargo tree -p xv-app -i streetlight-host` prints nothing.

**G0.2 · A design canvas.** (M)
As the owner, I can open the app's screens as mockups and approve them before they are built.
- **Done when:**
  - `xv/design/` holds one `.dc.html` per screen: Home (list and tiles), machine detail, Add a
    machine, pairing, session window (windowed, fullscreen with the bar revealed, stats open),
    sharing page, tray menu, games, settings, plus a `canvas.json` and the tokens.
  - Every number in G2–G9 comes from those files, as xxplorer plan.md §3 does.
  - The canvas is drawn in Blackbird dark first, then checked in the other four themes.

**G0.3 · xv's accent.** (S)
As a user, the xv app is told apart from xxplorer (amber), xxtract (red) and xxbackup (indigo)
at a glance.
- **Done when:** `blackbird::theme::Accent` has an xv variant (teal is suggested, §9). The kit's
  WCAG AA test passes for it in Blackbird dark and light.

**G0.4 · Blackbird's tokens without GPUI.** (S)
As a developer, the session process (shape B) paints its chrome with the same colours, sizes and
fonts as the app.
- **Done when:** the palette, sizes and font names are readable from a module or crate that does
  not depend on GPUI, and `xv-viewer` uses it. A test checks the two agree.

**G0.5 · Identity and install.** (S)
As a user, the app has a name, an icon and a launcher entry, and opens from the desktop menu.
- **Done when:** a `.desktop` file and icons on Linux (as in `xxplorer/assets/`), an app bundle
  on macOS (self-signed, per xv's 2026-12-08 decision), a Start menu entry on Windows, and an
  install script like `xxplorer/scripts/install-local.sh`.

**G0.6 · Screenshot checks per theme.** (S)
As a developer, one script renders every screen in every theme on a private headless desktop and
saves the images.
- **Done when:** `xv/scripts/e2e/app-themes.sh` works like `blackbird-themes.sh`, against xv's
  fake server (`xv-server/src/fake.rs`) so that no real machine is needed.

### G1 · The session surface

The decision that shapes everything else (§1.1). Each spike writes `tools/xv/spikes/<name>/RESULTS.md`
with numbers, following xxplorer's spike rule.

**G1.1 · Spike: video inside a GPUI window.** (L)
As the owner, I know what shape A costs before choosing it.
- **Done when:**
  - A patched `gpui-pre-wgpu` paints an external NV12 or P010 texture as a surface element on
    KDE Wayland, fed by xv's decoder without a copy through the CPU.
  - The wgpu version gap (29 against 31) is solved by moving one side, or the frame crosses as a
    DMA-BUF, and the spike says which.
  - It reports added latency, dropped frames and GPU time at 4K60 and 1440p120 against `xv HOST`
    with PF-001's timing.
  - It says whether video frames can be presented without waiting for GPUI's UI frames (PF-202's
    tearing-allowed present in play mode).
  - It notes what the same would take on macOS (`CVPixelBuffer` surfaces exist) and Windows
    (the DirectX renderer).

**G1.2 · Spike: input that a remote desktop needs, in GPUI.** (M)
As the owner, I know whether GPUI can capture input as well as winit does today.
- **Done when:** a patched GPUI on KDE Wayland gives physical key codes, locks and hides the
  pointer with relative motion (`zwp_pointer_constraints_v1`, `zwp_relative_pointer_v1`), and
  inhibits compositor shortcuts (`zwp_keyboard_shortcuts_inhibit_v1`), so that BL-206, P2 and W4
  still pass. It lists the same work for macOS and Windows.

**G1.3 · Spike: the session as a separate process.** (M)
As the owner, I know shape B adds no latency and feels like one app.
- **Done when:**
  - The app starts `xv-viewer` in its own process for a host, with a JSON-lines pipe for
    commands (display, scale, mode, view only, mute, disconnect) and events (state, stats,
    reconnecting, closed).
  - Latency and frame drops are unchanged from `xv HOST`, because the video path is identical.
  - On KDE the session window opens on the app's screen, raises with the app and carries the
    app's icon and app ID. On macOS it shows in the app's Dock entry.

**G1.5 · Spike: the session window in Qt 6.** (M)
As the owner, I know whether a toolkit that can draw its own GPU textures avoids GPUI's gaps.
- **Status (2026-12-15) · Spiked on Linux.** [tools/xv/spikes/qt6-video](tools/xv/spikes/qt6-video/RESULTS.md):
  a `QQuickRhiItem` draws VA-API frames inside the Qt Quick scene, with xxplorer's Dark theme
  around and over it. Zero-copy through EGL dmabuf import halved 4K decode time (6.2 against
  11.4 ms) and Qt's own work was 0.07 ms a frame. Pointer lock, relative motion, Alt+Tab and
  Super and evdev key codes worked in a private KWin with no patch to Qt. On the real 144 Hz
  monitor (2026-12-20) the window kept 144 Hz and zero-copy decoded every frame of 1440p144 and
  4K60. Zero-copy on Vulkan works too (2026-12-21): the same pixels as the copy path, and the
  same speed as OpenGL. Open: Rust integration, macOS and Windows.

**G1.4 · Decide and record.** (S)
As the owner, the choice and its numbers are written down.
- **Done when:** a row in tools/xv/plan.md's decisions log names shape A or B, links the spikes'
  results, and says what would reopen the question.

---

## 6. The app

### G2 · Home: your machines

**G2.1 · The home window.** (M)
As a user, opening the app shows my machines, laid out like xxplorer.
- **Done when:**
  - The sidebar has **Machines**, with saved hosts and their groups, **Nearby** for discovered
    hosts not yet paired, **This machine** (G7), **Games** (G8) and **Transfers** (G6).
  - The header bar has the current group, a view switcher (list, tiles), a search field
    ("Search machines", Ctrl+F) and a menu.
  - The status bar says how many machines are online and whether this machine is sharing.
  - It lists the same hosts as `xv hosts --json` and `xv list --json`, and keeps no state of its
    own (C5.1).

**G2.2 · List view.** (S)
As a user with many machines, I can sort and scan them in rows.
- **Done when:** columns Name, State (online, asleep, in use, offline, with a status dot), OS,
  Route (LAN, xsh, relay, from BL-103), Latency, and Last connected. Columns sort, resize and can
  be hidden, as in xxplorer.

**G2.3 · Tiles with a live picture.** (M)
As a user, each machine's tile shows what is on its screen, so I can find the right one by
looking.
- **Done when:**
  - A tile shows the last frame from that machine's most recent session. If the machine allows
    previews, a picture at one frame every ten seconds, which costs the host less than 1% of a
    core.
  - Tiles zoom from 112 to 320 px.
  - Machines that allow no previews show their OS icon.

**G2.4 · The detail pane.** (S)
As a user, selecting a machine shows everything about it, as xxplorer's preview pane does for a
file.
- **Done when:** the pane shows name, state, OS, address and route, displays (count and
  resolution), codecs it can encode, this device's grants there, and the last session. Its
  actions are **Connect** (primary), **Wake**, **View only**, **Send files…**, and **Open a shell**
  (through xsh, when the host is in hosts.toml).

**G2.5 · Connect in one action.** (S)
As a user, double-click, Enter or the Connect button opens a session, and the app shows each
step until the first frame.
- **Done when:** connecting shows Waking, Reaching (route), Pairing if needed (G3) and Starting
  stream inline, never as a modal. A failure says what failed and offers the fix, using
  `xv doctor`'s checks (BL-104).

**G2.6 · Add a machine.** (S)
As a user, I can add a machine that is not discovered, like xxplorer's Connect to Server.
- **Done when:** one field takes `host`, `host:port`, `user@host` (starts the server over ssh,
  like `xv ssh`), or a name from hosts.toml. Recent addresses are offered, and the result is
  saved as with `xv hosts`.

**G2.7 · Wake a sleeping machine.** (S)
As a user, a sleeping machine shows as asleep, and Connect wakes it first (BL-213).
- **Done when:** the tile shows "Waking…" with elapsed time, and the session starts when the host
  answers, within the same timeout as `xv wake`.

**G2.8 · Context menu and keys.** (S)
As a user, right-clicking a machine offers Connect, Connect view only, Wake, Send files…, Rename
(F2), Copy address, Forget… (danger colour) and Properties (Alt+Enter), each with its key.
- **Done when:** the menu matches xxplorer's spec (§3), and every item also works from the
  keyboard on a selected machine.

### G3 · Pairing and trust

**G3.1 · Pair with a PIN.** (S)
As a user connecting to a new machine, the app shows the PIN to type on the other side, or asks
for the PIN the other side shows, as `xv` does today (plan.md E3).
- **Done when:** both directions work in the app, the host's fingerprint is shown, and a wrong
  PIN says how many tries are left.

**G3.2 · What this device may do there.** (S)
As a user, I can see and change the grants this device holds on each machine: view, control,
gamepad, audio, clipboard, files, chat, apps, wake and curtain (`xv server allow`).
- **Done when:** the detail pane lists the grants. A change that the host must approve says so
  and shows the request's state.

**G3.3 · Approve a connection on this machine.** (S)
As the owner of this machine, a connection request appears as a desktop notification with
Approve and Deny, and as a banner in the app (BL-211, BL-214).
- **Done when:** approving or denying from the notification works without opening the app, and
  the choice reaches the server through `xv-ctl`.

**G3.4 · Devices and revoking.** (S)
As the owner, the Sharing page lists paired devices with their grants and last use, and I can
revoke one.
- **Done when:** it matches `xv server devices --json`, and revoking ends that device's session.

### G4 · The session window

**G4.1 · A session window with Blackbird chrome.** (L)
As a user, a session window has a slim header bar with the machine's name and the session
controls, and the remote desktop fills the rest.
- **Done when:**
  - The header bar holds a display picker (1, 2, 3, All, or each display in its own window from
    BL-205), scaling (Fit, 1:1, Fill),
    mode (Work or Play, C1), view only, keyboard grab, clipboard state, Send files…, mute, stats
    and Disconnect. Each control also has its Ctrl+Alt+Shift shortcut (plan.md).
  - The window can be sized to the remote display's exact pixels at the current scale (BL-204).
  - The chrome uses the app's theme and accent, under either shape (G0.4).

**G4.2 · Fullscreen that stays out of the way.** (S)
As a user in fullscreen, the header bar hides, and comes back when I rest the pointer at the
top edge or press the menu shortcut.
- **Done when:** in fullscreen with the keyboard grabbed, only the shortcut reveals the bar, so
  that games and edge-of-screen menus on the remote machine are not disturbed.

**G4.3 · A stats panel.** (S)
As a user, a toggle shows the stream's numbers over the video, laid out as densely as xtop.
- **Done when:** the panel shows codec, resolution and fps, bitrate, round trip, decode and
  present time, loss and FEC repairs, route, and dropped frames, in mono tabular numbers, with a
  short graph of frame time. It replaces printing stats to the terminal (BL-210). It costs under
  0.1 ms a frame.

**G4.4 · Reconnecting is shown, not modal.** (S)
As a user whose network dropped, the last frame stays on screen, dimmed, with "Reconnecting…"
and a Cancel button, and the session resumes in place (BL-101).
- **Done when:** a reconnect keeps the window, its size and its tab, and input is held back until
  video resumes.

**G4.5 · Keyboard grab is always visible.** (S)
As a user, I can always tell whether my keys go to the remote machine.
- **Done when:** the header bar shows a grab indicator in the accent colour. When the grab is on
  and the bar is hidden, a 2 px accent line runs along the top edge, which can be switched off.

### G5 · Several machines

**G5.1 · Sessions in tabs.** (M)
As a user, several sessions can live in one window as tabs, like xxplorer's tabs (W9.2).
- **Done when:** Ctrl+Alt+Shift+1–9 picks a tab. Background tabs keep a 1 fps thumbnail and resume
  at full rate with one keyframe. A tab can be dragged out to its own window.

**G5.2 · Two sessions side by side.** (M)
As a user, I can split the window and watch a build on freya while I work on the Mac.
- **Done when:** a split shows two sessions. Input goes to the one under the pointer, or the one
  with focus when the keyboard is grabbed. Both run at full rate when the GPU and network allow,
  and the second drops to a lower rate when they don't, with the panel saying so.

**G5.3 · A wall of machines.** (M)
As a user, a tile view of all machines with live pictures lets me watch them at once (BL-301).
- **Done when:** the wall shows up to nine live tiles at 1 to 5 fps each, and clicking one opens
  it at full rate.

**G5.4 · Copy between two remote machines.** (S)
As a user with two sessions open, copying in one and pasting in the other works (W9.3).
- **Done when:** the app passes clipboard between its sessions, respecting each device's
  `clipboard` grant.

### G6 · Files and clipboard

**G6.1 · Drop files on a session.** (S)
As a user, dragging files from xxplorer, Dolphin or Finder onto a session sends them (BL-209).
- **Done when:** a drop sends the files to the remote machine's Downloads folder, or to the folder
  under the pointer where the server can tell. On Linux it reuses xxplorer's Wayland drag-and-drop
  patches.

**G6.2 · A transfers page.** (S)
As a user, file transfers in either direction show in Transfers, with progress, speed, pause and
cancel, using the same job widget as xxplorer and xxtract.
- **Done when:** the status bar shows a running transfer inline, and finished ones stay in the
  list until cleared.

**G6.3 · Clipboard you can see.** (S)
As a user, I can see whether the clipboard is shared in this session and what type was last
passed (text, image, files), and turn it off for a session (BL-208).
- **Done when:** the header bar's clipboard control shows the state, and turning it off is per
  session and does not change the grant.

**G6.4 · Folders through xs.** (P3, M)
As a user, dropping a folder sends it with xs-rs instead of the session's channel when both
machines have xs, for speed and resume.
- **Done when:** the choice is automatic, shown in the transfer's row, and either path delivers
  identical files.

### G7 · Sharing this machine

**G7.1 · The Sharing page.** (M)
As the owner of this machine, one page shows whether it is shared, on which port and routes, who
is connected, in which mode, and with which grants. It is like xxplorer's My Computer.
- **Done when:** the page is a client of `xv-ctl` with no logic of its own. It can start and stop
  sharing, kick the session, and pause input, and it matches `xv server status --json`.

**G7.2 · A tray item.** (M)
As the owner, a tray icon on KDE or a menu-bar item on macOS shows when someone is connected and
offers Approve, Deny, Kick and Pause sharing (C5.4).
- **Done when:** the icon changes when a session is active. The tray works when the app window is
  closed, as its own small process, and is a client of `xv-ctl`.

**G7.3 · Start sharing at sign-in.** (S)
As the owner, a switch on the Sharing page installs or removes the sign-in agent (a systemd user
unit, a launchd agent or a logon task).
- **Done when:** the switch drives `xv server agent install|uninstall|status` from plan.md's CLI,
  which does not exist yet and is built first (plan.md E12). Turning it on asks for nothing the
  CLI would not.

**G7.4 · Privacy while shared.** (P3, S)
As the owner, the Sharing page offers the privacy curtain and screen blanking where the backend
has them (W7).
- **Done when:** the controls appear only where the server reports the feature.

### G8 · Play

**G8.1 · A games library.** (M)
As a player, Games shows each machine's app list (P7) as large tiles with cover art, and one
click wakes the machine and starts the game in play mode.
- **Done when:** the list matches `xv apps --json` per host. Art comes from the app list or Steam's
  library cache on the host, with a plain tile when there is none.

**G8.2 · The whole app works with a controller.** (M)
As a player at a desk, I can move through Home, Games and the session menu with only a
controller, as the terminal launcher already allows (C5.2).
- **Done when:** the D-pad moves focus, A activates, B goes back, and Guide + Start opens the
  session menu, with the same `menu_buttons` and `menu_hold_ms` keys. Focus is always visible.

**G8.3 · Big-screen mode.** (P3, M)
As a player on a TV, a 10-foot layout scales the app up and shows only Machines, Games and
Settings.
- **Done when:** the layout uses Blackbird's UI scale. The Pi 5 keeps its direct KMS viewer, since
  GPUI is not a target there (§9).

### G9 · Settings

**G9.1 · A settings window.** (M)
As a user, Settings has Appearance (theme, accent strength, scale), Sessions (codec, bitrate,
fps, scaling, audio devices), Keyboard (shortcuts, Mac and Linux key mapping from BL-206),
Controller, Sharing, and Advanced. It is laid out like xxplorer's settings.
- **Done when:** every setting maps to a key in xv's `config.toml`, and the window adds no
  setting that has none (C5.3's rule). Editing the file by hand updates the window live.

**G9.2 · Per-machine profiles.** (S)
As a user, a machine can override the session defaults, for example 4:4:4 and 1:1 for freya,
and play mode for the Windows machine (BL-202).
- **Done when:** the detail pane's "Profile" opens the overrides, stored where `xv` reads them.

**G9.3 · Shortcuts you can change.** (S)
As a user, I can rebind the Ctrl+Alt+Shift shortcuts, and the app refuses a binding that would
stop the remote machine from receiving a key it needs.
- **Done when:** the editor warns about conflicts, and the session process reads the same
  bindings.

---

## 7. Platforms

### G10 · macOS and Windows

**G10.1 · macOS.** (L)
As a Mac user, the app looks like a Mac app in the Light and Dark themes, with the menu bar, Dock
menu (recent machines), and ⌘ shortcuts.
- **Done when:** it follows `docs/legacy/xxplorer/backlog-mac.md`'s rules for the native look. The session's
  shape (G1) works on macOS, and the menu-bar item (G7.2) replaces the tray.

**G10.2 · Windows.** (L)
As a Windows user, the app runs with GPUI's Windows backend, a tray icon, and a Start menu entry
(G0.5).
- **Done when:** sessions to and from Windows work once xv's Windows server and viewer exist
  (plan.md M3, C2). It follows `docs/legacy/xxplorer/backlog-windows.md` where it applies.

**G10.3 · X11 and other Linux desktops.** (P3, M)
As a user on GNOME or an X11 session, the app runs, with features that need KDE hidden rather
than broken.
- **Done when:** a headless GNOME and an X11 run of G0.6 pass.

---

## 8. Quality

### G11 · Accessibility, speed, tests and docs

**G11.1 · Accessible.** (M)
As a user of a screen reader or the keyboard alone, every screen can be used.
- **Done when:** every control has an AccessKit role and label (as xxplorer sets them), tab order
  follows the layout, and high contrast passes the kit's checks. A session announces "Connected
  to freya" and its state changes.

**G11.2 · Measured against the bar.** (M)
As the owner, §2's numbers are measured, not assumed, and a change that breaks one is caught.
- **Done when:** a bench script reports each number of §2 against `xv HOST`. The latency and
  dropped-frame checks run on every release, using PF-001 and PF-002.

**G11.3 · Tests that don't need a real machine.** (M)
As a developer, views, connect flows, pairing and reconnects are tested against xv's fake server.
- **Done when:** GPUI `test-support` tests cover each screen's states (empty, loading, error,
  full), and the screenshot script (G0.6) runs in CI.

**G11.4 · Logs and crash reports.** (S)
As a user hit by a bug, "Copy diagnostics" in the menu copies the app's and the session's logs,
versions, GPU and route, with addresses and names of other machines removed.
- **Done when:** a session crash under shape B leaves the app running, says what happened, and
  offers to reconnect.

**G11.5 · Docs.** (S)
As a user, the README, a man page and the suite's docs cover the app, with screenshots from G0.6.
- **Done when:** the xv README has an "App" section, and [backlog-LLM.md](backlog-LLM.md)'s rule
  applies: every action in the app is also reachable from the CLI, and the docs say which
  command.

---

## 9. Decisions for the owner

| Question | Options | Suggested |
|---|---|---|
| Where the session lives (G1) | A: all in GPUI, with patches on three platforms / B: GPUI app with a separate session process | B first, A only if G1.1 and G1.2 meet §2's bar on all three platforms |
| The toolkit | GPUI, as xxplorer / Qt 6, which can show the video in the window (G1.5) | Decide after the Qt spike's last open item on Linux, Rust integration (the 144 Hz run and Vulkan zero-copy passed, 2026-12-21) |
| The app's binary name | `xxv`, after xxplorer and xxtract / `xv-app` / bare `xv` opens the app when not started from a terminal | `xxv` for the binary. Bare `xv` from a desktop launcher opens it too |
| xv's accent | Teal / cyan / green | Teal, unless the AA test fails; green reads as a status colour |
| The default theme | Blackbird dark, as in xxtract / System, as in xxplorer | System, as in xxplorer: the app sits beside the desktop all day |
| Live previews on tiles (G2.3) | Off / on for this user's own machines / on everywhere | On for machines that grant it, off by default for new pairings |
| Raspberry Pi 5 | Run the app there too / keep the direct KMS viewer and terminal launcher | Keep the KMS viewer. It already works with a controller (C5.2) |
| When to start | Before xv v1 / right after v1 | G0 and the G1 spikes now, because they only measure. The app after v1, as tools/xv/plan.md says |

---

## 10. Order of work

| Phase | Stories | At the end of it |
|---|---|---|
| 1. Decide | G0.1, G0.2, G0.3, G1.1–G1.4 | The canvas is approved and the session's shape is chosen on numbers |
| 2. A home | G0.4–G0.6, G2.1–G2.5, G3.1, G4.1, G4.2, G11.3 | Open the app, click freya, work in a themed session window |
| 3. Daily driver on Linux | G2.6–G2.8, G3.2–G3.4, G4.3–G4.5, G6.1–G6.3, G7.1–G7.3, G9.1, G11.1, G11.2 | A full work day on KDE without the terminal |
| 4. Several machines and play | G5, G8.1, G8.2, G9.2, G9.3 | Tabs, split view, and a game started from the library with a controller |
| 5. Everywhere | G10.1, G10.2, G11.4, G11.5 | The same app on the Mac and Windows |
| 6. The rest | G2.3's previews, G6.4, G7.4, G8.3, G10.3 | Live tiles, xs for folders, big-screen mode |
