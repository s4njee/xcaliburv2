# xxv design reference

The source of truth for how xxv looks. Drawn on 2026-12-23 with xxplorer's design system. Nothing
here needs access to claude.ai. The owner also has the screens on a private canvas,
"xxv screens" (`https://claude.ai/artifact/SwHEjphuVmpbfGJ9wETnJ4`); the files here win if the two differ.

## Screens

Open any `.dc.html` in a browser. They are static, with inline styles, and need no server or
script. `png/` has each one rendered at 1x.

| File | What it shows | Stories |
|---|---|---|
| `Main` | Machines as a list, with the detail pane | G2.1, G2.2, G2.4 |
| `Tiles` | Machines as tiles, with the context menu open | G2.3, G2.8 |
| `AddMachine` | Add a machine | G2.6 |
| `Connecting` | Six cards: connecting, pairing, joining as a guest, a failure, a changed identity, in use | G2.5, G2.7, G2.9, G3.1, G3.5, G3.6 |
| `Session` | A session in its window, with the connection panel open | G4.1, G4.3, G4.5 |
| `SessionFullscreen` | Fullscreen with the bar revealed and the session menu open | G4.2, G4.6 |
| `SessionReconnecting` | The network dropped | G4.4 |
| `Split` | Sessions in tabs, two side by side | G5.1, G5.2 |
| `Sharing` | This computer: a request, who is connected, paired devices | G3.3, G3.4, G7.1, G7.3 |
| `Transfers` | Files in both directions | G6.2 |
| `Games` | The games library | G8.1, G8.2 |
| `Settings` | The settings dialog, on Sessions | G9.1, G9.2 |
| `Tray` | The tray menu and the notification for a request (640 × 480) | G3.3, G7.2 |
| `ThemeLight` | `Main` in Light | G0.3 |
| `ThemeBlackbird` | `Main` in Blackbird, with the teal accent | G0.3 |

The other files:

| Path | What |
|---|---|
| `tokens.css`, `tokens.json` | Every colour, size and font of all seven themes, read out of `crates/gui/blackbird/src/theme.rs`, with the red tint in the three dark themes and the proposed teal in the two Blackbird themes |
| `icons-new/` | 13 icons the screens use that the kit does not have yet |
| `canvas.json` | Positions and titles for the canvas; not needed to build |
| `reference/` | xxplorer's design, copied on 2026-12-23 (below) |

The G0 captures live in `png/Frame-macos.png`, `png/Appearance-macos.png` and
`png/SessionMenu-macos.png`.
The [G1 launcher capture](png/SessionLauncher-macos.png) shows a live session on the fake server.
The macOS G2 captures show the [machine home](png/Main-macos.png), [tiles](png/Tiles-macos.png),
[Add a machine](png/AddMachine-macos.png) and [connection failure](png/Connecting-macos.png).
The G9 Settings captures show [Appearance](png/Appearance-macos.png),
[Sessions](png/Settings-macos.png), [Keyboard](png/SettingsKeyboard-macos.png),
[Controller](png/SettingsController-macos.png), [Sharing](png/SettingsSharing-macos.png) and
[Advanced](png/SettingsAdvanced-macos.png). The fixture uses loopback xv servers and sample
inventory rows.
The G10 Linux arm64 X11 captures show the [frame](png/Frame-x11.png),
[Appearance](png/Appearance-x11.png), [Sessions](png/Settings-x11.png) and
[viewer menu](png/SessionMenu-x11.png) on a private Xvfb and Openbox desktop.
The macOS [Sharing capture](png/Sharing-macos.png) shows a connected test viewer and paired
device. The [Games capture](png/Games-macos.png) shows covers supplied by two paired test hosts.
The G11 macOS captures show the [keyboard-opened machine menu](png/ContextMenu-macos.png) and
the [Copy diagnostics action](png/DiagnosticsMenu-macos.png).
The macOS G6 captures show [Transfers](png/Transfers-macos.png), the
[session bar](png/Session-macos.png), the [fullscreen menu](png/SessionFullscreen-macos.png),
and the [recovery card](png/SessionReconnecting-macos.png) during loopback sessions.
On Linux, `../scripts/e2e/themes.sh OUT_DIR` builds xxv and viewer-only xv separately, runs a fake
server on an isolated headless labwc desktop and captures the frame, Appearance and session menu
in all seven themes. It needs labwc, grim, D-Bus, iproute2, a C toolchain with the Wayland and
xkbcommon headers, and support for unprivileged user namespaces. It reuses xxplorer's virtual
keyboard helper with the [wlroots v1 protocol definition](https://github.com/swaywm/wlroots/blob/0855cdacb2eeeff35849e2e9c4db0aa996d78d10/protocol/virtual-keyboard-unstable-v1.xml).

## How to read them

- **Inline styles are the spec.** Sizes are CSS pixels at a UI scale of 100 %. xxplorer ships at 85 %
  by default; the kit scales, so use the numbers as written.
- **Names, addresses, numbers and pictures are sample data.** So are the drawn desktops and the
  game covers: they stand in for video and art.
- The dark screens are xxplorer's **Dark** theme with its **Red** background tint, which is xxv's
  default. The tint is xxplorer's own setting (Settings, Appearance, Background): backgrounds go to
  45 % of the theme's brightness and lean red by at most 2 levels of 255, and borders lean red at their
  own brightness. Text, accents, the light themes and high contrast don't change. The rule is
  `tint_backgrounds` in `crates/gui/blackbird-tokens/src/lib.rs`; `tokens.css` has the results.
- xxplorer's screenshots in `reference/` were taken without the tint. All themes must work; the
  kit carries the differences.

| Part | Dark | Light and Blackbird |
|---|---|---|
| Window | `#050303`, with the content in an inset panel in `#0c0909`: margin 8, radius 10, 1 px border | Sidebar and content edge to edge |
| Sidebar | 240 wide, 28 px rows, radius 6, selection white at 10 %, no bar | 220 wide, 32 px rows, 2 px accent bar at the left of the selection |
| Text | 13/20 Inter, OpenMono for code | 14/20 Geist (Light), IBM Plex (Blackbird) |
| Accent | `#3b5cf6`, focus ring `#a2bcff` | Blue (Light), teal (Blackbird) |
| Header, status bar | 48 and 28 | The same |

- The session window's header is 44 px. In fullscreen it floats 8 px from the top edge.
- **Teal** under Blackbird: accent `#2dd4bf`, text `#99f6e4`, on accent `#0b0c0d`. Under Blackbird
  light: `#0b665e`, `#0f5752`, `#ffffff`. By calculation the accent on each surface it sits on is
  4.5:1 or better; the kit's own test decides (G0.3).
- Status dots always come with a word. Green is connected or online, amber is in use, a hollow
  ring is asleep, offline or not paired.

## Shown here, but not possible with xv yet

The screens show the finished app. These parts need work in xv first (plan.md §3.3): the system,
displays and grants of a machine before you connect to it; "in use" and "Tell me when it's
free"; "Make it view only"; "Stop sharing for an hour"; "Start when I sign in"; several live
pictures; sending files from a running session.

## `reference/`: xxplorer's design

| Path | What | Use it for |
|---|---|---|
| `xxplorer/mac/dark-*.webp`, `light-*.webp`, `blackbird-*.webp` | Screenshots of the shipped app | **The current look.** Start here |
| `xxplorer/*.dc.html` | xxplorer's mockups: `Main`, `ContextMenu`, `ConnectToServer`, `MyComputer`, `Gallery` and more | Structure and spacing. They need a missing `support.js` for their logic, so read the markup |
| `xxplorer/ds/blackbird/` | The Blackbird design system: tokens and component CSS | Exact component metrics |
| `xxplorer/mkit-tokens.json`, `xxplorer/blackbird-tokens.css` | Tokens as first designed | History; prefer `../tokens.json` |
| `xxplorer-design-spec.md` | The GPUI facts and design chapter of xxplorer's plan.md | GPUI facts, row, menu and focus rules. Its colours and fonts are from the first design |
| `screenshots/xxplorer-*.png` | Theme screenshots from the docs | Light, Blackbird and high contrast. The dark one is an older look |
| `icons/` | xxplorer's icons | 24 px box, 2 px stroke, `currentColor` |
| `themes.md` | How themes are picked | Theme names and settings |

Where these disagree with the code, the code wins:
`crates/gui/blackbird/src/{theme,csd,scale,widgets,bb}.rs` and
`xxplorer/crates/xx-ui/src/{theme,widgets}.rs`.

To render a screen again:

```bash
google-chrome --headless=new --hide-scrollbars --window-size=1280,800 --screenshot=out.png "file://$PWD/design/Main.dc.html"
```
