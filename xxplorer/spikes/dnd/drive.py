#!/usr/bin/env python3
"""Input driver for the M0 drag-and-drop/clipboard spikes (spikes/dnd/RESULTS.md).

Synthesises real pointer and keyboard input through /dev/uinput (python-evdev) and places
windows through KWin scripting, so drags between xxplorer and Dolphin can be tested end to end
on a live KWin Wayland session.

  drive.py place CAPTION X Y W H     move/resize the first window whose caption contains CAPTION
                                     and activate it
  drive.py drag X1 Y1 X2 Y2 [ctrl|shift]
  drive.py click X Y
  drive.py rclick X Y
  drive.py keys ctrl+a ctrl+c ...
  drive.py type '~/some/path'

With XXPLORER_DRIVE_PID set, every input command first checks that the active window belongs to
that process and exits with an error, sending nothing, otherwise, so input never lands in the
owner's other windows (an Enter once went to a browser that had taken focus).

Coordinates are global logical pixels. Assumes one output at scale 1 (the M0 host: 2560x1440).
"""
import os
import subprocess
import sys
import tempfile
import time

from evdev import AbsInfo, UInput, ecodes as e

SCREEN_W, SCREEN_H = 2560, 1440


def kwin_script(source: str) -> None:
    with tempfile.NamedTemporaryFile("w", suffix=".js", delete=False) as f:
        f.write(source)
        path = f.name
    name = f"xxplorer-spike-{os.getpid()}"
    out = subprocess.run(
        ["qdbus6", "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting.loadScript", path, name],
        capture_output=True, text=True, check=True,
    ).stdout.strip()
    subprocess.run(["qdbus6", "org.kde.KWin", f"/Scripting/Script{out}", "org.kde.kwin.Script.run"], check=True)
    time.sleep(0.3)
    subprocess.run(["qdbus6", "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting.unloadScript", name],
                   capture_output=True)
    os.unlink(path)


def active_pid() -> int:
    """The active window's process ID, from a KWin script's print() in the user journal."""
    marker = f"xxplorer-drive-active-{os.getpid()}-{time.monotonic_ns()}"
    kwin_script(f"print({marker!r} + ' ' + (workspace.activeWindow ? workspace.activeWindow.pid : 0));")
    for _ in range(20):
        out = subprocess.run(
            ["journalctl", "--user", "--since", "-30s", "-o", "cat", "--grep", marker],
            capture_output=True, text=True,
        ).stdout.split()
        if len(out) >= 2 and out[-2] == marker:
            return int(out[-1])
        time.sleep(0.1)
    return 0


def guard() -> None:
    want = os.environ.get("XXPLORER_DRIVE_PID")
    if want and active_pid() != int(want):
        sys.exit("drive.py: the test window isn't active; no input sent")


def place(caption: str, x: int, y: int, w: int, h: int, pid: int = 0) -> None:
    # An app id (contains a dot, e.g. dev.xxplorer.Xxplorer) matches exactly on the window's
    # desktop file name, so a caption substring can never grab one of the owner's windows.
    kwin_script(f"""
for (const w of workspace.windowList()) {{
  if ({pid} && w.pid !== {pid}) continue;
  if ({caption!r}.indexOf('.') >= 0 ? w.desktopFileName === {caption!r} : w.caption.indexOf({caption!r}) >= 0) {{
    w.frameGeometry = {{x: {x}, y: {y}, width: {w}, height: {h}}};
    workspace.activeWindow = w;
    break;
  }}
}}
""")


def pointer() -> UInput:
    caps = {
        e.EV_KEY: [e.BTN_LEFT, e.BTN_RIGHT, e.BTN_MIDDLE],
        e.EV_ABS: [
            (e.ABS_X, AbsInfo(0, 0, SCREEN_W - 1, 0, 0, 0)),
            (e.ABS_Y, AbsInfo(0, 0, SCREEN_H - 1, 0, 0, 0)),
        ],
    }
    ui = UInput(caps, name="xxplorer-spike-pointer")
    time.sleep(0.6)  # let libinput/KWin pick the device up
    return ui


def keyboard() -> UInput:
    keys = [getattr(e, n) for n in dir(e) if n.startswith("KEY_") and isinstance(getattr(e, n), int)]
    ui = UInput({e.EV_KEY: sorted(set(k for k in keys if k < 0x2ff))}, name="xxplorer-spike-keyboard")
    time.sleep(0.6)
    return ui


def move(ui: UInput, x: float, y: float) -> None:
    ui.write(e.EV_ABS, e.ABS_X, int(x))
    ui.write(e.EV_ABS, e.ABS_Y, int(y))
    ui.syn()


def drag(x1, y1, x2, y2, mod=None) -> None:
    kb = keyboard() if mod else None
    ui = pointer()
    move(ui, x1, y1)
    time.sleep(0.2)
    ui.write(e.EV_KEY, e.BTN_LEFT, 1)
    ui.syn()
    time.sleep(0.15)
    steps = 60
    for i in range(1, steps + 1):
        move(ui, x1 + (x2 - x1) * i / steps, y1 + (y2 - y1) * i / steps)
        time.sleep(0.016)
    if kb:
        code = e.KEY_LEFTCTRL if mod == "ctrl" else e.KEY_LEFTSHIFT
        kb.write(e.EV_KEY, code, 1)
        kb.syn()
        # Wiggle so the target sees the modifier during motion.
        for dx in (2, -2, 0):
            move(ui, x2 + dx, y2)
            time.sleep(0.05)
    time.sleep(0.4)
    ui.write(e.EV_KEY, e.BTN_LEFT, 0)
    ui.syn()
    time.sleep(0.3)
    if kb:
        kb.write(e.EV_KEY, code, 0)
        kb.syn()
        kb.close()
    time.sleep(0.3)
    ui.close()


def click(x, y, button=e.BTN_LEFT) -> None:
    ui = pointer()
    move(ui, x, y)
    time.sleep(0.15)
    for v in (1, 0):
        ui.write(e.EV_KEY, button, v)
        ui.syn()
        time.sleep(0.08)
    time.sleep(0.2)
    ui.close()


def keys(combos) -> None:
    kb = keyboard()
    for combo in combos:
        alias = {"ctrl": "LEFTCTRL", "shift": "LEFTSHIFT", "alt": "LEFTALT", "escape": "ESC", "return": "ENTER"}
        parts = [getattr(e, "KEY_" + alias.get(p, p.upper())) for p in combo.split("+")]
        for k in parts:
            kb.write(e.EV_KEY, k, 1)
            kb.syn()
            time.sleep(0.03)
        for k in reversed(parts):
            kb.write(e.EV_KEY, k, 0)
            kb.syn()
            time.sleep(0.03)
        time.sleep(0.15)
    kb.close()


SHIFTED = {"~": "GRAVE", "_": "MINUS", ":": "SEMICOLON", "?": "SLASH", "+": "EQUAL"}
PLAIN = {"/": "SLASH", "-": "MINUS", ".": "DOT", " ": "SPACE", "`": "GRAVE", ";": "SEMICOLON", "=": "EQUAL"}


def type_text(text) -> None:
    kb = keyboard()
    for ch in text:
        shift = ch in SHIFTED or ch.isupper()
        name = SHIFTED.get(ch) or PLAIN.get(ch) or ch.upper()
        code = getattr(e, "KEY_" + name)
        if shift:
            kb.write(e.EV_KEY, e.KEY_LEFTSHIFT, 1)
        kb.write(e.EV_KEY, code, 1)
        kb.syn()
        kb.write(e.EV_KEY, code, 0)
        kb.syn()
        if shift:
            kb.write(e.EV_KEY, e.KEY_LEFTSHIFT, 0)
            kb.syn()
        time.sleep(0.02)
    time.sleep(0.1)
    kb.close()


def main(argv):
    cmd, *rest = argv
    if cmd in ("drag", "click", "rclick", "mclick", "type", "keys"):
        guard()
    if cmd == "active-pid":
        print(active_pid())
    elif cmd == "place":
        place(rest[0], *map(int, rest[1:6]))
    elif cmd == "drag":
        drag(*map(float, rest[:4]), rest[4] if len(rest) > 4 else None)
    elif cmd == "click":
        click(*map(float, rest[:2]))
    elif cmd == "rclick":
        click(*map(float, rest[:2]), button=e.BTN_RIGHT)
    elif cmd == "mclick":
        click(*map(float, rest[:2]), button=e.BTN_MIDDLE)
    elif cmd == "type":
        type_text(rest[0])
    elif cmd == "keys":
        keys(rest)
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
