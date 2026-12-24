#!/usr/bin/env python3
"""Drives `xdis2 monitor` in a terminal: monitor.py KEYS=TEXT... -- COMMAND...

For each step it presses the keys and then waits until the text appears. Exits with 1 and prints
the screen when it does not."""
import fcntl
import os
import pty
import re
import select
import struct
import sys
import termios
import time

def screen(output):
    """What the terminal shows: the program moves the cursor and skips cells that stay."""
    cells, row, column = {}, 1, 1
    token = r"\x1b\[(\d+);(\d+)H|\x1b\[[0-9;?]*[A-Za-z]|\x1b\[?[0-9;?]*$|([^\x00-\x1f])"
    for match in re.finditer(token, output.decode(errors="ignore")):
        if match[1]:
            row, column = int(match[1]), int(match[2])
        elif match[3]:
            cells[row, column] = match[3]
            column += 1
    return "\n".join("".join(cells.get((r, c), " ") for c in range(1, 151)).rstrip() for r in range(1, 46))


split = sys.argv.index("--")
steps = [step.split("=", 1) for step in sys.argv[1:split]]
pid, fd = pty.fork()
if pid == 0:
    os.environ["TERM"] = "xterm-256color"
    os.execv(sys.argv[split + 1], sys.argv[split + 1:])
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 45, 150, 0, 0))
code = 0
seen = b""
for keys, text in steps:
    os.write(fd, keys.encode())
    deadline = time.monotonic() + 30
    while text not in screen(seen):
        if time.monotonic() > deadline:
            print(f"after {keys!r}, no {text!r} on:\n{screen(seen)}", file=sys.stderr)
            code = 1
            break
        if select.select([fd], [], [], 0.1)[0]:
            try:
                seen += os.read(fd, 65536)
            except OSError:
                deadline = 0
    if code:
        break
os.write(fd, b"q")
time.sleep(0.2)
os.close(fd)
os.waitpid(pid, 0)
sys.exit(code)
