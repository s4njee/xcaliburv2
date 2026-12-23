# Agent working agreement — xxplorer

xxplorer is a Finder-style file manager for Linux (KDE Plasma, Wayland) in Rust on GPUI + mkit,
meant to replace Dolphin as a daily driver.

## Read first

1. `plan.md` — scope, architecture, milestones. §0 is the map; §9 says which milestone is current.
2. `design/` — the UI source of truth (HTML mockups with inline styles + `mkit-tokens.json`).
   Match it; don't invent chrome.
3. `third_party/mkit/` — full mkit sources. If the folder is missing, run `./scripts/fetch-mkit.sh`.
   mkit's own rules are in `third_party/mkit/AGENTS.md`; component contracts are in
   `third_party/mkit/registry/<component>/spec.md`. Plan §2.3–2.4 lists where everything is.

Everything an agent needs is in this repository or fetched by `scripts/`; do not rely on chat
history or on paths outside the repo. The only external references are the mkit GitHub repo
(`https://github.com/s4njee/mkit`) and crates.io.

## Rules

- Work the current milestone in `plan.md` §9. Out-of-scope ideas go to §10 or §11, not into code.
- Exact (`=`) pins on the GPUI family; mkit by git `rev` matching `scripts/fetch-mkit.sh`
  (`MKIT_REV`). Bump both together, in their own change.
- Don't fork mkit components into this repo. Fix mkit upstream; use a local, uncommitted
  `[patch]` to `third_party/mkit` while the fix is in review (plan §2.1).
- Only `xx-ui` and `xxplorer` crates may depend on GPUI/mkit. Everything else stays headless and
  tested.
- Never hard-code chrome colours: read the mkit theme `Global` (tokens in `design/mkit-tokens.json`).
- `xx-ops` changes need tests, including fault-injection cases (plan §6.5). Data safety beats speed.
- Filenames are bytes (`OsStr`/`OsString`); never `to_str().unwrap()` a path.
- Before claiming done: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`. Report what you ran and what you could not check (e.g. Wayland-only
  behaviour needs a manual run on KWin).
- Record decisions in `plan.md` §11 and spike outcomes in `spikes/<name>/RESULTS.md`.
- End-to-end checks: `scripts/e2e/*.sh` on a private bus (`dbus-run-session --config-file=scripts/e2e/session.conf -- …`,
  output redirected to a file). They read state through the D-Bus `Locations` call. Never claim
  `org.freedesktop.FileManager1` or change `mimeapps.list` on the owner's real session.
- On a Mac: `scripts/mac/e2e.py`, `shots.py` and `budgets.py` (docs/port-macos.md). They don't
  touch the owner's files, settings or clipboard, or take the keyboard.
- Real-input GUI checks (KWin Wayland): `spikes/dnd/drive.py` (uinput pointer/keys, KWin window
  placement) + `spectacle -b -n -a -o FILE`. It moves the owner's real pointer; keep runs short.
