# xxv: plan

**Goal.** A desktop app for [xv](../../tools/xv/), the suite's remote desktop, that is as good to use
as the stream is to watch. It opens to your machines, connects with one click and stays out of
the way during a session. Pairing, sharing, sending files and switching machines need no terminal.
It looks and works like [xxplorer](../../xxplorer/).

**Status (2026-12-23).** The screens are drawn and this plan is written. No code exists. Nothing
here has been built or measured, except the Qt spike (G1.5).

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
3. Start with G0.1 and G1.3.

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

**This plan builds B.** It ships without risk to the stream, a crash in a session leaves the app
running, and the app does not link xv's server code, which cannot build in one graph with
GPUI (root plan.md, MONO-12). A is looked at again only if B cannot do sessions in tabs well (G5).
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
| Is something wrong | `xv doctor HOST --json --no-stream` (without `--no-stream` it takes over the session) |
| Wake | `xv wake HOST` |
| Games | `xv apps HOST --json`, `xv play HOST APP` |
| Start sharing over SSH, no PIN | `xv ssh user@host` |
| Files | `xv send`, `recv`, and `cp`, `ls`, `get` on the shared folder. Each opens a connection of its own |
| A picture of a screen | `xv shot HOST FILE.png`. It takes the server's one session |
| Sharing | `xv server`, and `xv-ctl` for `Status`, `Pair`, `Refuse`, `Invite`, `CancelInvite`, `Devices`, `Grant`, `Revoke`, `FilesStatus`, `FilesOffer`, `FilesApprove`, `Kick`, `Stop` |
| Who connected | `xv server log --json`, 90 days |
| Permissions | view, control, gamepad, audio, clipboard, files, open, chat, apps, wake, curtain, microphone. `all` leaves out the microphone |

### 3.2 How pairing works

The **viewer** shows a four-digit PIN and it is typed on the **server**. A guest does the reverse: the
owner runs `xv server invite`, and the guest types that PIN after `xv HOST --invited`. A guest can
only watch and is not remembered.

`xv server pair PIN` takes the PIN as an argument. The app must not: send `Request::Pair` through
`xv-ctl`.

### 3.3 Missing in xv

The screens need these. Each is built in `tools/xv` as part of the story named.

| Missing | Story |
|---|---|
| Driving a running session and hearing from it | G1.3 |
| Events from the server, instead of asking it again and again | G7.5 |
| A machine's system, displays and this computer's permissions, before connecting | G2.10 |
| Whether a machine is in use, and being told when it is free | G2.9 |
| Sending files from inside a running session | G6.1 |
| Starting sharing at sign-in (`xv server agent …` is planned in xv's XV-1202, not built) | G7.3 |
| Making a running session view only; stopping sharing for an hour | G7.6 |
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

**G0.1 · Crates that build.** (P1, S)
As a developer, I can build and test xxv by itself.
- **Done when:**
  - `apps/xxv/crates/xxv-core` and `apps/xxv/crates/xxv` are in the root `Cargo.toml`, and
    `apps/xxv` is in `PROJECTS` in `.github/scripts/changed-projects.py`.
  - A `justfile` has `build`, `test`, `check` and `run`.
  - `cargo tree -p xxv -i streetlight-host` finds nothing.
  - `just run` opens an empty window with the kit's frame.

**G0.2 · The screens.** (P1, M) **Drawn 2026-12-23, waiting for the owner's approval.**
As the owner, I approve the screens before they are built.
- **Done when:** the owner has approved the files in `design/`, and changes they ask for are in both
  the `.dc.html` and the PNG.

**G0.3 · A teal accent.** (P1, S)
As a user, I can tell xxv from xxplorer (amber), xxtract (red) and xxbackup (indigo).
- **Done when:** `Accent` in `crates/gui/blackbird/src/theme.rs` has a teal variant with the values in
  `design/README.md`, the kit's contrast test passes for it, and `docs/themes.md` names it.

**G0.7 · The red tint.** (P1, S) · **new** · every dark screen
As a user, xxv's dark themes have the same near-black, faintly red backgrounds as my xxplorer.
- **Done when:** the background tint moves from `xxplorer/crates/xx-ui/src/theme.rs` into the kit, and
  xxplorer looks the same as before. xxv uses Red by default, in Dark, Blackbird and macOS dark, and
  Settings, Appearance offers the same choices as xxplorer. A test checks the result against
  `design/tokens.json`.

**G0.4 · The kit's colours without GPUI.** (P1, M) · Needs xv
As a user, a session's bar and menu match the app, though another process draws them.
- **Done when:** the palettes, sizes and font files can be read from a module that does not depend on
  GPUI, `xv-viewer` paints with it, and a test checks that both sides agree in all seven themes.

**G0.5 · Name, icon, launcher.** (P1, S)
As a user, I open xxv from my desktop's menu.
- **Done when:** Linux has a `.desktop` file, icons and an install script like
  `xxplorer/scripts/install-local.sh`. The session window has the same app ID and icon.

**G0.6 · A picture of every screen in every theme.** (P1, M)
As a developer, one command shows me what I broke.
- **Done when:** a script like `xxplorer/scripts/e2e/blackbird-themes.sh` starts the app on a private
  headless desktop against xv's fake server (`tools/xv/crates/xv-server/src/fake.rs`) and saves each
  screen in each theme. It touches no real machine and none of the owner's settings.

### G1 · The session process

*As a user, a session started from the app is exactly as fast as `xv HOST`, and the app always knows how it is doing.*

**G1.3 · Drive a session over a pipe.** (P1, M) · Needs xv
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
As a user, I don't notice that a session is another process.
- **Done when:** on KDE the session opens on the app's screen, comes to the front when picked in the
  sidebar and groups with the app in the task switcher. On macOS it sits under the app's Dock icon,
  or `RESULTS.md` says why it can't.

**G1.4 · Record the choice.** (P1, S)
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
As a user, I see all my machines when the app opens.
- **Done when:**
  - The sidebar has All machines, Nearby and Games, then Open sessions while there are any, then
    Sharing and Transfers for this computer, and Settings at the bottom. Counts are live.
  - The header has the title, the list and tiles switch, search (Ctrl+F), Add and a menu.
  - The status bar counts machines and says whether this computer is shared.
  - The machines match `xv hosts --json` and `xv list --json`.
  - With no machines, the window says how to add one and shows what is nearby.
  - Window size, sidebar width and the last view come back after a restart.

**G2.2 · The list.** (P1, S) · `Main`
As a user with many machines, I can sort and scan them.
- **Done when:** the columns are Name, State, System, Route, Latency and Last connected. They sort,
  resize and hide as in xxplorer. A value that is not known shows "–", never a guess.

**G2.3 · Tiles.** (P2, M) · `Tiles` · Needs xv for live pictures
As a user, I find a machine by what is on its screen.
- **Done when:**
  - A tile shows the last frame of the last session, saved when the session ends in a folder only
    this user can read. Forgetting the machine deletes it, and a setting turns it off.
  - The slider and Ctrl+wheel change the size. A machine with no picture shows its icon.
  - Later: a machine that allows it sends a new picture every ten seconds, at under 1 % of one of
    its cores, without ending anyone's session.

**G2.4 · Details.** (P1, S) · `Main`
As a user, selecting a machine tells me about it.
- **Done when:** the pane shows the picture, state, system, address, route, displays, fingerprint, what
  this computer may do there and the last session. Its actions are Connect, View only, Send files,
  Open a shell (only when `xsh` or SSH is set up for it) and its settings.

**G2.5 · Connect.** (P1, M) · `Connecting` 1 and 4
As a user, double-click, Enter or Connect opens a session, and I see each step.
- **Done when:** the steps show in the detail pane, not in a dialog, and Cancel works at every step. A
  failure names the step that failed and what to do, using `xv doctor`'s checks. Copy details copies
  them without addresses.

**G2.6 · Add a machine.** (P1, S) · `AddMachine`
As a user, I can add a machine that is not found by itself.
- **Done when:** one field takes a name, `host:port` or `user@host`. The last starts sharing there over
  SSH. The dialog lists machines nearby and recent addresses.

**G2.7 · Wake.** (P1, S) · `Connecting` 1
As a user, connecting to a sleeping machine wakes it.
- **Done when:** the step shows the time so far and the limit, and the session starts when it answers.
  A machine that never answers ends in a clear message, not a spinner.

**G2.8 · Context menu and keys.** (P1, S) · `Tiles`
As a user, I can do everything to a machine from a right-click or the keyboard.
- **Done when:** the menu has the items and keys in the screen. Forget asks first and says that the
  next connection must pair again.

**G2.9 · In use.** (P2, M) · **new** · `Connecting` 6 · Needs xv
As a user, I know when someone else is on a machine, before I try and after.
- **Done when:** the server tells paired machines that it is busy. The name of the other viewer is
  shown only if the owner's settings allow it. "Tell me when it's free" sends one notification.

**G2.10 · Know a machine before connecting.** (P2, M) · **new** · `Main` · Needs xv
As a user, I see a machine's system, displays and my permissions without opening a session.
- **Done when:** a paired machine answers a short question with these, without starting video and
  without disturbing its viewer. Until this is built, the pane shows what the last session learned
  and says when that was.

### G3 · Pairing and trust

*As a user, I can trust a machine without a terminal, and see and undo that trust.*

**G3.1 · Pair with a new machine.** (P1, S) · `Connecting` 2
As a user, the app shows me the PIN to type on the other machine.
- **Done when:** the card shows the PIN and the other machine's fingerprint, and closes by itself when
  the other side accepts. A refusal, a wrong PIN and a timeout each say what happened.

**G3.2 · What this computer may do there.** (P2, S) · `Main` · after G2.10
As a user, I see my permissions on each machine.
- **Done when:** the detail pane lists them. A control that I may not use is off and says why.

**G3.3 · Approve a request here.** (P1, M) · `Sharing`, `Tray`
As the owner of this computer, I can let someone in from a notification.
- **Done when:** a request shows as a notification and as a banner on Sharing, with the name and
  fingerprint. Allow needs the PIN. Where the desktop's notifications cannot hold a text field,
  the notification opens a small window.

**G3.4 · Paired devices.** (P1, S) · `Sharing`
As the owner, I see each paired device and what it may do, and I can change that.
- **Done when:** the table matches `xv server devices --json` and changes apply at once. The rarer
  permissions (gamepad, chat, apps, wake) are in each row's menu. Removing a device asks first
  and ends its session. Last used comes from `xv server log --json`.

**G3.5 · Guests.** (P2, S) · **new** · `Connecting` 3, `Sharing`
As the owner, I can let someone watch for a while.
- **Done when:** Invite a guest asks for how long, shows the PIN and can be withdrawn. Joining with
  an invitation asks for that PIN and says that a guest can only watch.

**G3.6 · A changed identity.** (P1, S) · **new** · `Connecting` 5
As a user, I am stopped when a machine is not the one I paired with.
- **Done when:** the card shows both fingerprints. Don't connect is the default button. Pair again
  forgets the old identity only after the user confirms.

### G4 · The session window

*As a user, the remote desktop fills the window, and the controls are there when I want them.*

These are drawn by the session process with the kit's colours (G0.4), so they are mostly work in
`tools/xv/crates/xv-viewer`. Look at C5.3 in `tools/xv/backlog-xv.md` first: the session menu and its
shortcuts exist.

**G4.1 · The bar.** (P1, L) · `Session` · Needs xv
As a user, a slim bar holds the session's controls.
- **Done when:** it has the machine and its route, displays, scaling, Work or Play, keyboard capture,
  view only, clipboard, send files, sound, connection and fullscreen. Controls that don't fit a
  narrow window move into the menu. Each has its Ctrl+Alt+Shift key as a tooltip.

**G4.2 · Fullscreen.** (P1, S) · `SessionFullscreen` · Needs xv
As a user, the bar is gone in fullscreen until I ask for it.
- **Done when:** resting the pointer at the top edge shows it. While the keyboard is captured only
  the shortcut does, so that games and the remote machine's own screen edges work.

**G4.3 · Connection.** (P2, S) · `Session` · Needs xv
As a user, I can see why a session feels slow.
- **Done when:** the panel shows the graph and the rows in the screen, and costs under 0.1 ms a frame.

**G4.4 · Reconnecting.** (P1, S) · `SessionReconnecting` · Needs xv
As a user whose network dropped, I keep my window and my place.
- **Done when:** the last frame stays, dimmed, with how long it has been and Disconnect. Keys and clicks
  are held back until the picture returns, and are not replayed then.

**G4.5 · Where my keys go.** (P1, S) · `Session`, `SessionFullscreen` · Needs xv
As a user, I always know which machine I am typing on.
- **Done when:** the bar's button is in the accent colour and says "Keys to NAME" while captured. With
  the bar hidden, a 2 px line runs along the top edge. A setting turns the line off.

**G4.6 · The session menu.** (P1, S) · **new** · `SessionFullscreen` · Needs xv
As a user, one menu lists everything a session can do, with its keys.
- **Done when:** today's menu has the look and order of the screen, works by keyboard, mouse and
  controller, and Send files has a key (D is proposed) once G6.1 is built.

### G5 · Several machines

*As a user with several machines, I can work on two at once and keep an eye on the rest.*

Under shape B each session is a window of its own. G5.1 and G5.2 therefore start with one question:
can one session process hold several sessions? `tools/xv/backlog-xv.md` W9.2 and BL-302 are the
place to look. If not, G1.1 is the other way.

**G5.1 · Tabs.** (P2, L) · `Split` · Needs xv
As a user, several sessions share one window.
- **Done when:** the keys that pick a tab do not clash with the ones that pick a display
  (Ctrl+Alt+Shift+1 to 9 today). A tab in the background costs almost nothing and is sharp again within
  200 ms. A tab can move to its own window.

**G5.2 · Side by side.** (P2, M) · `Split` · Needs xv
As a user, I can watch a build on one machine while I work on another.
- **Done when:** the side that gets the keys has the accent line and says so. When the network or GPU
  can't do both, the other side slows down first and says so.

**G5.3 · A wall.** (P3, L) · Needs xv
As a user, I can watch all my machines at once.
- **Done when:** up to nine tiles update at 1 to 5 fps without ending anyone's session, and a click
  opens one in full.

**G5.4 · Copy between two machines.** (P3, S) · Needs xv
As a user, I copy in one session and paste in the other.
- **Done when:** it works for text and pictures, and only where both machines allow the clipboard.

### G6 · Files and clipboard

*As a user, I can move things between machines and see that they arrived.*

**G6.1 · Send files.** (P2, M) · Needs xv
As a user, I can send files to a machine from its session or its row.
- **Done when:** Send files opens a picker, and dropping files on a machine's row or tile sends them.
  Files go through the running session if there is one. Dropping on the session window works on
  macOS and Windows. On Wayland it does not work today, so the window says to use Send files.

**G6.2 · Transfers.** (P2, M) · `Transfers`
As a user, I see every file going in or out.
- **Done when:** rows show progress, speed and time left, and can be cancelled. An offer from another
  machine waits for an answer. A name that is taken is never overwritten: the row offers to send a
  copy. The status bar shows a running transfer.

**G6.3 · The clipboard.** (P2, S) · `Session` · Needs xv
As a user, I know whether my clipboard is shared, and can stop it.
- **Done when:** the bar's button shows on or off and what was last passed (text, picture, files), and
  switching it off lasts for this session only.

**G6.4 · Folders through xs.** (P3, M)
As a user, a big folder resumes if it is interrupted.
- **Done when:** the app uses `xs` when both machines have it, the row says so, and both ways
  deliver identical files.

### G7 · Sharing this computer

*As the owner of this computer, I always know who can see it, and can stop that at once.*

**G7.1 · The Sharing page.** (P1, M) · `Sharing`
As the owner, one page shows whether this computer is shared, with whom and how.
- **Done when:** it matches `xv server status --json`, starts and stops sharing, ends a session, and
  links to the log. It holds no rules of its own.

**G7.2 · The tray item.** (P1, M) · `Tray`
As the owner, I see that someone is connected without opening the app.
- **Done when:** the icon changes while someone is connected, the menu has the items in the screen,
  and it works with the app closed. On KDE it is a status notifier item.

**G7.3 · Start at sign-in.** (P1, M) · `Sharing` · Needs xv
As the owner, sharing starts when I sign in, if I asked for that.
- **Done when:** `xv server agent install`, `uninstall` and `status` exist (XV-1202) and the switch uses
  them.

**G7.4 · Privacy curtain.** (P3, S)
As the owner, my monitors are dark while I use this computer from elsewhere.
- **Done when:** the setting shows only where the server can do it.

**G7.5 · Server events.** (P1, S) · **new** · Needs xv
As a user, requests and connections appear at once, and an idle app uses no CPU.
- **Done when:** `xv-ctl` has a request that keeps the connection open and sends a line for each
  change, and `xv server events --json` prints it (BL-211).

**G7.6 · View only, and a pause.** (P2, S) · **new** · `Tray` · Needs xv
As the owner, I can take the controls back without ending the session, or stop sharing for an hour.
- **Done when:** both are `xv-ctl` requests with commands. The change to view only lasts for that
  session. After a pause, sharing starts again by itself, also after a restart of the server.

### G8 · Games

*As a player, I pick up a controller and start a game on another machine.*

**G8.1 · The library.** (P2, M) · `Games`
As a player, I see the games on all my machines.
- **Done when:** it matches `xv apps --json` for each machine. Play wakes the machine, starts the game
  and opens the session in play mode. Covers come from the machine; a game without one gets a plain
  tile with its name.

**G8.2 · With a controller.** (P2, M) · `Games`
As a player, I need no mouse or keyboard.
- **Done when:** the D-pad moves, A chooses, B goes back, and the focus ring is always visible. The
  status bar shows the buttons while a controller is in use. xv's `menu_buttons` setting applies.

**G8.3 · From the sofa.** (P3, M)
As a player at a TV, I can read the app from three metres.
- **Done when:** a large layout shows only machines, games and settings. It needs a drawing first.

### G9 · Settings

*As a user, I set things once and they hold everywhere.*

**G9.1 · The dialog.** (P1, M) · `Settings`
As a user, I can change xv's settings without editing a file.
- **Done when:** the pages are Appearance, Sessions, Keyboard, Controller, Sharing and Advanced. Every
  setting about sessions or sharing is a key in xv's `config.toml`, and comments in that file survive.
  Appearance belongs to the app. Editing the file changes the open dialog.

**G9.2 · Settings for one machine.** (P2, S) · `Settings`
As a user, one machine can differ from the rest.
- **Done when:** picking a machine under "For" shows its values, marks those that differ and can reset
  each. They match `xv hosts show`.

**G9.3 · Change the shortcuts.** (P3, S) · Needs xv
As a user, I can move a session shortcut that clashes with my work.
- **Done when:** the editor refuses clashes, and the session uses the new keys.

---

## 7. Platforms and quality

### G10 · Platforms

*As a user with mixed machines, I have the same app on each of them.*

**G10.1 · macOS.** (P2, L)
As a Mac user, it feels like a Mac app.
- **Done when:** it has a menu bar, ⌘ keys, traffic lights and a Dock menu with recent machines. The
  tray item is in the menu bar. It follows how xxplorer does it (`xxplorer/docs/port-macos.md`).

**G10.2 · Windows.** (P2, L)
As a Windows user, I can install it and connect both ways.
- **Done when:** G0.6's screens match on Windows, and the tray item and Start menu entry work.

**G10.3 · GNOME and X11.** (P3, M)
As a user of another desktop, what cannot work is hidden, not broken.
- **Done when:** G0.6's script passes on a headless GNOME and on X11.

### G11 · Quality

*As the owner, I can trust that it is usable, fast and tested, because each is checked.*

**G11.1 · Usable by everyone.** (P1, M)
As a user of a screen reader or only a keyboard, I can use every screen.
- **Done when:** each control has a role and a name, focus follows the layout, state is never shown by
  colour alone, and the app announces when a session starts, drops and ends.

**G11.2 · Measured.** (P1, M)
As the owner, §1 is a set of results, not hopes.
- **Done when:** a script reports each number of §1 next to `xv HOST`, and runs before each release.

**G11.3 · Tested without real machines.** (P1, M)
As a developer, I can test pairing and a lost network at my desk.
- **Done when:** `xxv-core` has tests against the fake server for connecting, pairing, refusing,
  reconnecting and a crashed session. Each screen has a test for empty, loading, failed and full.

**G11.4 · When it goes wrong.** (P2, S)
As a user, I can report a bug with one click.
- **Done when:** Copy diagnostics copies versions, the graphics card, the route and recent logs of the
  app and the session, without names, addresses, fingerprints or PINs.

**G11.5 · Docs.** (P2, S)
As a user, I can read how to do each thing.
- **Done when:** a README with pictures from G0.6, a man page, and a table of each action and its
  command.

---

## 8. Order of work

| Phase | Stories | At the end |
|---|---|---|
| **1. First session** ← start here | G0.1, G0.2, G0.3, G0.7, G1.3, G1.4, G1.6 | An empty window can open a session on a real machine, with numbers that show it costs nothing |
| 2. A home | G0.4, G0.5, G0.6, G2.1, G2.2, G2.4, G2.5, G2.6, G2.8, G3.1, G3.6, G11.3 | Open the app, pair, click, work |
| 3. A daily driver on Linux | G2.7, G3.3, G3.4, G4.1, G4.2, G4.4, G4.5, G4.6, G7.1, G7.2, G7.3, G7.5, G9.1, G11.1, G11.2 | A full day without a terminal |
| 4. Comfort | G2.3 (last frame), G2.9, G2.10, G3.2, G3.5, G4.3, G6.1, G6.2, G6.3, G7.6, G9.2, G11.4, G11.5 | Everything in the main screens is real |
| 5. Everywhere | G10.1, G10.2 | The same on the Mac and Windows |
| 6. More | G5.1, G5.2, G8.1, G8.2 | Tabs, side by side, games |
| 7. Maybe | G1.1, G1.2, G2.3 (live), G5.3, G5.4, G6.4, G7.4, G8.3, G9.3, G10.3 | |

---

## 9. Questions for the owner

| Question | Recommended | Needed by |
|---|---|---|
| Are the screens right? | | Phase 2 |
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
