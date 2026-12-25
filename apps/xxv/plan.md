# xxv: plan

**Goal.** A desktop app for [xv](../../tools/xv/), the suite's remote desktop, that is as good to use
as the stream is to watch. It opens to your machines, connects with one click and stays out of
the way during a session. Pairing, sharing, sending files and switching machines need no terminal.
It looks and works like [xxplorer](../../xxplorer/).

**Status (2026-12-24).** The machine home combines saved and nearby machines, opens sessions
from the list or Add, and keeps private last-frame pictures. The Sharing page manages local
sharing and paired devices. Games lists paired hosts' catalogs and launches a play session. The [G1 spike](spikes/session-process/RESULTS.md) passed
against a fake server on macOS and Linux. Real-machine timing and KDE task-switcher grouping
remain open.

This plan replaces the root [backlog-xv.md](../../backlog-xv.md) as the place to work from. It keeps
that file's story IDs. Stories marked **new** were added here.

**The name.** xxv is the app for `xv`, as `xxdu` is for `xdu`. It was called xxvnc for a day, in the
first drafts. It speaks xv's own protocol, not VNC.

---

## 0. Quick start

| What | Where |
|---|---|
| Rules for working here | [AGENTS.md](AGENTS.md), and the suite's [AGENTS.md](../../AGENTS.md) |
| The screens, and how to read them | [design/README.md](design/README.md), rendered in `design/png/` |
| xxplorer's design, to copy from | `design/reference/` |
| The GUI kit | `crates/gui/blackbird/src/` |
| A finished app on the same kit | `xxplorer/crates/xx-ui/`, `xxplorer/crates/xxplorer/`, `apps/xxtract/` |
| xv | `tools/xv/`: `README.md`, `plan.md`, `backlog.md` (BL), `backlog-performance.md` (PF), `backlog-xv.md` (C, P, W) |
| What to do next | §8 |

Do these first, in order:

1. Open `design/png/Main.png`, `Session.png` and `Sharing.png`, then read `design/README.md`.
2. Read §3. It says what xv can and cannot do today, which shapes most stories.
3. Check the current work in §8.

Run `just run` here to open xxv. With `xv` on `PATH`, choose a machine or use Add to enter an
address. Run `just run HOST` to open a session directly. Add `--invited` to join with an invitation. Open
Appearance with `just run --settings` or set it from a shell with
`just run appearance --theme blackbird --background red`.
On Linux, `scripts/install-local.sh` installs the release build and desktop launcher for the current
user.

GPUI and the kit are pinned in the root `Cargo.toml` (`gpui-pre =0.3.5`, mkit by revision). Use
those pins. GPUI facts already learned the hard way are in
`design/reference/xxplorer-design-spec.md`.

**How stories are written.** Each has an ID, a user story and a condition for done. P1 means the
app is not worth shipping without it, P2 completes it, P3 is nice to have. S is up to a day of
a developer's work, M a few days, L a week or more. **Needs xv** marks a story that changes
`tools/xv` too.

---

## 1. The bar

Measured on real machines: a KDE Wayland desktop, a MacBook Pro and a Windows PC. Nothing may be
worse than running `xv HOST`.

| Measure | Target |
|---|---|
| Latency the app adds to a session | 0 ms at p50, 0.5 ms or less at p95 |
| Frames dropped because of the app | None at 4K60 and 1440p120 |
| From clicking Connect to the first frame | At most 50 ms more than `xv HOST` |
| Cold start to the machine list | 300 ms or less, with 50 saved machines |
| Scrolling and resizing | At the display's refresh rate, up to 144 Hz |
| No session, window in the background | No CPU use between status updates |
| Memory with no session | 150 MB or less |
| Accessibility | Every control works by keyboard and has a name for screen readers; text is WCAG AA in every theme |
| Scaling | Sharp at 1.25, 1.5 and 2.0 on KWin, and on Retina |

---

## 2. The shape of the app

GPUI cannot show the stream today. On Linux and Windows it has no way to draw an external video
texture, and it offers no pointer lock, no way to keep the desktop from taking shortcuts, and no
physical key codes. There are two ways round this:

- **A. Everything in GPUI**, with patches to it on three platforms.
- **B. A GPUI app, with each session in its own process.** The session is today's `xv HOST`, which
  the app starts and drives over a pipe. The session draws its own bar and menu in the kit's
  colours.

**This plan builds B.** It keeps the existing stream path, a crash in a session leaves the app
running, and the app does not link xv's server code, which cannot build in one graph with
GPUI (root plan.md, MONO-12). Reopen the choice if B misses the streaming targets in §1 on the
reference machines or cannot do sessions in tabs well (G5).
The owner chose B on 2026-12-23 (§10).

```
┌────────────────────────┐   JSON lines (stdin/stdout)   ┌──────────────────────┐
│ xxv (GPUI)           │ ────── commands ───────────▶  │ xv HOST              │  one per session
│  machines, sharing,    │ ◀───── events ──────────────  │  video, sound, input │  its own window
│  transfers, settings   │                               └──────────────────────┘
│                        │   xv … --json                 ┌──────────────────────┐
│ xxv-core (headless)  │ ───────────────────────────▶  │ xv list, hosts, last │
│  state, xv client      │                               └──────────────────────┘
│                        │   xv-ctl socket               ┌──────────────────────┐
│                        │ ◀──────────────────────────▶  │ xv server            │  this computer
└────────────────────────┘                               └──────────────────────┘
```

| Crate | What | May depend on |
|---|---|---|
| `apps/xxv/crates/xxv-core` | Machines, sessions, sharing and transfers as plain state; runs `xv`, reads its JSON, talks to `xv-ctl` | `xv-ctl`, serde. No GUI, no Streetlight |
| `apps/xxv/crates/xxv` | The app and the tray item | `xxv-core`, GPUI, mkit, `crates/gui/blackbird` |

Asking the `xv` command rather than linking its crate costs a process per question and buys a
clean build. It also keeps the suite's rule that everything in an app is reachable from the command
line. If it misses the 300 ms start, move the saved-host code into a small library instead, and
record that in §10.

---

## 3. What xv offers today

Read from the source on 2026-12-23. Check it again before you rely on a detail.

### 3.1 Ready to use

| Need | How |
|---|---|
| Saved machines | `xv hosts --json`: name, address, fingerprint, last used. Also `hosts rename`, `set-address`, `forget`, `show` |
| Machines nearby | `xv list --wait SECONDS --json`: name, addresses, kind, version, whether paired |
| The last session | `xv last HOST --json`: route, codec, size, fps, length, mode, how it ended |
| Last picture | `xv HOST --save-last-frame`. `xv hosts --json` includes the picture when there is one. |
| Drive a running session | `xv connect --session-pipe -- HOST`. See the [versioned session protocol](../../tools/xv/docs/session-pipe.md). |
| Is something wrong | `xv doctor HOST --json --no-stream` (without `--no-stream` it takes over the session) |
| Wake | `xv wake HOST` |
| Games | `xv apps HOST --json --paired-only`, `xv play --session-pipe HOST APP`. The optional `--artwork-dir` retrieves covers from the paired host. |
| Start sharing over SSH, no PIN | `xv ssh user@host` |
| Files | `xv send`, `recv`, and `cp`, `ls`, `get` on the shared folder. Each opens a connection of its own |
| A picture of a screen | `xv shot HOST FILE.png`. It takes the server's one session |
| Sharing | `xv server start\|stop\|pause\|resume`, `xv server events --json`, and `xv-ctl` for `Status`, `Pair`, `Refuse`, `Invite`, `CancelInvite`, `Devices`, `Grant`, `Revoke`, `FilesStatus`, `FilesOffer`, `FilesApprove`, `Kick`, `Stop` |
| Who connected | `xv server log --json`, 90 days |
| Permissions | view, control, gamepad, audio, clipboard, files, open, chat, apps, wake, curtain, microphone. `all` leaves out the microphone |

### 3.2 How pairing works

The **viewer** shows a four-digit PIN and it is typed on the **server**. A guest does the reverse: the
owner runs `xv server invite`, and the guest types that PIN after `xv HOST --invited`. A guest can
only watch and is not remembered.

The app sends the PIN through stdin to `xv server pair --stdin --fingerprint FINGERPRINT`.
That command sends `Request::PairPending` over the local `xv-ctl` channel and checks that the
device the user saw is still waiting.

### 3.3 Missing in xv

The screens need these. Each is built in `tools/xv` as part of the story named.

| Missing | Story |
|---|---|
| A machine's system, displays and this computer's permissions, before connecting | G2.10 |
| Whether a machine is in use, and being told when it is free | G2.9 |
| Sending files from inside a running session | G6.1 |
| Windows start at sign-in | G7.3 |
| Making a running session view only | G7.6 |
| Small live pictures beside a full session. A server has one viewer at a time | G2.3, G5.3 |

---

## 4. The epics

| Epic | What | Priority | Size |
|---|---|---|---|
| G0 | Groundwork: crates, accent, identity, checks | P1 | M |
| G1 | The session process | P1 | M |
| G2 | Machines: the home window | P1 | L |
| G3 | Pairing and trust | P1 | M |
| G4 | The session window | P1 | L |
| G5 | Several machines at once | P2 | L |
| G6 | Files and clipboard | P2 | M |
| G7 | Sharing this computer | P1 | L |
| G8 | Games and the controller | P2 | L |
| G9 | Settings | P2 | M |
| G10 | macOS, Windows, other Linux desktops | P2 | L |
| G11 | Quality: access, speed, tests, docs | P1 | M |

G2 needs G0. G4 needs G1. G3 and G7 need G2. G5 and G6 need G4. G11 runs alongside.

---

## 5. Foundations

### G0 · Groundwork

*As the owner, I have an app that builds, opens and looks like its siblings before it does anything.*

**G0.1 · Crates that build.** (P1, S) **Done 2026-12-23.** On macOS arm64, `just build`,
`just check`, `just test` and `just run` passed. Cargo found no `streetlight-host` in xxv's graph.
The frame is captured in [design/png/Frame-macos.png](design/png/Frame-macos.png).
As a developer, I can build and test xxv by itself.
- **Done when:**
  - `apps/xxv/crates/xxv-core` and `apps/xxv/crates/xxv` are in the root `Cargo.toml`, and
    `apps/xxv` is in `PROJECTS` in `.github/scripts/changed-projects.py`.
  - A `justfile` has `build`, `test`, `check` and `run`.
  - `cargo tree -p xxv -i streetlight-host` finds nothing.
  - `just run` opens an empty window with the kit's frame.

**G0.2 · The screens.** (P1, M) **Done 2026-12-23.** The owner approved the mockups as drawn.
As the owner, I approve the screens before they are built.
- **Done when:** the owner has approved the files in `design/`, and changes they ask for are in both
  the `.dc.html` and the PNG.

**G0.3 · A teal accent.** (P1, S) **Done 2026-12-23.** Blackbird's palette, contrast and design
token tests passed on macOS arm64. The suite theme guide includes teal.
As a user, I can tell xxv from xxplorer (amber), xxtract (red) and xxbackup (indigo).
- **Done when:** `Accent` in `crates/gui/blackbird/src/theme.rs` has a teal variant with the values in
  `design/README.md`, the kit's contrast test passes for it, and `docs/themes.md` names it.

**G0.7 · The red tint.** (P1, S) · **new** · every dark screen **Done 2026-12-23.**
On macOS arm64, xxplorer's theme tests and the xxv design token checks passed. Theme and tint
changes applied in the running app and survived in its preferences. See
[design/png/Appearance-macos.png](design/png/Appearance-macos.png).
As a user, xxv's dark themes have the same near-black, faintly red backgrounds as my xxplorer.
- **Done when:** the background tint moves from `xxplorer/crates/xx-ui/src/theme.rs` into the kit, and
  xxplorer looks the same as before. xxv uses Red by default, in Dark, Blackbird and macOS dark, and
  Settings, Appearance offers the same choices as xxplorer. A test checks the result against
  `design/tokens.json`.

**G0.4 · The kit's colours without GPUI.** (P1, M) · Needs xv **Done 2026-12-23.**
On macOS arm64, the seven-theme token and menu tests passed, along with xv's `just check` and
serial `just test`. The windowed viewer painted the teal session menu against the fake server.
See [design/png/SessionMenu-macos.png](design/png/SessionMenu-macos.png).
As a user, a session's bar and menu match the app, though another process draws them.
- **Done when:** the palettes, sizes and font files can be read from a module that does not depend on
  GPUI, `xv-viewer` paints with it, and a test checks that both sides agree in all seven themes.
- The themed viewer menu consumes `blackbird-tokens`. G1.3 passes the resolved theme and
  background to the session process. G4.1 will use the same tokens for the session bar.

**G0.5 · Name, icon, launcher.** (P1, S) **Done 2026-12-23.** On Linux arm64,
`desktop-file-validate` accepted the launcher. Install and uninstall passed in a temporary prefix
with the built executable, and the same Wayland app ID matched both windows in the headless capture.
As a user, I open xxv from my desktop's menu.
- **Done when:** Linux has a `.desktop` file, icons and an install script like
  `xxplorer/scripts/install-local.sh`. The session window has the same app ID and icon.

**G0.6 · A picture of every screen in every theme.** (P1, M)
As a developer, one command shows me what I broke.
- **Done when:** a script like `xxplorer/scripts/e2e/blackbird-themes.sh` starts the app on a private
  headless desktop against xv's fake server (`tools/xv/crates/xv-server/src/fake.rs`) and saves each
  screen in each theme. It touches no real machine and none of the owner's settings.
- `scripts/e2e/themes.sh OUT_DIR` captures the frame, Appearance and the viewer's session menu in all
  seven themes. On 2026-12-23 the runner captured all 21 images on Linux arm64, with the fake
  server on a private network namespace. It builds xv with its viewer-only feature set.
  Coverage grows with the screens implemented in later phases.

### G1 · The session process

*As a user, a session started from the app is exactly as fast as `xv HOST`, and the app always knows how it is doing.*

**G1.3 · Drive a session over a pipe.** (P1, M) · Needs xv
Implemented 2026-12-23. macOS arm64 passed `just check` and `just test` for xxv and xv (xv tests
serially). The fake-server pipe and launcher checks passed on macOS arm64 and Linux arm64 under
headless labwc and virtual KWin. The real-machine latency and drop checks in §1 remain open.
See [results](spikes/session-process/RESULTS.md) and the [launcher capture](design/png/SessionLauncher-macos.png).
As a user, the app can start, steer and end a session.
- **Done when:**
  - A flag makes `xv HOST` read commands and write events as JSON lines on stdin and stdout. The
    format has a version number and is documented in `tools/xv/docs/`.
  - Commands: display, scaling, mode, view only, mute, microphone, clipboard, fullscreen, show
    the connection panel, raise the window, disconnect.
  - Events: each connecting step, PIN to show, PIN needed, first frame, a changed setting, numbers
    once a second, reconnecting, ended and why.
  - If the app dies, the session keeps running. If the session dies, the app says so.
  - A PIN travels only in the pipe and is never logged.
  - Latency and dropped frames match `xv HOST` on the same machines, with the numbers written
    in `spikes/session-process/RESULTS.md`.

**G1.6 · Feels like one app.** (P1, S) · **new** (split from G1.3)
Implemented 2026-12-23. Wayland windows share the desktop app ID and the launcher passes an
activation token on launch and raise. On Linux arm64, a two-output virtual KWin 6.3.6 desktop
reported the same app ID and output for both windows. A click on Open sessions raised the viewer
under nested KWin at default focus settings. Placement from a secondary monitor and Plasma
task-switcher grouping remain open. The macOS viewer uses accessory activation. See the
[desktop checks](spikes/session-process/RESULTS.md#desktop-integration).
As a user, I don't notice that a session is another process.
- **Done when:** on KDE the session opens on the app's screen, comes to the front when picked in the
  sidebar and groups with the app in the task switcher. On macOS it sits under the app's Dock icon,
  or `RESULTS.md` says why it can't.

**G1.4 · Record the choice.** (P1, S) **Done 2026-12-23.** §10 records the macOS arm64 fixture
comparison and links to the results, including the Linux arm64 run. The xv decision log links back.
As the owner, I can see why sessions are built this way.
- **Done when:** §10 has a row with G1.3's numbers and what would reopen the question, and
  `tools/xv/plan.md`'s decision log points to it.

**G1.1 · Spike: video inside a GPUI window.** (P3, L) Only if G5 needs it.
As the owner, I know what shape A costs.
- **Done when:** a patched GPUI draws a hardware-decoded frame on KDE Wayland without a copy through
  the CPU, and `RESULTS.md` compares latency, drops and GPU time at 4K60 and 1440p120 with
  `xv HOST`. It covers the gap between GPUI's wgpu 29 and xv's wgpu 31.

**G1.2 · Spike: a remote desktop's input in GPUI.** (P3, M) Only with G1.1.
As the owner, I know whether GPUI can take input as well as xv does.
- **Done when:** a patched GPUI on KDE Wayland gives physical key codes, a locked pointer with
  relative motion, and Alt+Tab and Super.

**G1.5 · Spike: the session window in Qt 6.** (P3, M) **Passed on Linux, 2026-12-21.**
Results: [spikes/qt6-video](../../tools/xv/spikes/qt6-video/RESULTS.md). Open: use from Rust, macOS and
Windows. Not needed for shape B.

---

## 6. The app

### G2 · Machines

*As a user, I open the app and connect to the right machine in one click.*

**G2.1 · The home window.** (P1, M) · `Main`
Implemented the inventory, search, empty state, sidebar and saved layout on 2026-12-24. The
macOS arm64 fixture connected from Add and showed the session in the sidebar. Live Games and
Transfers data remain with G8 and G6.
As a user, I see all my machines when the app opens.
- **Done when:**
  - The sidebar has All machines, Nearby and Games, then Open sessions while there are any, then
    Sharing and Transfers for this computer, and Settings at the bottom. Counts are live.
  - The header has the title, the list and tiles switch, search (Ctrl+F), Add and a menu.
  - The status bar counts machines and says whether this computer is shared.
  - The machines match `xv hosts --json` and `xv list --json`.
  - With no machines, the window says how to add one and shows what is nearby.
  - Window size, sidebar width and the last view come back after a restart.

**G2.2 · The list.** (P1, S) · `Main` **Done 2026-12-24.**
The macOS arm64 fixture displayed route timing and dashes for unknown values. It sorted by Name,
hid the System column, and saved the resized Name column and sidebar widths.
As a user with many machines, I can sort and scan them.
- **Done when:** the columns are Name, State, System, Route, Latency and Last connected. They sort,
  resize and hide as in xxplorer. A value that is not known shows "–", never a guess.

**G2.3 · Tiles.** (P2, M) · `Tiles` · Needs xv for live pictures
Last-frame pictures implemented 2026-12-24. The macOS arm64 smoke checked owner-only permissions,
capture opt-out, retention on rename, and deletion on Forget during a stream. The tile size and
opt-out persist. Live pictures remain in phase 7.
As a user, I find a machine by what is on its screen.
- **Done when:**
  - A tile shows the last frame of the last session, saved when the session ends in a folder only
    this user can read. Forgetting the machine deletes it, and a setting turns it off.
  - The slider and Ctrl+wheel change the size. A machine with no picture shows its icon.
  - Later: a machine that allows it sends a new picture every ten seconds, at under 1 % of one of
    its cores, without ending anyone's session.

**G2.4 · Details.** (P1, S) · `Main`
2026-12-24 · macOS arm64 checked the saved picture, display and grant history, and the shell
action for a configured machine. The pane asks paired hosts for their displays. The shell action
uses the machine's suite `hosts.toml` entry through `xxv shell HOST`. The fake SSH test verified the
destination and configured port. Remote system information and live grants still depend on G2.10.
As a user, selecting a machine tells me about it.
- **Done when:** the pane shows the picture, state, system, address, route, displays, fingerprint, what
  this computer may do there and the last session. Its actions are Connect, View only, Send files,
  Open a shell (only when `xsh` or SSH is set up for it) and its settings.

**G2.5 · Connect.** (P1, M) · `Connecting` 1 and 4
The macOS arm64 fixture connected, disconnected, and showed a failure in the details pane on
2026-12-24. Diagnostics use `xv doctor --no-stream`. Copy details includes the stage, exit code, and
safe descriptions and remedies from the doctor checks. The macOS arm64 pipe test exercised
cancellation while waiting for pairing. Cancellation across all other stages remains to verify.
As a user, double-click, Enter or Connect opens a session, and I see each step.
- **Done when:** the steps show in the detail pane, not in a dialog, and Cancel works at every step. A
  failure names the step that failed and what to do, using `xv doctor`'s checks. Copy details copies
  them without addresses.

**G2.6 · Add a machine.** (P1, S) · `AddMachine` **Done 2026-12-24.**
macOS arm64 verified the Add shortcut and connecting from the Nearby list.
The fake-SSH smoke checked first presentation and remote cleanup after disconnect. Recent addresses
are kept in xxv's config. Saved-address lookup includes the port so two xv hosts at the same IP keep
separate identities.
As a user, I can add a machine that is not found by itself.
- **Done when:** one field takes a name, `host:port` or `user@host`. The last starts sharing there over
  SSH. The dialog lists machines nearby and recent addresses.

**G2.7 · Wake.** (P1, S) · `Connecting` 1
xv now sends the waiting time and deadline over the session pipe. A sleeping physical machine
and a timed-out wake remain to verify.
As a user, connecting to a sleeping machine wakes it.
- **Done when:** the step shows the time so far and the limit, and the session starts when it answers.
  A machine that never answers ends in a clear message, not a spinner.

**G2.8 · Context menu and keys.** (P1, S) · `Tiles`
The macOS arm64 fixture opened the tile menu and verified the Forget confirmation on 2026-12-24.
Configured machines now have Open a shell in the menu and its keyboard shortcut. Terminal
handoff and the complete keyboard flow remain to verify across desktops.
As a user, I can do everything to a machine from a right-click or the keyboard.
- **Done when:** the menu has the items and keys in the screen. Forget asks first and says that the
  next connection must pair again.

**G2.9 · In use.** (P2, M) · **new** · `Connecting` 6 · Needs xv
2026-12-24 · Paired inspection reports occupancy on hosts that advertise the viewer-room
capability. Busy connection attempts return exit code 11. A two-viewer macOS arm64 smoke test
checked busy and free states with the first viewer's stream undisturbed. The macOS arm64
launcher showed the busy card and the availability banner after the second viewer disconnected.
xxv requests a single system notification when the watched host reports free. Viewer names stay
private until the host has an owner-controlled disclosure setting. System notification delivery
remains to verify.
As a user, I know when someone else is on a machine, before I try and after.
- **Done when:** the server tells paired machines that it is busy. The name of the other viewer is
  shown only if the owner's settings allow it. "Tell me when it's free" sends one notification.

**G2.10 · Know a machine before connecting.** (P2, M) · **new** · `Main` · Needs xv
2026-12-24 · `xv hosts inspect HOST --json` authenticates against the pinned identity and
queries display topology where supported. The macOS arm64 loopback test ran the query against
a host with another viewer connected, and xxv showed the last-session fallback with its age.
The pinned host protocol needs a read-only system and permission query to finish this story.
As a user, I see a machine's system, displays and my permissions without opening a session.
- **Done when:** a paired machine answers a short question with these, without starting video and
  without disturbing its viewer. Until this is built, the pane shows what the last session learned
  and says when that was.

### G3 · Pairing and trust

*As a user, I can trust a machine without a terminal, and see and undo that trust.*

**G3.1 · Pair with a new machine.** (P1, S) · `Connecting` 2
The machine pane shows the four digits and fingerprint during pairing. The fake-server smoke
checked first presentation after approval on macOS arm64. A 2026-12-24 macOS arm64 pipe test
verified distinct messages for refusal, wrong PIN, and timeout. The three cards still need
individual desktop verification.
As a user, the app shows me the PIN to type on the other machine.
- **Done when:** the card shows the PIN and the other machine's fingerprint, and closes by itself when
  the other side accepts. A refusal, a wrong PIN and a timeout each say what happened.

**G3.2 · What this computer may do there.** (P2, S) · `Main` · after G2.10
2026-12-24 · The macOS arm64 detail pane showed grants recorded during the last session,
their age, and a disabled Send files action with its reason. Current grants before connecting
need the read-only query in G2.10.
As a user, I see my permissions on each machine.
- **Done when:** the detail pane lists them. A control that I may not use is off and says why.

**G3.3 · Approve a request here.** (P1, M) · `Sharing`, `Tray`
The Sharing banner and PIN dialog were exercised on macOS arm64 on 2026-12-24. The fake-server
smoke checked approval with the right PIN and rejected approval for a different fingerprint.
Native notification delivery and activation remain to verify.
As the owner of this computer, I can let someone in from a notification.
- **Done when:** a request shows as a notification and as a banner on Sharing, with the name and
  fingerprint. Allow needs the PIN. Where the desktop's notifications cannot hold a text field,
  the notification opens a small window.

**G3.4 · Paired devices.** (P1, S) · `Sharing` **Done 2026-12-24.**
The Sharing pane reads xv's paired devices and server log. A macOS arm64 fixture verified
permission changes from the app and removal while a viewer was connected through xv.
As the owner, I see each paired device and what it may do, and I can change that.
- **Done when:** the table matches `xv server devices --json` and changes apply at once. The rarer
  permissions (gamepad, chat, apps, wake) are in each row's menu. Removing a device asks first
  and ends its session. Last used comes from `xv server log --json`.

**G3.5 · Guests.** (P2, S) · **new** · `Connecting` 3, `Sharing` **Done 2026-12-24.**
The macOS arm64 Sharing fixture created and withdrew an invitation. The fake-server smoke
verified that an invited viewer could only watch, that withdrawal ended the stream, and that
the guest's host list stayed empty.
As the owner, I can let someone watch for a while.
- **Done when:** Invite a guest asks for how long, shows the PIN and can be withdrawn. Joining with
  an invitation asks for that PIN and says that a guest can only watch.

**G3.6 · A changed identity.** (P1, S) · **new** · `Connecting` 5 **Done 2026-12-24.**
A macOS arm64 fixture replaced the server at the same address. xv reported both fingerprints and
exit code 4. The launcher showed both fingerprints and defaulted to Don’t connect. Return and
Cancel preserved the old pin. The explicit Forget and pair action removed it.
As a user, I am stopped when a machine is not the one I paired with.
- **Done when:** the card shows both fingerprints. Don't connect is the default button. Pair again
  forgets the old identity only after the user confirms.

### G4 · The session window

*As a user, the remote desktop fills the window, and the controls are there when I want them.*

These are drawn by the session process with the kit's colours (G0.4), so they are mostly work in
`tools/xv/crates/xv-viewer`. Look at C5.3 in `tools/xv/backlog-xv.md` first: the session menu and its
shortcuts exist.

**G4.1 · The bar.** (P1, L) · `Session` · Needs xv
2026-12-24 · The Blackbird bar and overflow run in the existing xv window. The macOS arm64
fixture checked the bar, scaling controls, and connection panel. Multi-display switching and
the narrow Linux layout still need desktop verification. The Send files action is wired in G6.1.
As a user, a slim bar holds the session's controls.
- **Done when:** it has the machine and its route, displays, scaling, Work or Play, keyboard capture,
  view only, clipboard, send files, sound, connection and fullscreen. Controls that don't fit a
  narrow window move into the menu. Each has its Ctrl+Alt+Shift key as a tooltip.

**G4.2 · Fullscreen.** (P1, S) · `SessionFullscreen` · Needs xv
2026-12-24 · macOS arm64 verified a hidden bar, dwell at the top edge, and
Ctrl+Alt+Shift+B to reveal it while holding keyboard capture. Linux verification remains.
As a user, the bar is gone in fullscreen until I ask for it.
- **Done when:** resting the pointer at the top edge shows it. While the keyboard is captured only
  the shortcut does, so that games and the remote machine's own screen edges work.

**G4.3 · Connection.** (P2, S) · `Session` · Needs xv
2026-12-24 · The macOS arm64 viewer showed the five-second graph and connection rows. Panel
updates reuse the texture at 5 Hz and use the next video presentation while the stream is active.
The Repaired row counts recovered frames. Two macOS arm64 debug loopback comparisons did not
establish the 0.1 ms target. Repeat with a release build on the reference Linux system.
As a user, I can see why a session feels slow.
- **Done when:** the panel shows the graph and the rows in the screen, and costs under 0.1 ms a frame.

**G4.4 · Reconnecting.** (P1, S) · `SessionReconnecting` · Needs xv
2026-12-24 · A focused macOS arm64 window kept the previous picture dimmed through an abrupt
fake-server loss, showed elapsed time, and presented the replacement stream in the same window.
The session-pipe smoke also passed. Input waits for the first presented replacement frame.
Linux verification and host-side observation of dropped input remain.
As a user whose network dropped, I keep my window and my place.
- **Done when:** the last frame stays, dimmed, with how long it has been and Disconnect. Keys and clicks
  are held back until the picture returns, and are not replayed then.

**G4.5 · Where my keys go.** (P1, S) · `Session`, `SessionFullscreen` · Needs xv
2026-12-24 · macOS arm64 verified the accent button, 2 px capture line, and that Settings
saved the Off preference. The preference applies to newly opened sessions. Linux verification
remains.
As a user, I always know which machine I am typing on.
- **Done when:** the bar's button is in the accent colour and says "Keys to NAME" while captured. With
  the bar hidden, a 2 px line runs along the top edge. A setting turns the line off.

**G4.6 · The session menu.** (P1, S) · **new** · `SessionFullscreen` · Needs xv
2026-12-24 · Keyboard navigation and mouse activation were checked in fullscreen on macOS
arm64. The SDL virtual-controller test passed alongside the menu input tests. A physical controller
still needs verification. G6.1 wired Send files to its native picker.
As a user, one menu lists everything a session can do, with its keys.
- **Done when:** today's menu has the look and order of the screen, works by keyboard, mouse and
  controller, and Ctrl+Alt+Shift+D opens Send files.

### G5 · Several machines

*As a user with several machines, I can work on two at once and keep an eye on the rest.*

Under shape B each session is a window of its own. G5.1 and G5.2 therefore start with one question:
can one session process hold several sessions? `tools/xv/backlog-xv.md` W9.2 and BL-302 are the
place to look. If not, G1.1 is the other way.

**2026-12-24, macOS arm64.** Two paired loopback viewers presented concurrently, and the
launcher handled the cycle shortcut with both sessions open. Closing one viewer left the other
presenting. Native compositor activation still needs a Wayland desktop check.

The G5 source review found one winit event loop, one link supervisor, and one decode mailbox per
xv viewer process. Multiple native surfaces in that process show one stream. The pinned Wayland
and GPUI APIs offer no way to embed another viewer's surface. Keep independent windows for now.
Ctrl+Alt+Shift+Left and Right switch between the launcher's open sessions without using the
display-number shortcuts.

**G5.1 · Tabs.** (P2, L) · `Split` · Needs xv
Shared-window tabs, background throttling, and detach require the multi-link viewer in BL-302/W9.2
or a validated G1.1 compositor. Separate-window switching is available.
As a user, several sessions share one window.
- **Done when:** the keys that pick a tab do not clash with the ones that pick a display
  (Ctrl+Alt+Shift+1 to 9 today). A tab in the background costs almost nothing and is sharp again within
  200 ms. A tab can move to its own window.

**G5.2 · Side by side.** (P2, M) · `Split` · Needs xv
Independent windows run side by side under the desktop compositor. A shared split with coordinated
input and bandwidth still needs BL-302/W9.2 or G1.1.
As a user, I can watch a build on one machine while I work on another.
- **Done when:** the side that gets the keys has the accent line and says so. When the network or GPU
  can't do both, the other side slows down first and says so.

**G5.3 · A wall.** (P3, L) · Needs xv
The pinned host can describe an existing viewer room. Joining it needs approval and takes a viewer
seat. The read-only inspection API has no rate-limited thumbnails, so the wall still depends on the
preview path in G2.3.
As a user, I can watch all my machines at once.
- **Done when:** up to nine tiles update at 1 to 5 fps without ending anyone's session, and a click
  opens one in full.

**G5.4 · Copy between two machines.** (P3, S) · Needs xv
The current workers observe the local clipboard independently and reset their snapshots at a focus
change. Cross-machine copying needs a handoff that preserves origin and checks the source and
destination grants. Native clipboard sync in G6.3 remains per session.
As a user, I copy in one session and paste in the other.
- **Done when:** it works for text and pictures, and only where both machines allow the clipboard.

### G6 · Files and clipboard

*As a user, I can move things between machines and see that they arrived.*

**G6.1 · Send files.** (P2, M) · Needs xv
Implemented 2026-12-24. The launcher opens a native picker from the machine or the session
(Ctrl+Alt+Shift+D). The machine row and tile accept native file drops. An open viewer queues offers
on its existing link. With no local session, an already paired idle host can use structured
`xv send`. The fallback checks occupancy before opening a short session. An atomic idle-only start
would need a host protocol change. On Wayland the session menu directs users to the picker.

Verified the native session picker and host approval on macOS arm64 with loopback xv. Native row,
tile, and session-window drops still need platform verification, including Windows and the Wayland
picker fallback. On Linux arm64, `cargo check -p xxv` and the viewer-only xv build passed, and
the headless labwc loopback smoke exercised the session pipe and the headless send.
As a user, I can send files to a machine from its session or its row.
- **Done when:** Send files opens a picker, and dropping files on a machine's row or tile sends them.
  Files go through the running session if there is one. Dropping on the session window works on
  macOS and Windows. On Wayland it does not work today, so the window says to use Send files.

**G6.2 · Transfers.** (P2, M) · `Transfers`
Implemented 2026-12-24. Viewer and local host jobs report status, bytes and cancellation through
the session pipe or `xv server files status --json`. The launcher estimates speed and time left
while bytes move. Both sides can accept into Downloads, pick another name and destination, or
refuse an offer. The receiver owns the destination and chooses a copy name. A sender-side
“Send as a copy” action still needs a protocol response for a destination collision. The mockup's
finished time and Reveal action still need the saved destination and completion time in the job
records. The local CLI reports the current file room. Host-side completion history after a viewer
disconnects still needs the event or audit feed in G7.5.

On macOS arm64, loopback checks verified completed uploads and downloads, existing files
preserved on both sides, alternate names, refusal, cancellation, and idle-host sends. The pinned
host admits one file request at a time per link, so the viewer serializes jobs and polls for offers
between them. The native launcher saved both a host-approved upload and a viewer-approved
download to temporary directories. See the [Transfers capture](design/png/Transfers-macos.png).
As a user, I see every file going in or out.
- **Done when:** rows show progress, speed and time left, and can be cancelled. An offer from another
  machine waits for an answer. A name that is taken is never overwritten: the row offers to send a
  copy. The status bar shows a running transfer.

**G6.3 · The clipboard.** (P2, S) · `Session` · Needs xv
2026-12-24. The bar, menu and Ctrl+Alt+Shift+C toggle clipboard sharing for the viewer's lifetime.
The bar reports text or picture after a successful exchange, and retains the last type when sharing
is turned off. The pinned clipboard protocol carries text, HTML and PNG. Reporting files still
needs a file-list payload and a paired permission policy. On macOS arm64 the session capture shows
the disabled state, and the loopback viewer rejected enabling sharing without the host grant.
Live text and picture exchange still needs an isolated clipboard smoke on both peers.
As a user, I know whether my clipboard is shared, and can stop it.
- **Done when:** the bar's button shows on or off and what was last passed (text, picture, files), and
  switching it off lasts for this session only.

**G6.4 · Folders through xs.** (P3, M)
2026-12-24. A 96 MiB folder transferred byte-for-byte on macOS arm64 after the fake server was
suspended mid-upload. The existing file job resumed on the reconnected pinned link without
another approval. On Linux arm64 under headless labwc, the same test reached the reconnect phase
but timed out waiting for completion. The host reported the offer cancelled after 3 MiB. Linux
resume remains open. An xs route remains blocked on capability negotiation and an xs transport
that preserves the paired session's direction grants, approval and staged no-overwrite receipt.
Run [the transfer smoke](scripts/e2e/transfers.py) with `--resume` to repeat the interruption.
As a user, a big folder resumes if it is interrupted.
- **Done when:** the app uses `xs` when both machines have it, the row says so, and both ways
  deliver identical files.

### G7 · Sharing this computer

*As the owner of this computer, I always know who can see it, and can stop that at once.*

**G7.1 · The Sharing page.** (P1, M) · `Sharing`
2026-12-24. Sharing uses xv's status, viewer and stream description. Start, stop and disconnect
use the public CLI. Open the log reveals the audit file returned by `xv server log --path`.
The macOS arm64 fixture opened the page during a game session and showed the connected viewer.
The CLI smoke used a detached fake server to check start, stop and disconnect.
As the owner, one page shows whether this computer is shared, with whom and how.
- **Done when:** it matches `xv server status --json`, starts and stops sharing, ends a session, and
  links to the log. It holds no rules of its own.

**G7.2 · The tray item.** (P1, M) · `Tray`
2026-12-24. Linux runs a separate StatusNotifierItem process. It starts with xxv or through
`xxv tray` and can outlive the launcher window. Its icon follows the local server events. The
menu can review pairing, disconnect, pause or resume, and open an invitation dialog. The
view-only action is disabled pending G7.6. On Linux arm64 a private D-Bus watcher registered the
standalone item and observed its icon change as the fixture viewer connected. The visual KDE panel
check and the native macOS and Windows tray implementations remain open.
As the owner, I see that someone is connected without opening the app.
- **Done when:** the icon changes while someone is connected, the menu has the items in the screen,
  and it works with the app closed. On KDE it is a status notifier item.

**G7.3 · Start at sign-in.** (P1, M) · `Sharing` · Needs xv
2026-12-24. `xv server agent install`, `uninstall` and `status --json` manage a Linux systemd
user unit or a macOS LaunchAgent. The Sharing control uses those commands. Enabling it schedules
the next graphical sign-in. The safe path and LaunchAgent generation test passed on macOS arm64.
Real graphical sign-in and the Windows Task Scheduler backend remain open.
As the owner, sharing starts when I sign in, if I asked for that.
- **Done when:** `xv server agent install`, `uninstall` and `status` exist (XV-1202) and the switch uses
  them.

**G7.4 · Privacy curtain.** (P3, S)
2026-12-24. The Sharing permissions menu hides Curtain unless `xv server status --json`
advertises support. The macOS fake backend exercised unsupported status. Darkening and restoring
physical monitors on a supported host still needs verification.
As the owner, my monitors are dark while I use this computer from elsewhere.
- **Done when:** the setting shows only where the server can do it.

**G7.5 · Server events.** (P1, S) · **new** · Needs xv
2026-12-24. `xv server events --json` streams the initial status and then changed snapshots over
the authenticated local control channel. xxv and the Linux tray subscribe. The macOS arm64
smoke exercised pending pairing and viewer arrivals and departures on an idle subscription.
An idle subscribed launcher leaves local status polling suspended. When there is no server or an older server rejects subscriptions, xxv polls for availability.
G6 audit and transfer history are still separate from this status feed.
As a user, requests and connections appear at once, and an idle app uses no CPU.
- **Done when:** `xv-ctl` has a request that keeps the connection open and sends a line for each
  change, and `xv server events --json` prints it (BL-211).

**G7.6 · View only, and a pause.** (P2, S) · **new** · `Tray` · Needs xv
2026-12-24. `xv server pause --for 1h` and `resume` use local control requests. The pause
deadline persists in the server data directory. Both actions work from Sharing and the Linux
tray. The macOS arm64 smoke stopped and restarted the server during a pause and confirmed
the original deadline and automatic resume. The pinned server's input-capability change
disconnects the viewer. Switching an
already-connected viewer to view only still needs a session-local grant change that releases
held input without ending the stream.
As the owner, I can take the controls back without ending the session, or stop sharing for an hour.
- **Done when:** both are `xv-ctl` requests with commands. The change to view only lasts for that
  session. After a pause, sharing starts again by itself, also after a restart of the server.

### G8 · Games

*As a player, I pick up a controller and start a game on another machine.*

**G8.1 · The library.** (P2, M) · `Games`
2026-12-24. Games reads paired catalogs without waking hosts, shows cached entries when a host
is unavailable, and displays cover bytes served on the paired connection. A game without
artwork has a plain tile. Play uses xv's existing wake and launch path over the session pipe.
The macOS arm64 fixture displayed covers from two fake hosts and opened one game in play mode.
Physical Wake-on-LAN from the Games page remains unverified.
As a player, I see the games on all my machines.
- **Done when:** it matches `xv apps --json` for each machine. Play wakes the machine, starts the game
  and opens the session in play mode. Covers come from the machine; a game without one gets a plain
  tile with its name.

**G8.2 · With a controller.** (P2, M) · `Games`
2026-12-24. xxv uses the local `xv controller-events` stream from SDL while its window is active.
D-pad navigation keeps the selected card visible, A starts the game, B returns to Machines,
and the menu chord uses the play profile's `menu_buttons` and `menu_hold_ms`.
The macOS arm64 SDL virtual-controller test exercised D-pad input, B, and a configured menu chord.
A physical controller and the change of focus to a real game still need verification.
As a player, I need no mouse or keyboard.
- **Done when:** the D-pad moves, A chooses, B goes back, and the focus ring is always visible. The
  status bar shows the buttons while a controller is in use. xv's `menu_buttons` setting applies.

**G8.3 · From the sofa.** (P3, M)
Blocked pending the large-layout drawing required by this story.
As a player at a TV, I can read the app from three metres.
- **Done when:** a large layout shows only machines, games and settings. It needs a drawing first.

### G9 · Settings

*As a user, I set things once and they hold everywhere.*

**G9.1 · The dialog.** (P1, M) · `Settings`
As a user, I can change xv's settings without editing a file.
- **Done when:** the pages are Appearance, Sessions, Keyboard, Controller, Sharing and Advanced. Every
  setting about sessions or sharing is a key in xv's `config.toml`, and comments in that file survive.
  Appearance belongs to the app. Editing the file changes the open dialog.
- **Done 2026-12-24.** The six pages use `xv config show`, `set` and `reset` for viewer and
  server settings. xv validates and locks edits before atomically replacing the file. The dialog
  refreshes when an editor changes the file. On macOS arm64, verified live reload against a fixture,
  passed the xxv and xv checks and serial xv tests, and captured all six pages in `design/png/`.

**G9.2 · Settings for one machine.** (P2, S) · `Settings`
As a user, one machine can differ from the rest.
- **Done when:** picking a machine under "For" shows its values, marks those that differ and can reset
  each. They match `xv hosts show`.
- **Done 2026-12-24.** Machine Settings opens Sessions at the selected machine. The values share
  xv’s profile resolver and include their source. On macOS arm64, a 48 fps override appeared in
  the open dialog and in `xv hosts show`. Reset in the dialog restored the inherited 60 fps.

**G9.3 · Change the shortcuts.** (P3, S) · Needs xv
As a user, I can move a session shortcut that clashes with my work.
- **Done when:** the editor refuses clashes, and the session uses the new keys.
- **Done 2026-12-24 for windowed sessions.** The Keyboard page edits the letter of each
  Ctrl+Alt+Shift binding. xv rejects duplicate letters and reserves fixed display and navigation
  keys. On macOS arm64, the config tests rejected a collision and a live loopback viewer opened
  and closed its menu with Ctrl+Alt+Shift+X after the remap. Ctrl+Alt+Shift+O stopped toggling it.

---

## 7. Platforms and quality

### G10 · Platforms

*As a user with mixed machines, I have the same app on each of them.*

**G10.1 · macOS.** (P2, L)
As a Mac user, it feels like a Mac app.
- **Done when:** it has a menu bar, ⌘ keys, traffic lights and a Dock menu with recent machines. The
  tray item is in the menu bar. It follows how xxplorer does it (`xxplorer/docs/port-macos.md`).
- **Implemented 2026-12-24.** The Dock menu uses the saved-machine recency from xv and opens
  sessions through the launcher. The native launcher reopens from the Dock. The sharing status
  item uses AppKit and runs independently of the launcher. On macOS 26.6.2 arm64, both processes
  launched and the tray survived the launcher closing. A duplicate tray exited under the per-user
  lock. The application tests passed. **Still open:** interactive Dock and menu-bar item
  checks and captures. Native UI inspection timed out for these surfaces.

**G10.2 · Windows.** (P2, L)
As a Windows user, I can install it and connect both ways.
- **Done when:** G0.6's screens match on Windows, and the tray item and Start menu entry work.
- **Implemented 2026-12-24.** `scripts/install-windows.ps1 -Source <folder>` installs prebuilt
  `xxv.exe`, `xv.exe` and any DLLs supplied alongside them. It creates a per-user Start menu
  entry. The Windows tray uses native menus and xxv finds the bundled xv beside the launcher.
  The installer passed a PowerShell syntax check. The `x86_64-pc-windows-gnu` check for xxv passed
  from macOS arm64. The xv cross-check stopped at a missing Windows C sysroot for its networking
  dependency. **Still blocked on a Windows
  desktop:** verify installation, Start and tray interaction, both connection directions, and
  visual parity.

**G10.3 · GNOME and X11.** (P3, M)
As a user of another desktop, what cannot work is hidden, not broken.
- **Done when:** G0.6's script passes on a headless GNOME and on X11.
- **X11 passed 2026-12-24.** The Xvfb and Openbox capture run passed on Linux arm64 with the final
  launcher and a loopback xv fake server. It produced 28 images across seven themes, covering the
  frame, Appearance, Sessions and the viewer menu. The launcher uses the window manager’s controls
  on X11. Representative captures are in [design/png](design/README.md).
- **Headless GNOME blocked.** GNOME Shell 48.7 opened a virtual Wayland output in the Linux arm64
  container and then failed to initialize because `org.freedesktop.login1` could not start.
  The full GNOME capture run needs a working graphical GNOME session.

### G11 · Quality

*As the owner, I can trust that it is usable, fast and tested, because each is checked.*

**G11.1 · Usable by everyone.** (P1, M)
As a user of a screen reader or only a keyboard, I can use every screen.
- **Done when:** each control has a role and a name, focus follows the layout, state is never shown by
  colour alone, and the app announces when a session starts, drops and ends.
- **2026-12-24, partial on macOS arm64.** The launcher names machine rows, sort controls, column
  splitters, games and dialogs. It restores focus when a dialog closes and keeps Tab in the dialog.
  The launcher publishes polite accessibility changes for the first frame, drop, reconnect and end.
  Checked the macOS accessibility tree, keyboard selection and the Shift+F10 machine menu. The
  Blackbird WCAG AA palette tests pass. The GPU-drawn viewer controls still need an accessibility
  tree. Spoken announcements, full keyboard and screen-reader workflows, and desktop audits on
  KDE Wayland and Windows remain open. [Native capture](design/png/ContextMenu-macos.png)

**G11.2 · Measured.** (P1, M)
As the owner, §1 is a set of results, not hopes.
- **Done when:** a script reports each number of §1 next to `xv HOST`, and runs before each release.
- **2026-12-24, release gate open.** `just measure` compares the actual launcher and plain xv.
  `just release-check` requires real 4K60 and 1440p120 reports from KDE Wayland, a MacBook Pro and
  Windows, including display traces and accessibility and scaling audits. On the macOS arm64
  release build, the 1080p60 loopback smoke presented 24 frames per path with zero transport loss.
  The 50-machine list took 351 ms in that run and 400 ms on retry against the 300 ms target. Idle
  launcher RSS was 109 MB in the foreground. Plain xv timed out in the 120-frame run and in the
  third pair of the repeated 24-frame run. Reference machines, display traces and audits remain
  outstanding. [Release procedure](README.md#before-a-release)

**G11.3 · Tested without real machines.** (P1, M)
`scripts/e2e/machines.py` drives a loopback fake server through the same xv commands and pipes
as xxv. It covers last pictures, changed identities, SSH startup, PIN approval and errors,
device grants, revocation, guest withdrawal, and inspection while another device is viewing.
Run it with the path to a built xv on a graphical desktop.
As a developer, I can test pairing and a lost network at my desk.
- **Done when:** `xxv-core` has tests against the fake server for connecting, pairing, refusing,
  reconnecting and a crashed session. Each screen has a test for empty, loading, failed and full.
- **2026-12-24, partial on macOS arm64.** `just test-fixture` exercised refusal, PIN pairing,
  first frame, restarting the fake server, reconnect and disconnect through `xxv-core`. The fixture
  passed twice with software decoding after reconnect timeouts in hardware-decoded runs. The
  child-crash/reaping test passed in the regular suite. `machines.py`, `sharing_games.py` and
  `transfers.py` passed their loopback workflows. The transfer fixture raises the remaining viewer
  before checking its next frame. Hardware-decoded reconnect and an automated empty, loading,
  failed and full-state matrix across launcher, settings and viewer screens remain open.

**G11.4 · When it goes wrong.** (P2, S) **Done 2026-12-24 on macOS arm64.**
As a user, I can report a bug with one click.
- **Done when:** Copy diagnostics copies versions, the graphics card, the route and recent logs of the
  app and the session, without names, addresses, fingerprints or PINs.
- Checked the menu and copy confirmation in the macOS loopback launcher. The privacy test injects
  private values into viewer events and adapter text and verifies they stay out of the report.
  The menu includes the launcher's recent events and the selected session's events.
  `xxv diagnostics` prints local versions and hardware information.
  [Native capture](design/png/DiagnosticsMenu-macos.png)

**G11.5 · Docs.** (P2, S) **Done 2026-12-24 on macOS arm64.**
As a user, I can read how to do each thing.
- **Done when:** a README with pictures from G0.6, a man page, and a table of each action and its
  command.
- The [README](README.md) includes native captures, terminal equivalents and the window controls
  used in the launcher. The [man page](../../man/xxv.1) and shell completions are in the suite's docs
  generator. Linux local installation includes the generated man pages.

---

## 8. Order of work

| Phase | Stories | At the end |
|---|---|---|
| 1. First session | G0.1, G0.2, G0.3, G0.7, G1.3, G1.4, G1.6 | An empty window can open a session on a real machine, with numbers that show it costs nothing |
| **2. A home** ← current | G0.4, G0.5, G0.6, G2.1, G2.2, G2.4, G2.5, G2.6, G2.8, G3.1, G3.6, G11.3 | Open the app, pair, click, work |
| 3. A daily driver on Linux | G2.7, G3.3, G3.4, G4.1, G4.2, G4.4, G4.5, G4.6, G7.1, G7.2, G7.3, G7.5, G9.1, G11.1, G11.2 | A full day without a terminal |
| 4. Comfort | G2.3 (last frame), G2.9, G2.10, G3.2, G3.5, G4.3, G6.1, G6.2, G6.3, G7.6, G9.2, G11.4, G11.5 | Everything in the main screens is real |
| 5. Everywhere | G10.1, G10.2 | The same on the Mac and Windows |
| 6. More | G5.1, G5.2, G8.1, G8.2 | Tabs, side by side, games |
| 7. Maybe | G1.1, G1.2, G2.3 (live), G5.3, G5.4, G6.4, G7.4, G8.3, G9.3, G10.3 | |

---

## 9. Questions for the owner

| Question | Recommended | Needed by |
|---|---|---|
| Are the screens right? | Approved as drawn on 2026-12-23 | Phase 2 |
| Is teal the accent? | Yes | G0.3 |
| May the app save the last frame of each session as the tile's picture? | Yes, readable only by you, with a switch to turn it off | G2.3 |

Work goes on with the recommended answers until the owner says otherwise.

---

## 10. Decisions

| Date | Decision | By |
|---|---|---|
| 2026-12-23 | The app is planned as epics and user stories, and carries its own copy of xxplorer's design so that another agent can build it. | Owner |
| 2026-12-23 | The screens use xxplorer's design system. | Owner |
| 2026-12-23 | It lives in `apps/xxv/`, beside the other desktop apps. | Proposed |
| 2026-12-23 | Default theme System; screens drawn in Dark. | Proposed |
| 2026-12-23 | Shape B: each session is an `xv HOST` process driven over a pipe. | Owner |
| 2026-12-23 | The app asks the `xv` command and `xv-ctl`, and links no other xv crate. | Proposed |
| 2026-12-23 | The app is called xxv. | Owner |
| 2026-12-23 | The dark themes have xxplorer's Red background tint. | Owner |
| 2026-12-23 | The owner approved the mockups as drawn. | Owner |
| 2026-12-23 | Blackbird and the viewer use the same headless palette and bundled fonts. The session launcher passes the resolved theme and background through the viewer environment. | Implementation |
| 2026-12-23 | xxv uses `dev.xxv.Xxv` for its Linux desktop entry and session windows. Appearance preferences are stored in `xcalibur/xxv.toml` under the XDG config directory. | Implementation |
| 2026-12-23 | Keep shape B. In three macOS arm64 fake-server pairs, median receive-to-present p50 was 0.608 ms plain and 0.639 ms over the pipe. Median p95 was 1.598 and 1.798 ms. Both modes had a median of nine mailbox overwrites per 120 presented frames. Revisit if §1 misses its targets on the reference machines or G5 cannot place sessions in tabs efficiently. [G1 results](spikes/session-process/RESULTS.md) | Implementation |
| 2026-12-24 | xv stores private last-frame thumbnails by pinned identity. xxv asks for them by default. Turning pictures off hides the cache and stops capture for new sessions. Forget removes the saved picture. | Implementation |
| 2026-12-24 | xxv supplies a pending fingerprint with each local pairing decision. The PIN is read on stdin and passed through `xv-ctl`. Sharing now subscribes to the G7.5 event stream when it is available. | Implementation |
| 2026-12-24 | Machine inspection uses authenticated, read-only xv queries. Launcher notifications report availability without displaying viewer names. Session grants in the machine pane carry the age of the saved session. | Implementation |
| 2026-12-24 | xv renders the xxv session bar, menu, connection panel and recovery card over the video texture with Blackbird tokens. Ctrl+Alt+Shift+B toggles the fullscreen bar. A reconnect is complete after presentation of a frame from the replacement stream. | Implementation |

| 2026-12-24 | Keep independent native windows for G5. The launcher cycles with Ctrl+Alt+Shift+Left or Right until xv can host and throttle independent links in one process or G1.1 is validated. | Implementation |
| 2026-12-24 | Keep G6 offers on the active xv link and require recipient approval. The launcher uses typed progress over the session pipe and uses the local xv CLI for host-side approval. A destination collision preserves the existing file and the recipient can select a copy name. | Implementation |

| 2026-12-24 | Keep server startup, paused state, sign-in jobs, and the change feed in xv. The Linux StatusNotifierItem runs separately from the launcher and uses the same local commands. | Implementation |
| 2026-12-24 | Games opens paired catalogs without sending wake packets. Launching a game uses the normal xv play route, including wake when configured. Covers come from the host's app-artwork channel. | Implementation |
| 2026-12-24 | xv owns session and sharing configuration, including effective sources and comment-preserving edits. xxv owns appearance. Windowed shortcut remaps keep Ctrl+Alt+Shift and take effect when a session starts. | Implementation |
| 2026-12-24 | Use GPUI’s Dock menu on macOS. The native macOS and Windows sharing items use the same actions as the Linux tray and run separately from the launcher. The Windows package resolves its adjacent xv executable. | Implementation |
| 2026-12-24 | Copy diagnostics builds the report from bounded, typed events, a route category and allowlisted graphics metadata. Viewer pipe metadata is optional for older xv versions. | Implementation |
| 2026-12-24 | Compare release executables on the same paired host. The release gate requires both profiles on all three reference desktops, with manual evidence for display timing, accessibility and scaling. | Implementation |
