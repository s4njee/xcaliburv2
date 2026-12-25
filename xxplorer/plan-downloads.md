# Plan: a download manager in xxplorer

A Downloads button in the toolbar opens a transfer panel. Paste one or more links, check the
destination (the folder you are in), and press Download. Each file comes down over **4 streams at
once**, like `aria2c -x4 -s4`, and up to 4 files download together. The panel shows each stream's
progress, and it pauses, resumes, retries and opens what it finished.

The mockup is [`design/Downloads.dc.html`](design/Downloads.dc.html).

## Starting point: xs already downloads

`xs-rs` has an aria2-style HTTP(S) downloader in
[`xs/rs/xs-engine/src/download.rs`](../xs/rs/xs-engine/src/download.rs), with tests in
`xs/rs/xs-rs/tests/download.rs`. This plan reuses it. Most of the work is making it a library an app
can drive, then building the queue and the panel.

| The xs downloader already has | Missing for xxplorer |
|---|---|
| Ranged downloads: a one-byte probe, then N even segments on N threads (`-s`, default 4) | A library API. Today it is `pub(super)` inside xs-engine and reachable only through `xs-rs URL…` |
| Up to N files at once (`--max-concurrent-downloads`, default 4), and a per-server cap (`-x`) | Cancel and pause per download. Today one process-wide flag (`IO_CANCELLED`) stops everything |
| Resume. Each saved extent is tied to the representation (ETag, or a checksum the user gave) and to its own XXH3-128 hash, so a changed file is never stitched together | Progress per stream. Today a download reports only its total done and total size |
| A private stage file, published under its final name only when complete and checked | A filename from `Content-Disposition`. Today the name is the URL's last path segment |
| Falls back to one stream when a server ignores ranges, and never mixes two representations | Moving work to a stream that finishes early (aria2 splits the slowest remaining piece) |
| Retries with a wait, timeouts, redirects (refuses HTTPS → HTTP), `--header`, `--checksum` sha256/sha512/blake3 | A speed limit, a queue that survives a restart, and adding links while others run |
| Refuses credentials in URLs; no overwrite unless asked | No C dependency. The stage hash uses xs's C xxhash through `ffi` |

Out of scope, though aria2 does them: BitTorrent, magnet links, Metalink, FTP and SFTP URLs, cookies
imported from a browser, and HTTP/2. ureq speaks HTTP/1.1, as aria2 does for HTTP.

## Where the code goes

AGENTS.md's rules apply: only `xx-ui` and `xxplorer` use GPUI, and `xx-ops` changes need tests,
including injected faults.

| Crate | Owns |
|---|---|
| `xs/rs/xs-download` (new) | The engine taken out of xs-engine: HTTP, segments, stage, resume, checksums. Pure Rust, no GPUI. Its API is a download handle with its own control (pause, cancel) and a progress snapshot per stream |
| `xs-engine` | The `xs-rs URL…` command line, unchanged in behaviour, now calling `xs-download` |
| `xx-ops` | The download queue: concurrency, the per-server connection cap, name conflicts, free-space checks, and a queue that survives a restart (in the session database, `state.sqlite`) |
| `xx-sys` | Platform parts: the origin URL on the file (`user.xdg.origin.url`; `kMDItemWhereFroms` and `com.apple.quarantine` on the Mac), and notifications |
| `xx-ui` | The toolbar button, the panel, the Settings section, and drag and drop of links |

## Decisions this plan makes

- **"4 streams" means 4 connections per file** (the owner confirmed this on 2026-12-16). This is aria2's `-x4 -s4`, and xs's default. Up to 4
  files download together, so up to 16 connections. A per-server cap (8 by default) keeps one site from
  getting all 16. All three are settings.
- **A file is split only when each piece is at least 1 MiB** (aria2's `-k1M`). Smaller files use fewer
  streams.
- **The destination is the folder of the active pane**, read when the panel opens and again when you
  switch panes while the link field is empty. A folder you can't write to, or a remote one (xs://,
  SFTP, a phone), is offered as the destination when it can be written to (DL-04.4). Otherwise files
  go to Downloads, with a note.
- **Nothing is overwritten.** A name that exists gets ` (1)` before the extension, like a browser.
  The partial file is hidden until it's complete (the xs stage), so a half-download never looks like a
  finished file.
- **The queue is xxplorer's, not the system's.** Closing the last window asks, like a running copy
  (MAC-H5's quit rule). Downloads resume at the next start.

## DL-01 — The engine as a library (xs)

Aim: xxplorer can start, watch, pause and cancel one download without touching the rest of the
process. The `xs-rs` command still behaves the same.

| ID | Story | Done when | P | Size |
|---|---|---|---|---|
| DL-01.1 | Move the downloader into a crate, `xs-download`. | `xs-rs URL…` passes every test in `tests/download.rs` unchanged; xs-engine only parses options and draws progress. | P0 | M |
| DL-01.2 | Give each download its own control. | One handle pauses, resumes and cancels; another download in the same process doesn't notice. The CLI maps Ctrl-C onto every handle. | P0 | M |
| DL-01.3 | Report progress per stream. | A snapshot lists each segment's range, bytes done and state (connecting, receiving, retrying, done), the file's total, and the server's answer (ranges or not, ETag or not). Cheap enough to read 10 times a second. | P0 | S |
| DL-01.4 | Name files as the server says. | `Content-Disposition` (`filename*` first, RFC 6266/5987) wins over the URL's last segment. The name is bytes, checked as `safe_name` does today: no `/`, no `.` or `..`, no leading `-`. | P1 | S |
| DL-01.5 | Rebalance the streams. | When a stream finishes, the largest remaining piece is split in two (never below 1 MiB) and the free stream takes the back half. On a server with one slow connection, the 4-stream time is at most 10% over the time of the fastest 3 alone. | P1 | M |
| DL-01.6 | Cap connections per server across downloads. | 4 downloads from one host never open more than the cap (default 8). A queued stream waits rather than failing. | P1 | S |
| DL-01.7 | Limit the speed. | A global limit (off by default) holds the average within 5% over 10 s. | P3 | S |
| DL-01.8 | Drop the C hash. | The stage hash uses the `xxhash-rust` crate, with the same digests, so the crate builds on the Mac with no `LIBRARY_PATH`. Old stage files still resume. | P2 | S |

**DL-01.7 done 2026-12-23** (`xs_download::SpeedLimit`): one limit over every stream of every
download in the list, in KB of 1000 bytes. A stream waits for its turn before it reads, so a pause
loses nothing, and unused time is not made up for in a burst. A change applies to running downloads.
The 5% is a test over ten seconds of a simulated clock. The `xs` command has no option for it.

**Done 2026-12-21: DL-01.1, .2, .3 and .8.**

- `xs/rs/xs-download` holds the engine: `Client` (the settings and the connection pool, shared
  by any number of downloads), `Download::run` (on the caller's thread), `Control` and
  `Progress`. xs-engine keeps the option parsing, the display and the signals.
- **Pause closes the streams' connections.** Each stream saves a checkpoint and asks again from
  there on resume. Without a strong ETag or a checksum a stream can't prove its bytes, so it
  starts its piece again. A single stream from a server without ranges starts the file again. A
  pause costs no retry.
- **Pause and cancel act at a stream's next read.** A server that sends nothing holds them
  until the read times out (`--timeout`, 30 s). Cancelling a stalled download at once would need
  the socket closed under ureq; left for DL-02, if the queue needs it.
- Ctrl-C reaches every download through its `Control`, at most 150 ms later.
- Snapshots give each stream's range, bytes and state (connecting, receiving, retrying,
  paused, done, stopped), the total, and the server's answer (ranges, ETag or Last-Modified).
  1,000 take well under a second in a debug build.
- The user agent stays `xs-rs/VERSION`: it is part of a stage's key, so a new name would stop
  older partial downloads resuming. The stage hash is `xxhash-rust`'s XXH3-128, tested against
  the C library's.
- Tests: `tests/download.rs` unchanged (6); `xs-download` unit tests (6) and
  `tests/control.rs` (3: two downloads in one process, pausing, resuming and cancelling one).

**Done 2026-12-21: DL-01.4.**

- The name comes from the answer to the first request, before anything is staged. `filename*`
  (UTF-8 or ISO-8859-1) wins, then `filename`, then the URL. `Request::rename` turns this on; xs
  sets it only when the user named no file. `Download::path()` gives the name in use.
- A server's name is refused, not repaired, when it has a slash, a backslash or a control
  character, is `.` or `..`, starts with `-`, or is over 255 bytes. The next candidate is used.
  Names taken from a URL now follow the same rules, so xs refuses a URL ending in `/-x` unless
  given an output name.
- Existing files are kept, as before. With `--allow-overwrite`, two URLs that a server gives one
  name don't replace each other: the second fails. (DL-02's queue adds ` (1)` instead.)
- `--dry-run` doesn't ask the server, so it lists the URLs' names.
- A partial download staged under its URL's name before this change starts again if the server
  gives another name, and leaves its old hidden `.xs-download-….part` folder behind.
- Tests: `name.rs` (5), `tests/naming.rs` (5) and one more in xs's `tests/download.rs`.

**Done 2026-12-22: DL-01.5.**

- `pieces.rs` hands out the work. A stream that finishes takes the back half of the largest rest,
  when both halves are at least 1 MiB (or `--min-split-size`, if that is more). The other stream
  carries on with its request and drops the connection at its new end.
- **Two rules beyond the story**, because halving alone leaves a slow stream up to 2 MiB to finish
  by itself. A rest too small to split moves whole to a stream at least twice as fast, if that
  saves over 0.25 s and the slow one has been measured for a second. And a stream known to be slow
  doesn't take work its owner would finish sooner.
- **Measured** on a loopback server with 8 MiB/s per connection and a 96 MiB file: three fast
  connections 4.03 s; four with one at 2 MiB/s 3.85 s, and with one at 0.2 MiB/s 4.16 s (3% over).
  Without the first extra rule the last two took 4.50 s and 11.07 s.
- Resuming: the stage gets a `layout` file at the first split, and each saved prefix names where its
  piece starts, so a record can't be used for another place. Older partial downloads still resume.
- A snapshot can list more pieces than there are connections (DL-03's segment bar draws them all).
- A connection that sends nothing still holds the end of the download until its read times out
  (`--timeout`, 30 s), as for pause and cancel.
- Tests: `pieces.rs` (8), `stage.rs` (1 more) and `tests/rebalance.rs` (4: the timing above,
  resuming a split download, damaged layouts, and 12 seeded runs with dropped connections, pauses
  and restarts).

**Done 2026-12-22: DL-01.6.**

- `hosts.rs` counts the connections to each server over all downloads of one `Client`. A stream over
  the cap waits, and still answers pause and cancel. xxplorer's cap is 8; `xs` has none, as before.
- A refusal now has its status (`Error::Status`), and an untrusted certificate its own error, so the
  queue can say what happened. A request refused before its first byte leaves no partial folder.

## DL-02 — The download queue (xx-ops)

Aim: a queue that is safe with data and survives anything short of a dead disk. Every fault below
has a test (plan §6.5).

| ID | Story | Done when | P | Size |
|---|---|---|---|---|
| DL-02.1 | Queue downloads. | Add, pause, resume, cancel, retry and remove; up to N at once (default 4); new links can be added while others run. Order can be changed. | P0 | M |
| DL-02.2 | Check before starting. | The destination exists and is writable; a known size fits in its free space with 1% to spare, or the row says it doesn't fit and waits; a name that exists becomes `name (1).ext`. | P0 | S |
| DL-02.3 | Keep the queue across a restart. | After `kill -9` at 50%, the next start shows the download paused at its saved bytes; Resume fetches only what was missing (checked by the bytes on the wire). | P0 | M |
| DL-02.4 | Fail clearly, and retry only what can work. | Tests with a fake server: connection dropped mid-stream; ranges ignored; ETag changed between streams; 403, 404, 410, 416, 429 with `Retry-After`, 5xx; TLS error; redirect to HTTP; disk full; destination removed. Each ends in a state and a sentence the panel can show, and only network faults are retried. | P0 | M |
| DL-02.5 | Write down where it came from. | The finished file carries the URL: `user.xdg.origin.url` on Linux (as browsers write it); `kMDItemWhereFroms` and `com.apple.quarantine` on the Mac, so Gatekeeper still checks a downloaded app. | P1 | S |
| DL-02.6 | Verify when asked. | An optional checksum per download (sha256, sha512 or blake3, pasted as `ALGO:HEX` or found in a `.sha256` file beside the URL); a mismatch keeps nothing. | P2 | S |
| DL-02.7 | Send headers per site. | An `Authorization` or other header saved per host, in the keyring rather than the config file, for sites behind a token. | P3 | M |
| DL-02.8 | Stop at once when the server is silent. | Pause, cancel and Ctrl+C take effect within a second while a read waits. Now they wait for the read: 24.6 s in a test with a stalled server, up to the 30 s timeout. | P2 | S |

**Done 2026-12-22: DL-02.1–02.5**, in `xx-ops/src/downloads/`. Tested on macOS only.

- Pause ends the run and Resume starts another from the saved bytes, so a paused download holds no
  connection. Without ranges, or without a strong ETag, it starts over.
- After a restart, unfinished downloads are paused; nothing starts by itself.
- One that doesn't fit waits, and continues by itself when there is room.
- A second xxplorer process can't open the list while the first has it.
- A finished file gets a new file's ordinary permissions; the partial one is private.
- The origin marks are written in xx-ops (`origin.rs`), not xx-sys: they go on the open file, just
  before it gets its name.
- Tests: `tests/downloads.rs` (17, and one ignored that fills a small disk image).

**DL-02.7 done 2026-12-23**, tested on macOS; the Linux keyring only against a fake Secret Service.

**DL-02.8 done 2026-12-23**, tested on macOS. A connection waits in turns of 0.2 s and looks at its
download's pause and cancel between them (`xs-download/src/waiting.rs`). Ctrl+C with a stalled server
took 24.6 s and now takes 0.2 s. Looking up a name and connecting still run to their 15 s timeout.

- Settings ▸ Downloads ▸ Sign-in headers saves a header for a site. The value is in the Keychain or
  the Secret Service; `download-headers` in the settings folder lists the sites and header names.
- A header goes to its own site only, over HTTPS (or to this computer), never after a redirect
  elsewhere. A value that can't be read fails the download before any request.
- A new token doesn't start a partial download over.
- The `xs` command has `--header` and doesn't read these.

## DL-03 — The toolbar button and the panel (xx-ui)

Aim: the panel in the mockup, working with the keyboard and the mouse.

| ID | Story | Done when | P | Size |
|---|---|---|---|---|
| DL-03.1 | Add a Downloads button to the toolbar. | An arrow-into-tray icon between Split and the ••• menu. While anything runs it draws a ring of the overall progress; after a finish, a dot until the panel is opened. Always shown; Settings can hide it, and the menu bar's Go ▸ Downloads stays. Keyboard: Ctrl+Shift+Y (⌥⌘L on the Mac, as in Safari). | P0 | S |
| DL-03.2 | Open the transfer panel. | A popover under the button, 440 px wide, with only a title, the link field, the destination line and the list: no summary, settings button or footer (the button's tooltip has the count and speed). As tall as its rows up to 24 px above the window's bottom (the list scrolls; the add area stays); Escape closes it; it stays open while you navigate, so the destination can follow you. | P0 | S |
| DL-03.3 | Add links. | A one-line field with a Download button beside it; it takes one or more links (paste several lines and it says "3 links"; anything that isn't an HTTP(S) URL is named and skipped). On opening, a link on the clipboard is offered in the field, selected. A link dropped from a browser onto the panel or the button adds it. Enter starts. | P0 | M |
| DL-03.4 | Prefill the destination. | A quiet line under the field, "To xcalibur · Change", names the active pane's folder (the full path in its tooltip); Change opens a folder picker; dropping a folder on it sets it. A remote or read-only folder shows why and falls back to Downloads. | P0 | S |
| DL-03.5 | Show each download. | A row is three things: the name; a thin bar (4 px) split into one segment per stream, each filling on its own; and one muted line with size done and total, speed and time left. No icon, percentage or host (the host is in the tooltip). The rarer states are words on that line, not extra parts. States: waiting, connecting, downloading, paused, verifying, done, failed. A server without ranges draws one bar and says "one stream"; a stream reconnecting turns its segment yellow and says "reconnecting one stream". | P0 | M |
| DL-03.6 | Act on a download. | Actions appear on hover and keyboard focus, except a paused or failed row's one action (Resume, Retry), which stays. Pause/Resume, Cancel (asks if over 100 MB done), Retry, Show in Folder (selects the file in a pane), Open, Copy Link, and Remove from List. A right-click menu holds the same. | P0 | S |
| DL-03.7 | Options for one batch. | In the field's own menu (right-click, or the arrow key Alt+Down), not on the panel: streams for these links (1–16), a checksum, a name for a single link, and Start paused. | P2 | S |
| DL-03.8 | A Downloads section in Settings. | Streams per download, downloads at once, connections per server, speed limit, where links go when no folder is open, clear finished rows (never, on quit, after a day), and whether the toolbar shows the button. Each with a search keyword (S29). | P1 | S |
| DL-03.9 | Tell the user when done. | A system notification for a download that finished or failed while the panel was closed, with Show in Folder; Dock progress on the Mac (MAC-H3's mechanism). The new file is highlighted in any pane showing the folder (`fresh.rs`). | P1 | S |
| DL-03.10 | Words and access. | Every string through `words::pick` where the desktops differ; rows are list items to screen readers with their state and percentage; colours from the theme only. | P1 | S |

**Mostly done 2026-12-22: DL-03.1–03.6 and 03.10**, in `xx-ui/src/downloads/`. Tried in the app on
macOS against a local server: progress, pause, a 404, and continuing after `kill -9`. Adding typed
links is covered by a window test. Not tried on Linux.

- DL-03.1: in the narrowest windows the button is only in the ••• menu.
- Links dropped from a browser onto the panel or the button came with DL-04.1.
- The Mac key is ⇧⌘Y, not ⌥⌘L: the Finder key map already has ⌥⌘L for Go ▸ Downloads.
- Quitting asks while downloads run, and pauses them.

**DL-03.8 and 03.9 done 2026-12-22**, tested on macOS only.

- Settings ▸ Downloads writes `[downloads]` in `config.toml`; a hand edit applies at once. The speed
  limit came with DL-01.7. Tried in the app: the section, hiding the button, a hand edit.
- "Clear on quit" takes the finished rows off at the next start, so quitting stays quick. The list
  now keeps when each download finished; a row from before that counts as old.
- A notice is sent only while xxplorer is behind other apps. With a window in front, the button's
  dot and the new file's glow (the folder watcher already gave it, UI-25) say it. Downloads that end
  together share one notice.
- Downloads count as jobs for the Dock's progress and keep the Mac awake. Covered by tests; the
  notice and the Dock tile have not been looked at on screen, nor anything on Linux.

## DL-04 — Links elsewhere in the app

| ID | Story | Done when | P | Size |
|---|---|---|---|---|
| DL-04.1 | Drop a link on a folder. | A link dragged from a browser onto a folder, a pane's background or a sidebar place downloads into it, and the panel opens. | P1 | S |
| DL-04.2 | Paste a link into a folder. | Paste in a pane with only a URL on the clipboard offers "Download Here" instead of doing nothing. | P2 | S |
| DL-04.3 | Download from the command line. | `xxplorer --download URL… [--to DIR]` adds to the running instance's queue over D-Bus (a new window only if none runs). | P2 | S |
| DL-04.4 | Download into a phone, share or xs:// folder. | The queue writes through the same backend as copies; the stage lives beside the destination when the backend can rename, else locally then copied. | P3 | L |

**DL-04.1 as built** (`xx_sys::link_dnd`, `Shell::drop_files`, `DownloadPanel::take`)
- GPUI passes on only files, so a link travels as a "path" that no file can have: the link itself.
  On Linux the vendored GPUI does that (`patches/gpui-pre-linux-0.3.5-link-drop.patch`). On a Mac
  xxplorer adds to two methods of GPUI's window classes, with no patch.
- It works on folders in every view, a pane's background, tabs, sidebar places, the panel and its
  button. AirDrop and the Trash refuse links.
- If the folder can't take a download (a read-only one), the link waits in the panel's field with
  the reason and the folder it would go to.
- Not done: a real drag from a browser, on KWin and on the Mac (DL-06.2).

**DL-02.6, 03.7, 04.2 and 04.3 as built** (2026-12-23)
- **Checksums.** Each download can have its own (`Download::expect`); the list keeps it, so a
  restart still checks. `Check::Beside` reads `LINK.sha256`, without the link's query, before each
  run. No such file, or none for this file's name, fails the download: what was asked to be checked
  is never fetched unchecked. A file that doesn't match loses everything it had.
- **One batch.** The field's menu sets streams (1, 2, 3, 4, 6, 8, 12 or 16), Start Paused, a name and
  the check. A line under the field says what is set, and adding the links clears it. A name or a
  typed checksum is for one link.
- **Paste.** With only web links on the clipboard, Paste asks: Download Here, or Paste as a Text File,
  which it did before (UI-30).
- **Command line.** The links join the list in the front window's panel, over a new D-Bus method,
  `Download`. A Mac has no such call between instances: a second copy started from Terminal says the
  list is in use.

**DL-04.4 as built** (2026-12-23; `xs_download::can_stage`, `Place::{stage, publish}`,
`xx_ops::downloads::deliver`)
- Each new download tries its folder: a private folder that locks, a file written out of order, and
  records that are replaced. If that works, the partial file is there, as before. If not, it is in
  `download-parts/ID/` beside the session database, and the whole file is copied over under a hidden
  name, then named. The panel says "Copying to …".
- Both ways take the name with `publish_complete`, as conversions do, so a name is never replaced,
  and one that was being taken when the program died is finished by the next run where there are locks.
- A file that comes here first needs room on both disks. The panel says which one is full.
- It keeps going after a restart, and cancelling deletes what is here and there.
- **exFAT was broken:** with no hard links and no rename that refuses to replace, a download came
  down whole and then failed. xxplorer and `xs` both take the name with an empty file first now.
- Tried on a real exFAT image and on a real SFTP mount (loopback; no locks there, so the file comes
  here first). Not tried: SMB, NFS and WebDAV servers, a Linux desktop's GVfs and KIO mounts, and a
  phone, which has no folder in xxplorer yet (PH-*). `xs://` folders are read-only until XXPLORER-N5.

## DL-05 — Benchmark against aria2

Aim: proof that the panel's downloads are as fast as `aria2c` with the same settings, or a list of
what to fix. A spike, `spikes/downloads-bench/`, ending with its `RESULTS.md` and a plan.md §11 row.

**Setup**
- aria2 isn't installed on freya or the Mac. It needs the owner's OK: `pacman -S aria2` on freya,
  and a static build or Homebrew on the Mac.
- Matched settings for both tools: `aria2c -x4 -s4 -j4 -k1M --file-allocation=none
  --allow-overwrite=true --summary-interval=0`, and `xs-rs -s4 -x4 --max-concurrent-downloads=4`.
- A second pair at 16 streams, for the ceiling.
- Each tool runs from `systemd-run` on freya, because Claude's shells run at low priority. The tools
  run alternately, in at least 5 blocks, and the report gives the median and the spread.

| ID | Story | Done when | P | Size |
|---|---|---|---|---|
| DL-05.1 | Build the test servers. | A local server (nginx, `sendfile on`) on loopback and over the LAN from the Mac; the same with `limit_rate 25m` per connection, so streams matter; and a network namespace with 40 ms delay and 0.5% loss (`tc netem`, needs root once). Files: one 4 GiB, 100 × 10 MB, 2000 × 100 KB, all random data with known sha256. | P0 | M |
| DL-05.2 | Run the matrix. | Every file set × every server × both tools, with time, throughput, CPU (user + system), peak memory, bytes on the wire and a sha256 check, as CSV. | P0 | M |
| DL-05.3 | Measure resume and faults. | Kill at 50% then resume: bytes fetched again. A server that ignores ranges. A server that drops one connection a second. | P1 | S |
| DL-05.4 | Measure the app's path. | The same 4 GiB and 100-file runs through `xx-ops` with the panel open, against the CLI: no more than 3% slower, and the UI holds 60 fps. | P1 | S |
| DL-05.5 | Try three public mirrors, politely. | One large file each (a kernel tarball, a Debian ISO, a speed-test file), 3 runs per tool, at quiet hours. Reported apart, since the internet varies. | P2 | S |

The bar: xs is no more than 5% slower than aria2 at the median in every local case. A case that
misses becomes a story in DL-01. The likely ones are DL-01.5 (rebalancing, for the limited and lossy
servers) and the small-file set, where aria2 keeps connections open between files.

## DL-06 — Checks and release

| ID | Story | Done when | P | Size |
|---|---|---|---|---|
| DL-06.1 | A headless check. | `scripts/e2e/dl-panel.sh` on a private labwc and bus: a local server, the button, paste two links, the destination is the folder that was open, both finish, Show in Folder selects them. | P0 | S |
| DL-06.2 | Check on KWin and the Mac. | A real download from a browser drag, a pause across a restart, and the notification, each seen once on screen. | P1 | S |
| DL-06.3 | Write the decisions down. | plan.md §11 rows for the crate split, the defaults and the origin attributes; backlog rows updated as stories land. | P1 | S |

## Release cuts

- **D0, it downloads:** DL-01.1–01.3, DL-02.1, 02.2, 02.4, DL-03.1–03.6 and DL-06.1. Links in,
  files out, 4 streams, with pause and cancel.
- **D1, daily use:** DL-01.4–01.6, DL-02.3, 02.5, DL-03.8–03.10, DL-04.1, all of DL-05, and DL-06.2.
- **D2, extras:** everything else.

## Order of work

1. DL-01.1–01.3: the library. Nothing else can start without it.
2. DL-05.1–05.2 against the library, before any tuning, to know where xs stands.
3. DL-02 and DL-03 together, with DL-06.1 written alongside.
4. DL-01.5–01.6 and whatever the benchmark found, then DL-05 again.
5. D1's rest, then D2.

## Open questions for the owner

- May aria2 be installed on freya and on the Mac for DL-05?
- Should finished rows stay in the list until you clear them (the plan's default), or clear themselves after a day?
