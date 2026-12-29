# xxv

xxv is the desktop app for [xv](../../tools/xv/README.md). It opens saved and
nearby machines, manages who can view and control your computer, and sends files
without leaving a session.

![The machine list in xxv](design/png/Main-macos.png)

## Install and open

- **Linux.** Run `scripts/install-local.sh` to install xxv and its launcher for
  your user. Install xv on your PATH separately.
- **macOS.** Run `just build` and open xxv with `just run`. Put xv on your PATH.
- **Windows.** Run `scripts/install-windows.ps1 -Source PATH` in PowerShell with a
  folder containing `xxv.exe`, `xv.exe` and any runtime DLLs. Open xxv from the
  Start menu. [Windows verification status](plan.md#g10--platforms)

From the repository, build xv and xxv separately and put the directory
containing both binaries on your PATH. Linux uses separate Cargo build graphs
for the launcher and viewer.

```sh
cargo build --locked -p xv
cargo build --locked -p xxv
xxv
```

Choose a machine and select **Connect**. For a new machine, open **Add** and
enter its name, address or SSH destination. If xxv shows a PIN, type it on the
sharing computer. For a guest invitation, open **Add**, switch to the
invitation flow, and enter the PIN the other person gave you.

In the machine list, use Up or Down to select a machine, Return to connect,
Shift+Return for view only, and Shift+F10 for machine actions. Tab moves between
controls. Use Command+comma on macOS or Control+comma elsewhere for Settings.
In a viewer window, Control+Alt+Shift+O opens the session menu by default.

![The viewer and its session menu](design/png/SessionMenu-x11.png)

## Desktop actions and commands

Run the server commands on the sharing computer. Values such as `HOST`,
`DEVICE` and `FILE` stand for your local selections.

| In xxv | At the terminal |
|---|---|
| Discover nearby machines or refresh the list | `xv list --json` and `xv hosts --json` |
| Search machines or games | Filter the output of `xv hosts --json`, `xv list --json` or `xv apps HOST --json --paired-only` |
| View machine properties or availability | `xv hosts inspect HOST --json` and `xv last HOST --json` |
| Connect, connect view only, or open another window | `xxv HOST`, `xv HOST --view-only`, or another `xxv HOST` invocation |
| Add a machine or pair again after reviewing an identity change | `xv connect -- HOST`. To replace a trusted identity after verifying it, use `xv hosts forget -- HOST` first |
| Start sharing over SSH and connect | `xv ssh USER@HOST` |
| Open an interactive shell | `xxv shell NAME` with an entry in the suite’s hosts.toml |
| Wake, rename, change address, or forget | `xv wake HOST`, `xv hosts rename OLD NEW`, `xv hosts set-address NAME ADDRESS`, `xv hosts forget NAME` |
| Copy a machine address | Read the `address` field from `xv hosts --json` |
| Capture a session picture | Use `xv HOST --save-last-frame` or `xv shot HOST FILE.png` |
| Open sharing or the sharing status item | `xxv --sharing` or `xxv tray` |
| Start, stop, pause for an hour, or resume sharing | `xv server start`, `xv server stop`, `xv server pause --for 1h`, `xv server resume` |
| Follow sharing status or disconnect a viewer | `xv server events --json` or `xv server kick` |
| Approve or refuse a pairing | `xv server pair --stdin --fingerprint FINGERPRINT` or `xv server refuse --fingerprint FINGERPRINT`. Pass the PIN on stdin |
| Invite, withdraw, or join as a guest | `xv server invite --for 60m --view-only`, `xv server invite --cancel`, or `xxv HOST --invited` |
| See paired devices, grants, and history | `xv server devices --json` and `xv server log --json` |
| Change device grants or remove a device | `xv server allow DEVICE PERMISSION`, `xv server deny DEVICE PERMISSION`, or `xv server revoke DEVICE` |
| Enable or disable sharing at sign-in | `xv server agent install` or `xv server agent uninstall` on supported desktops |
| Send while the machine is idle | `xv send HOST FILE...` |
| Inspect, approve, rename, or cancel a local file offer | `xv server files status --json`, `xv server files approve ID DIR --rename NAME`, or `xv server files cancel ID` |
| Send or receive files inside a session | Start `xv HOST --session-pipe` and use its `send_files`, `receive_file`, `refuse_file` or `cancel_transfer` command |
| Change a running session’s display, fit, mode, sound, mic, clipboard, fullscreen or connection panel | Use the [session pipe](../../tools/xv/docs/session-pipe.md) or the viewer menu |
| Raise, cycle or disconnect open sessions | Use the viewer shortcuts or the session pipe’s `raise` and `disconnect` commands |
| Browse or launch games | `xv apps HOST --json --paired-only` or `xv play HOST APP` |
| Open a Settings page or change the look | `xxv --settings --settings-page sessions` or `xxv appearance --theme blackbird --background red` |
| Read, set or reset viewer, sharing or shortcut settings | `xv config show`, `xv config set KEY VALUE`, or `xv config reset KEY`. Add `--host NAME` after `config` for a machine override |
| Copy diagnostics | **More actions → Copy diagnostics** includes recent events from the launcher and viewer. `xxv diagnostics` prints the local report in a terminal |
| Show, hide or resize launcher panes, sort the list, organize tiles, or clear finished transfers | These window controls are available in the launcher |

![Sessions settings](design/png/Settings-macos.png)

The [man page](../../man/xxv.1) covers the command line. The
[design index](design/README.md) links to more native captures.

## Check a build

Run `just check` and `just test` here, and the same commands in
`tools/xv` after changing xv. On a graphical desktop, run
`just test-fixture /absolute/path/to/xv` for the loopback pairing and
reconnect test. The scripts under `scripts/e2e/` exercise the wider machine,
sharing, game and file-transfer workflows.

Use `scripts/e2e/themes.sh OUT_DIR` for the private labwc capture or
`scripts/e2e/themes.sh --x11 OUT_DIR` for Xvfb, Openbox and X11 compositing.

### Before a release

Build release executables and run `just measure XXV XV` for the loopback
smoke. For the reference suite, run it on each of KDE Wayland, macOS and Windows
with an idle paired test host and both stream profiles. For example:

```sh
just measure /path/to/xxv /path/to/xv --host lab --profile 4k60 \
  --background-idle --observations observations.json --output kde-4k60.json
```

The report compares matching xv and xxv trials. It records first-frame timings,
receive-to-presentation latency, viewer mailbox overwrites and transport loss.
It also records cold startup with 50 synthetic saved machines and the launcher's
idle RSS and average CPU usage. The sharing status helper is excluded from this
measurement. The launcher first-frame timer starts when it handles Connect.
Keep the viewer visible during each streaming trial so the compositor can
present frames.

Record display refresh and the p95 frame intervals for scrolling and resizing in
`observations.json` as `display_hz`, `scroll_p95_ms`, and `resize_p95_ms`.
Use `idle_between_status_updates_cpu_percent` for the background trace between
updates. Set `keyboard_and_screen_reader`, `wcag_aa`, and `scaling_sharp` to true
after those audits pass. See [the targets and reference platforms](plan.md#1-the-bar).
Check the six fresh reports with `just release-check REPORT...` before release.
