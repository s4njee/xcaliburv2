# xv backlog: a daily driver

[plan.md](plan.md) gets xv working: every OS pair can view and control every other. This backlog is
what comes after: making xv the remote desktop tool you reach for all day, on every machine you own,
without falling back to anything else.

**The bar:** a full working day across freya (KDE), the MacBook Pro and apollo, switching between
them dozens of times, on Wi-Fi and wired, through sleep, network changes and reboots, with no other
remote desktop tool installed. Connecting takes under two seconds and one short command. Text is as
sharp as on the local screen. Nothing needs a second attempt.

How to read it:
- Items are grouped by priority: **Now** removes friction we hit while testing M1 and M2, **Next**
  makes xv fast and comfortable for heavy use, **Later** makes it a power tool.
- Each item has an ID (`BL-NNN`), a user story, why it matters, and when it is done.
- Where an item finishes or extends a plan.md story, it says which. Items already fully covered by
  plan.md v1 are not repeated here.
- v1 stays CLI only (plan.md). Items here are CLI, config, shortcuts or a small on-screen overlay in
  the viewer window, never menus or settings screens.

---

## Found while testing M1 and M2 (2026-12-08/09)

These are the problems behind the **Now** items, so the reasons stay with them.

| What happened | Effect | Item |
|---|---|---|
| The Wi-Fi network changed; the Mac moved from 192.168.50.248 to 192.168.1.84 | Saved host addresses went stale; SSH and sessions dropped | BL-101, BL-102 |
| Both machines on Wi-Fi | 86–272 ms round trip; 233 audio underruns in 45 s | BL-103, BL-110 |
| The ethernet ports lost link and nobody noticed | xv silently took the slow path | BL-104 |
| xv.app signed ad hoc; the keychain is locked over SSH | Every rebuild cancelled Screen Recording and Accessibility | BL-105 |
| Accessibility granted while the server ran | Control stayed off until a restart | BL-106 |
| "Allow" clicked on the Local Network prompt, taken for Accessibility | Two rounds of confusion over which grant was missing | BL-106, BL-107 |
| Viewing the same desktop, or two machines controlling each other | Pointer feedback loop; tests had to run view only | BL-108 |
| A still Mac screen | About 6 fps and a keyframe on every bitrate change (fixed, not yet checked live) | BL-109 |
| ALSA refused a 5 ms buffer mid-stream (POLLERR) | Audio died until the rebuild-on-error fix | BL-110 |
| Raspberry Pi 5 has no H.264 decoder in hardware | 1080p60 in software on four Arm cores | BL-111 |

---

## Now: friction we already hit

### BL-101 · Sessions survive a network change
As a viewer on a laptop, when my Wi-Fi changes or roams, my session carries on.
- **Why:** moving networks is routine for a laptop, and it ended every connection in the M2 run.
  Finishes plan.md XV-1101 (network blips) for the case where an address changes outright.
- **Done when:** switching the viewer or the server between two networks, or Wi-Fi to wired, resumes
  the session within 3 s without pairing again; the window shows "reconnecting" meanwhile; held keys
  are released on the server.

- **Status (2026-12-09): done in code and tested headless. The window and a real Wi-Fi roam have
  not been seen.**
  - A supervisor thread (`crates/xv/src/reconnect.rs`) watches the connection and calls it dead
    when any of these happens:
    - QUIC reports a timeout or reset;
    - the local address it used goes away;
    - no media arrives for 1 s and a 700 ms handshake probe gets no answer.

    A still, silent screen therefore costs one probe a second, not a false alarm.
  - Reconnecting:
    - The host is found again by its identity on every route (BL-102), so a new address or
      interface works.
    - Retries back off from 0.25 s to 1 s and give up after 60 s.
    - A server that no longer accepts the device ends the session at once with its reason. So do a
      revoked device and a server that stopped the stream.
    - No re-pairing is needed: the device key and pinned fingerprint are reused.
  - The window stays open:
    - It follows the new connection, and the title says " — reconnecting…" in the meantime.
    - Held keys and buttons are forgotten locally. The server releases them when the old session
      ends (XV-403).
  - Streetlight host-core: a new connection from the same device now takes over that device's
    session at once, instead of answering "host busy" until the old one times out (6 s).
    Host-core's tests pass.
  - Tests:
    - New e2e `a_viewer_rides_out_a_server_restart`: the server is killed and restarted on the same
      port, and a headless viewer reconnects and finishes normally.
    - Live: a Mac server was frozen for 4 s mid-stream over Wi-Fi. Freya noticed in 1.7 s and
      reconnected 4.5 s after noticing, about 2 s after the server came back.

      The retry backoff cap was then lowered from 2 s to 1 s, so that gap should shrink. That
      makes the 3 s target reachable once the network itself is back.
  - Still to see:
    - a laptop actually changing Wi-Fi networks;
    - the window's "reconnecting…" title;
    - `xv ssh` sessions, which do not reconnect, since their server ends with the session.

### BL-102 · Hosts are found by identity, not address
As a user, `xv mac` reaches my Mac wherever it is on the network.
- **Why:** saved hosts kept the old 192.168.50.x addresses after the network change.
- **Done when:** a saved host is tried at its last address, its mDNS name, and any address mDNS
  announces for its fingerprint, in parallel, with the first verified identity winning; the saved
  address updates on success; `xv hosts` shows where each host was last seen and when.

- **Status (2026-12-09): done.**
  - `xv NAME` probes, in parallel, the address typed, the host's saved addresses, and up to 8
    routes it answered on before. It also browses mDNS for 800 ms in parallel. Each probe is a
    QUIC handshake only, so it checks the fingerprint without starting a session.
  - New in Streetlight client-core: `probe()`. Host-core now logs probes at debug level.
  - New in xv: `route.rs` and `routes.json` beside `hosts.json`. `xv hosts` shows a LAST SEEN
    column ("192.168.1.84 via wlan0, 3 min ago"), and `--json` adds the routes.
  - Servers announce `fp=` (their fingerprint) and `addrs=` (every LAN address) in their mDNS
    record.
  - If a saved address now answers as another server, the error is still exit 4 (identity
    changed). If an address only learned along the way does, it is just someone else's address now.
  - Verified:
    - On freya: every saved address dead, and the host was found again by fingerprint over mDNS.
    - Against a fake-capture server on the Mac over Wi-Fi.
    - A new e2e case: the saved address goes dead, and the remembered route still connects.
    - Unit tests for ranking and memory.
  - Not verified: a real network change on the Mac. That is BL-101.

### BL-103 · xv picks the fastest path and says which
As a user with wired and Wi-Fi links, xv uses the wired one when both work.
- **Why:** both machines sat on Wi-Fi with an idle 10G link between them.
- **Done when:** when a host answers on several addresses, xv measures each and prefers the lowest
  round trip, wired first on a tie. The connect line names the path ("via enp20s0u1, 0.4 ms"). The
  stats show the interface. `--via ADDR|IFACE` forces one.

- **Status (2026-12-09): done, but the wired preference has not been seen choosing between machines.**
  - Routes are ranked by handshake round trip. A route within 25% (+0.5 ms) of the fastest wins if
    its link ranks better: this machine, then wired, unknown, tunnel, Wi-Fi.
  - Container and VM bridges come last whatever their speed. A local Docker bridge passed the
    handshake but its media port was blocked, so the stream stalled.
  - The connect line names the path: "(192.168.1.84:47810, via wlan0, Wi-Fi, 33 ms)".
  - `--via ADDR|IFACE` forces one address or one local interface.
  - Link kind:
    - Linux reads sysfs.
    - macOS reads `networksetup -listallhardwareports`, which is untested on the Mac.
  - Speed: the first frame arrives 1.5–1.95 s after Enter, on Wi-Fi averaging 40 ms ping, in a
    debug build. A second probe round for mDNS-found addresses waits at most 300 ms (or 3× the
    best RTT) once a route is in hand.
  - Found while testing: the freya ⇄ Mac cable (enp18s0 192.168.2.2 ⇄ en4 192.168.2.1) shows
    10G link on both ends, but ARP fails both ways. The Mac's `addrs=` record still told freya
    about 192.168.2.1; it did not answer, so xv stayed on Wi-Fi. Once the cable carries traffic,
    rerun `xv mbp-test` to confirm it picks the cable.

### BL-104 · `xv doctor` checks the network too
As a user, `xv doctor HOST` tells me why a connection is slow or failing.
- **Why:** dead ethernet links, a firewall, or macOS Local Network privacy all looked the same:
  "slow" or "no route to host". Extends plan.md XV-404.
- **Done when:** it reports link state of every wired interface, the route to HOST, round trip and
  jitter over 5 s, UDP 47810/47811 reachability both ways, and on macOS whether Local Network is
  allowed. Each problem comes with its fix.

- **Status (2026-12-09): done for the network. The local capture, encode and decode checks of
  plan.md XV-404 are still to do.**
  - `xv doctor [HOST] [--json] [--no-stream]` is in `doctor.rs`; until now `xv doctor` was a
    "not yet" stub.
  - This computer:
    - Each wired, Wi-Fi and tunnel interface, with link state, speed and addresses. Linux reads
      sysfs; macOS reads `ifconfig` and `networksetup`.
    - Unused wired ports go on one line. A port with an address but no link gets a warning.
    - Whether an xv server is running here.
  - Path to HOST:
    - Every saved address, remembered route and mDNS-announced address (3 s browse), each
      resolved, routed and probed.
    - Each silence is explained from ping and the error:
      - ping answers, so xv is not running there or a firewall blocks UDP 47810/47811;
      - no ARP reply on the link;
      - no answer at all, so the computer is asleep or off;
      - on macOS, "no route to host" while ping works, so Local Network privacy, with the
        System Settings path.
    - A different fingerprint at an address is reported.
    - 5 s of ping on the best route gives average, jitter and loss, and warns on Wi-Fi jitter.
    - It warns when HOST is reached over Wi-Fi while a wired port has no link.
    - A 2-second headless test stream proves media arrives.
  - Exit codes: 0 when clean, 1 for problems, 2 when HOST cannot be reached.
  - Verified on freya and the Mac:
    - It reported freya ⇄ Mac Wi-Fi jitter of 20–87 ms.
    - It found the cable problem: "192.168.2.1 via enp18s0 (wired): nothing answers at this
      address on the link (no ARP reply)".
    - On the Mac, one run caught en4 with no link. en4 now negotiates 100 Mbit/s while freya's
      enp18s0 says 1 Gbit/s, so the cable is flapping or faulty.
    - The router (pings, no xv) and an unused address (silent) were each explained correctly.
  - Not verified: the macOS Local Network diagnosis. Processes started from SSH are exempt, so it
    needs a run from Terminal or the app with Local Network turned off.

### BL-105 · macOS grants survive rebuilds and upgrades
As a Mac user, I grant Screen Recording and Accessibility once.
- **Why:** ad hoc signing cancels both grants on every build; over SSH the keychain is locked, so
  `make-app.sh` cannot use the Apple Development identity. Finishes plan.md XV-602.
- **Done when:** `scripts/macos/make-app.sh` reports codesign's error instead of falling back
  silently (done locally 2026-12-09; not yet run on the Mac); a self-signed certificate in a dedicated xv keychain (created once, unlocked by xv
  itself) signs builds over SSH too; a rebuild keeps both grants, checked on the Mac.

### BL-106 · Permissions are picked up live and explained precisely
As a Mac user, granting a permission takes effect without restarting the server, and I know
exactly which switch to turn on.
- **Why:** Accessibility needed a restart; Local Network and Accessibility were confused.
- **Done when:** the server re-checks Screen Recording and Accessibility every few seconds and
  upgrades the session (view only → control) when they appear, telling the viewer; `xv server` and
  `xv doctor` list each grant as on/off by its exact System Settings name, and open the right pane
  with `--fix`.

- **Status (2026-12-09): done in code, apart from Screen Recording, which macOS cannot apply live.
  The Accessibility pickup has not been seen live.**
  - Accessibility:
    - A server that started view-only for lack of Accessibility re-checks it every 2 s, without
      prompting.
    - When it appears, the server turns control on, which ends any session that could now have
      control.
    - The viewer reconnects by itself (BL-101) and prints "reconnected …, with control".
  - Screen Recording: macOS applies this grant only to a process started after it. The server
    still exits with code 10 and names the pane. Asking for both grants at once remains, so one
    visit to System Settings is enough.
  - `xv doctor` on macOS lists both grants by their System Settings names (on macOS 26: "Screen &
    System Audio Recording", "Accessibility"). Each line says what the grant is for and which app
    it belongs to: xv.app, or the terminal.
  - `xv doctor --fix` opens each missing pane. Local Network gets an info line, because macOS
    cannot be asked about it.
  - Verified on the Mac over SSH: Screen Recording reads not allowed, Accessibility allowed.
  - Still to check by hand: turn Accessibility on while `xv server` runs from xv.app, and watch a
    viewer gain control.

### BL-107 · One-step macOS setup
As a new Mac user, `xv setup` gets everything in place in one sitting.
- **Done when:** it builds or installs xv.app, signs it (BL-105), triggers the three prompts in a
  fixed order with one line about each ("next, macOS will ask about…"), waits for each grant, and
  finishes with a test capture and test input event.

### BL-108 · Input can never loop
As a user, a viewer showing its own desktop, or two machines controlling each other, never sends
the pointer round in circles.
- **Done when:** a server refuses control from a viewer running on the same machine (same identity
  or same session) and says why; input that xv itself injected is tagged and never forwarded by a
  viewer on that machine (macOS already tags events; Linux needs it); a test proves both.

- **Status (2026-12-09): done in code. The two-computer case has not been tried with real windows.**
  - Viewing itself:
    - The viewer compares the server's fingerprint with this computer's own server identity. If
      they match, it goes view-only and says why.
    - The server compares the session's viewer fingerprint with this computer's own viewer
      identity. If they match, it drops that viewer's input and says why.
    - The server holds a session's input until it has decided, so no event slips through in the
      first 50 ms.
    - New in Streetlight host-core: `Status.client_fingerprint`.
  - Two computers controlling each other: the backlog asked for injected input to be tagged.
    Linux uinput and winit cannot carry a tag, so xv uses a time window instead.
    - A new `Guard` in xv-server wraps every backend and records when it last injected input.
    - `xv server status` reports this as `input_ms_ago`.
    - A viewer polls its own computer's server every 200 ms. While input was injected there in
      the last second, it holds its input back, releases held keys, and shows "input paused:
      this computer is being controlled" in its title.
  - Tests:
    - An e2e case for a computer viewing itself: the viewer views only and the server logs its
      own viewer.
    - A unit test for the guard.
    - A test of the hold watcher against a stub control socket.
  - Still to check by hand: windows on freya and the Mac controlling each other, which needs
    the signed xv.app with Accessibility.

### BL-109 · Still screens stay sharp and cheap
As a viewer, a still desktop arrives at full quality within a second and then costs nearly nothing.
- **Why:** the Mac sent about 6 fps of refreshes and forced keyframes on bitrate changes; static
  text should not keep being re-encoded at video quality.
- **Done when:** confirm live that bitrate changes no longer force keyframes; after 500 ms of no
  change the server sends one high-quality refresh frame (lower QP) and then nothing until the
  screen changes or a keyframe is requested; bandwidth on an idle desktop is under 50 kbit/s.

- **Status (2026-12-09): done in code on macOS, not yet measured live. Linux is not started.**
  - Mac backend:
    - Bitrate changes no longer force a keyframe (done earlier today).
    - The fixed 250 ms idle re-encode, about 4 fps forever, is gone. Once the screen has been
      still for 500 ms, the last picture is encoded three more times, 60 ms apart: each P-frame
      refines the one before. Then nothing is sent until the screen changes or a keyframe is
      requested.
    - VideoToolbox has no per-frame QP control for hardware H.264, so the backlog's "lower QP"
      refresh is done as refinement frames instead.
  - A still screen with no sound now sends no packets at all. BL-101's watcher copes: it probes the
    server once a second instead of calling the link dead.
  - Builds and tests on the Mac.
  - Not measured: keyframes and kbit/s on an idle Mac desktop. That needs `xv server` running from
    the signed xv.app (BL-105), because SSH sessions get no Screen Recording.
  - Linux: Streetlight's KDE capture decides its own idle behaviour. Not looked at yet.

### BL-110 · Audio rides out Wi-Fi
As a viewer on Wi-Fi, audio does not crackle.
- **Why:** 233 underruns in 45 s (Mac viewing KDE) and 207 the other way.
- **Done when:** the playout buffer adapts between 20 and 120 ms to measured jitter and shrinks back
  when the network calms; the output device is chosen with `--audio-device` and survives being
  unplugged; underruns over a 10-minute Wi-Fi session stay under 10.

- **Status (2026-12-09): done. Underruns fell from about 310 a minute to about 2 a minute on this
  Wi-Fi. They are not gone, and the cap is 200 ms rather than the 120 ms planned.**
  - How the playout target is set:
    - It is 10 ms plus the spread of packet transit times over the last 10 s.
    - Each underrun raises a floor by 20 ms. After 15 s without one, the floor falls by 5 ms every
      5 s.
    - Samples more than 40 ms above the target are dropped, so a burst does not leave lasting delay.
  - The stats window and `--stats-json` show `audio_delay_ms`. Every underrun is logged at debug
    level with the delay and spread at that moment.
  - `--audio-device NAME|list`, also settable in config as `audio_device`, picks the output. It is
    picked again when the device is rebuilt.
  - Unit tests cover steady packets (low delay) and jitter followed by calm (the delay rises, then
    comes back).
  - Measured, Mac viewing freya over Wi-Fi (ping jitter 20–87 ms):

    | Run | Underruns |
    |---|---|
    | Before | 233 in 45 s |
    | 120 ms cap, 20 Mbit/s | 13 and 22 per 90 s |
    | 200 ms cap, calm air | 2 in 120 s |
    | 10-minute soak, 200 ms cap | 19 in 600 s |

    In the soak, the delay ended at 134 ms, RTT was 29 ms, and there were 0 decode errors. The soak
    overlapped another stream test on the same Wi-Fi for a while.
  - Why the cap moved to 200 ms: the transit spread at the moment of each soak underrun was 104 to
    306 ms, mostly above 200. Those are congestion episodes: video at high bitrate fills the Wi-Fi
    queue, and audio waits behind it. No playout buffer a person would accept hides that.
  - Follow-ups worth a backlog item:
    - Delay-based bitrate adaptation, so video backs off when queueing delay grows.
    - Marking audio packets for the Wi-Fi voice queue (DSCP EF / WMM).
    - On this pair of machines, fixing the cable (see BL-104), which avoids the problem entirely.

### BL-111 · HEVC where the viewer decodes it in hardware
As a viewer on a Raspberry Pi 5, I get smooth video without burning every core.
- **Why:** the Pi 5 decodes HEVC in hardware but not H.264.
- **Done when:** viewers report which codecs they decode in hardware; servers that encode HEVC
  (VA-API on AMD and Intel, VideoToolbox) pick it for those viewers; the Pi 5 uses its V4L2 HEVC
  decoder; `--codec` still overrides. Also unblocks the M1 soak on the Pi.
- **Status (2026-12-11) · V4L2 Request connected to xv's Linux KMS viewer.** The viewer
  advertises HEVC Main after detecting the Raspberry Pi request decoder and FFmpeg's DRM
  support. `xv doctor` reports the KMS hardware profile, and `--codec hevc` explicitly
  selects it. A live decode and negotiated HEVC session on the Pi remain unverified.
  [Verification details](docs/MATRIX.md#direct-kms-tv-playback)

---

## Next: fast and comfortable for heavy use

### BL-201 · Connect in one word
As a user, `xv` with no arguments lets me pick a host, and `xv mac` connects.
- **Done when:** bare `xv` opens a terminal picker of saved and discovered hosts, most recent first,
  with type-to-filter; host aliases live in `config.toml`; connection to a known host on the LAN
  takes under 2 s from Enter to first picture.
- **Status (2026-12-11) · Terminal picker implemented.** Bare `xv` lists recent saved hosts
  and discovered hosts, filters as you type, and opens the selection with the keyboard or a
  controller. The picker uses the existing paired host names and cached app lists. The
  alias configuration and two-second physical LAN target remain open.

### BL-202 · Per-host profiles
As a user, each host remembers how I like to view it.
- **Done when:** `config.toml` can set, per host or per network, codec, bitrate cap, frame rate,
  display, scaling, audio, view only and key remapping; `--profile NAME` picks a named set;
  `xv hosts show NAME` prints the effective settings and where each came from.

### BL-203 · Crisp text: 4:4:4 and lossless refinement
As a programmer, code on the remote screen is as sharp as local.
- **Why:** 4:2:0 chroma smears coloured text, which matters most for all-day use.
- **Done when:** where both ends support it, xv negotiates H.264 or HEVC 4:4:4, or keeps 4:2:0 for
  motion and sends 4:4:4 refinement for still regions; a side-by-side test of a syntax-highlighted
  editor shows no colour fringing.

- **Status (2026-12-11) · Negotiated KDE 4:4:4 verified end to end.** Work mode
  requests H.264 4:4:4 from servers that offer it. The KDE path captures shared
  RGB frames and encodes them with libx264. Play retains hardware H.264 4:2:0,
  which also serves as the Work fallback when the host lacks 4:4:4. The loopback
  service test verifies the capability, request, fallback and legacy codec list.
  At 800×600, the viewer displayed 25 Work frames and 20 Play frames with zero
  decode errors. `ffprobe` confirmed limited-range BT.709 in both recordings.
  Against a local screenshot of the same syntax-highlighted Vim buffer, mean
  absolute Cb/Cr error on neutral pixels adjoining colored glyphs was 0.36 for
  4:4:4 and 9.20 for 4:2:0 on an 8-bit scale. A lossless fixture also preserved
  all 512 alternating chroma samples. macOS uses the existing 4:2:0 host path.

### BL-204 · The remote desktop fits the window
As a viewer, the remote screen takes my window's size and scale instead of being squeezed.
- **Done when:** `--scale fit|1:1|remote` with 1:1 panning at the edges; with `--resize-remote` a KDE
  server creates a virtual output at the window's size and scale (Streetlight supports this), and
  macOS and Windows follow later; HiDPI windows render at native pixels.

### BL-205 · Each remote display in its own window
As a user with several monitors, I can lay remote displays across mine.
- **Done when:** `--display all --split` opens one window per remote display; windows remember
  their position per host; moving the pointer between them works as on the remote desktop.
  Extends plan.md XV-803.

### BL-206 · Mac ⇄ Linux keyboards just work
As a Mac user on a Linux desktop (or the reverse), shortcuts land where my fingers expect.
- **Done when:** per-host key remapping in profiles (for example Command ↔ Ctrl), a built-in
  `mac-to-linux` preset, and a keyboard grab (plan.md XV-903) that captures Cmd+Tab, Alt+Tab and
  Super while the window has focus, released with Ctrl+Alt+Shift+G.

- **Status (2026-12-11) · KDE shortcut capture and remapping verified.** Per-host
  profiles accept the `mac-to-linux` preset and explicit physical-key maps. The
  viewer tracks remapped keys so two physical keys can hold the same remote key.
  Wayland and XWayland loopback runs forwarded Alt+Tab, Command+C as Ctrl+C and
  Ctrl+T as Super+T. After Ctrl+Alt+Shift+G released the grab, Alt+Tab stayed local.
  A separate Wayland run verified release on focus loss. The Apple Silicon build
  cross-checks the macOS event tap. Live Cmd+Tab on a Mac and Windows shortcut
  capture remain open.

### BL-207 · Type text the clipboard can't reach
As a viewer, I can type my clipboard into a password prompt or console where paste doesn't work.
- **Done when:** Ctrl+Alt+Shift+T types the local clipboard as keystrokes with the server's layout
  (Unicode where the server supports it), at a safe rate, with a length limit and a confirmation
  for long text.
- **Status (2026-12-23) · Built, not tried on a real prompt.** Servers on KDE, macOS and Windows take
  Unicode text; older ones get US keys, and text they cannot type is refused whole. Unit tests cover
  the rate, limit and confirmation. Typing into a password prompt on each server OS is still to be
  checked by hand.

### BL-208 · Clipboard both ways, beyond plain text
As a user, copy on one machine and paste on the other for text, images and links.
- **Done when:** plan.md XV-1001 for text, then images (PNG) and HTML; size-capped; a per-host
  switch; nothing syncs while the window is unfocused unless enabled.
- **Status (2026-12-11) · Verified on KDE Wayland.** Two isolated KDE desktops exchanged
  multiline Unicode, HTML links with plain-text fallback, and PNGs larger than 1 MiB both
  ways. The run verified initial and refocus baselines, suspension while unfocused,
  background opt-in, the per-host switch, and the server's `--no-clipboard`. Loopback
  verified text-only peer compatibility, direction grants, size limits, and rejection
  of stale epochs. The AppKit and Win32 adapters cross-check for Apple Silicon and
  Windows x64. Live clipboard testing on macOS and Windows and a standalone X11 adapter
  remain open.

### BL-209 · Drop files into the window
As a viewer, dragging files onto the window sends them to the remote desktop.
- **Done when:** drag and drop onto the window uses plan.md XV-1002, lands in the remote Downloads
  folder (configurable), shows progress in the overlay, and `xv cp FILE HOST:PATH` does the same
  from a script.
- **Status (2026-12-23) · Built, not tried with a real drop.** Tests cover `xv cp` and the
  folder's limits, but not the window. winit reports no dropped files on Wayland, so there only
  `xv cp` works. The folder is `files_folder` in `[server]`.

### BL-210 · A status overlay instead of the terminal
As a viewer, I can glance at connection quality without a terminal.
- **Done when:** Ctrl+Alt+Shift+S toggles a small overlay with round trip, fps, bitrate, codec,
  decoder, path (BL-103) and audio buffer; a red dot appears on its own when frames stall or loss
  rises; plan.md XV-804 output stays for scripts.
- **Status (2026-12-23) · Built, not seen in a live session.** `--stats` and `--stats-json` still
  print. `--kms` has no overlay.

### BL-211 · The server shows when someone is in control
2026-12-24. `xv server events --json` streams status changes from the authenticated local
control channel. The macOS arm64 loopback test covered pairing and viewer arrival and departure.
xxv's Linux StatusNotifierItem consumes the feed. Native desktop notifications and indicator
coverage remain separate work.

As a server owner, I always know when my desktop is being viewed or controlled.
- **Done when:** a small always-on-top indicator (or the OS's own capture indicator where it exists)
  shows "viewed by NAME" or "controlled by NAME"; a desktop notification on connect and disconnect;
  `xv server events --json` streams the same events.

### BL-212 · Survive sleep, lock and display changes
As a user, closing the laptop or locking the screen doesn't leave a broken session.
- **Done when:** the viewer reconnects after waking; the server pauses on lock and resumes on
  unlock (plan.md XV-605) and follows resolution changes and monitor hotplug without the viewer
  reconnecting.

### BL-213 · Wake hosts that are asleep
As a user, `xv apollo` wakes apollo if it is asleep.
- **Done when:** xv saves each host's MAC address when it pairs; connecting to a saved host that
  doesn't answer sends Wake-on-LAN and keeps trying for 30 s; `xv wake HOST` does just that.
- **Status (2026-12-11) · Implemented, packet and retry verified.** A remembered pairing
  saved the host's NIC information from the authenticated connection. Both a saved-host
  launch and `xv wake HOST` sent the matching magic packet and waited for the pinned identity.
  A sleeping physical NIC still needs verification.
  [Verification details](docs/MATRIX.md#wake-and-launch)

### BL-214 · Always running, approved from anywhere
As a server owner, sharing is always on, and I can approve a new viewer without a terminal.
- **Done when:** plan.md XV-1202 (start at sign-in), plus pairing requests appear as desktop
  notifications with Approve/Deny that carry the PIN check, and `xv server pair` works over SSH.

### BL-215 · Microphone to the remote machine
As a user taking a call on the remote desktop, my local microphone reaches it.
- **Done when:** `--mic` sends the default input device as Opus to the server, which presents it as
  a virtual microphone (PipeWire on Linux, a virtual device on macOS later); off by default; a
  per-device grant on the server.

- **Status (2026-12-23) · Implemented for Linux servers, not yet heard on one.** `--mic` or `mic` in
  the configuration, the `microphone` grant (which `all` leaves out), Ctrl+Alt+Shift+K and a line in
  the session menu. It comes back after a reconnect or a new grant, and the server prints and logs
  its use. An end-to-end test sends a tone to the fake server through the real connection. Still
  open: a real microphone and PipeWire, a virtual device on macOS and Windows, and Streetlight's rule
  that a locked PC takes no microphone, because xv's servers do not report the lock yet.

---

## Later: power tool

### BL-301 · A wall of hosts
As someone looking after several machines, `xv watch a b c` shows them all at once, view only.
- **Done when:** a grid of live thumbnails at low frame rate and bitrate; clicking one opens a full
  session; hosts that go offline show when they were last seen.

### BL-302 · Switch hosts with a keystroke
As a user hopping between machines, I switch sessions without closing anything.
- **Done when:** one viewer process holds several sessions; Ctrl+Alt+Shift+Left/Right (or 1–9 with
  a modifier) cycles hosts; background sessions idle at minimal bitrate and resume instantly.

### BL-303 · Take over a session from another device
As a user, the session I started on my desk follows me to my laptop.
- **Done when:** connecting from a second paired device offers "take over"; the first viewer goes
  view only or disconnects; builds on multiple viewers (plan.md v2).

### BL-304 · Share one window or a region
As a user, I can show a single application instead of the whole desktop.
- **Done when:** `xv server --window NAME|ID` and `--region X,Y,W,H`; input is confined to it;
  supported where the capture API allows (ScreenCaptureKit, KWin, Windows Graphics Capture).

### BL-305 · Scripting hooks
As a power user, I can run my own commands when sessions start and end.
- **Done when:** `config.toml` hooks `on_connect`, `on_disconnect`, `on_control` run a command with
  host and device in the environment (for example lock the server screen when the viewer leaves,
  or pause music); hooks have a timeout and their failures are logged, never fatal.
- **Status (2026-12-23) · Built.** `[server.hooks]`, `[viewer.hooks]` and `[hosts.NAME.hooks]`. An
  end-to-end test covers the server's connect and disconnect hooks and a unit test the timeout, on
  macOS. `xv kvm` does not run the viewer's hooks yet, and Windows is untested.

### BL-306 · Screenshots and short recordings
As a user, `xv shot HOST out.png` and `xv record HOST --for 30s out.mp4` capture the remote screen.
- **Done when:** both reuse a normal session's grant (view permission required); recordings remux
  the received H.264 without re-encoding. (plan.md puts recording out of scope for v1; this is
  after v1.)
- **Status (2026-12-23) · Built, not tried on a real desktop.** The end-to-end test saves a picture and
  a recording from a server with a fixed test picture. Tests read recordings back in MP4 and MKV with
  HEVC. H.264 is the default; `--codec` takes the others.

### BL-307 · Open a URL or file on the other side
As a user, `xv open HOST https://…` opens a link in the remote machine's browser.
- **Done when:** behind its own per-device grant (off by default); URLs only, then files sent with
  BL-209; the server shows what was opened.
- **Status (2026-12-23) · URLs built; opening files is not.** The grant is `open`. Tests check the
  grant and the addresses, but no real browser was started.

### BL-308 · Pointer and latency that feel local
As a viewer, the pointer and typing feel like the local machine.
- **Done when:** plan.md XV-905 (local cursor), zero-copy decode and present (XV-805), 120 Hz streams
  for ProMotion and high-refresh displays, and a latency budget measured end to end: under 30 ms
  glass to glass on wired LAN at 60 fps, tracked in CI on loopback.

### BL-309 · Reach home from anywhere
As a user away from home, `xv desk` works over my VPN or without one.
- **Done when:** Tailscale peers appear in the picker (BL-201) by their tailnet names; profiles switch
  to a low-bandwidth preset when the path isn't LAN; NAT traversal or a relay as plan.md v2
  describes.

### BL-310 · Keep xv current
As a user with xv on several machines, they stay on matching versions.
- **Done when:** `xv update` fetches the release for this OS and checks its checksum; viewers warn
  when a server's version is older or newer in ways that matter; `xv install user@host` (plan.md
  XV-1204) can upgrade.

### BL-311 · An audit trail
As a server owner, I can see who connected, when, from where, and what they could do.
- **Done when:** `xv server log` lists sessions with device, address, duration, permissions used and
  files transferred, kept for 90 days in the server's data directory.
- **Status (2026-12-23) · Built.** `xv server log [DEVICE] [--json]`. End-to-end tests cover paired
  devices, guests and a received folder on macOS. Refused pairings are not sessions and are not
  listed.

### BL-312 · Time-limited guest access
As a server owner helping someone, I can let them in for an hour without pairing their device for
good.
- **Done when:** `xv server invite --for 1h --view-only` prints a one-time PIN and expiry; the guest
  connects with it; access ends on time and the guest is not saved as a device. Extends plan.md
  XV-303.
- **Status (2026-12-23) · Built and tested on loopback.** Guests can only watch, with or without
  `--view-only`, because Streetlight gives a guest nothing else.

---

## Measuring "daily driver"

Track these on the three home machines; each release should not make any of them worse.

| Measure | Target |
|---|---|
| Enter to first picture, known host, LAN | under 2 s |
| Glass to glass latency, wired LAN, 60 fps | under 30 ms |
| Recovery after a network change | under 3 s, no re-pairing |
| Decode errors over a 10-minute session, Wi-Fi | 0 |
| Audio underruns over 10 minutes, Wi-Fi | under 10 |
| Idle desktop bandwidth | under 50 kbit/s |
| Re-granting macOS permissions after an upgrade | never |
