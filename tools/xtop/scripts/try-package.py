#!/usr/bin/env python3
"""Install a packed xtop as someone new to it and as someone who had it, and start both.

  try-package.py xtop-NAME.tar.gz

It never touches the settings of whoever runs it: each start has a home folder of its own.
"""
import fcntl, os, pty, re, select, struct, subprocess, sys, tempfile, termios, time

OLD_SETTINGS = """theme: personal
themes:
  personal:
    extends: md7-tokyo-night
    colors:
      cpu: "#7dcfff"
    border: rounded
"""


def start(xtop, home):
    """Its screen after two samples, once `q` has ended it well."""
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
    env = {"HOME": home, "PATH": os.environ["PATH"], "TERM": "xterm-256color", "LANG": "C.UTF-8"}
    child = subprocess.Popen([xtop], stdin=slave, stdout=slave, stderr=slave, env=env,
                             start_new_session=True)
    os.close(slave)
    drawn, asked, end = b"", False, time.monotonic() + 30
    while time.monotonic() < end and child.poll() is None:
        if select.select([master], [], [], 0.2)[0]:
            try:
                drawn += os.read(master, 1 << 16)
            except OSError:
                break
        if not asked and time.monotonic() > end - 25:
            os.write(master, b"q")
            asked = True
    code = child.wait(5)
    text = re.sub(rb"\x1b\[[0-9;?]*[a-zA-Z]", b"", drawn).decode(errors="replace")
    assert code == 0, f"xtop ended with {code}: {text[-500:]}"
    assert "PID" in text, f"no process table: {text[-500:]}"
    return text


def oldest_glibc(xtop):
    needs = re.findall(rb"GLIBC_2\.(\d+)", open(xtop, "rb").read())
    return max(map(int, needs))


def main():
    with tempfile.TemporaryDirectory() as folder:
        subprocess.run(["tar", "-xzf", sys.argv[1], "-C", folder], check=True)
        xtop = os.path.join(folder, os.listdir(folder)[0], "xtop")
        print(subprocess.run([xtop, "--version"], check=True, capture_output=True,
                             text=True).stdout.strip())
        if sys.platform == "linux":
            assert oldest_glibc(xtop) <= 28, "needs a newer glibc than 2.28"
        for settings in (None, ".config/xtop/config.yaml", ".config/xcalibur/xtop.yaml"):
            with tempfile.TemporaryDirectory() as home:
                if settings:
                    path = os.path.join(home, settings)
                    os.makedirs(os.path.dirname(path))
                    with open(path, "w") as file:
                        file.write(OLD_SETTINGS)
                start(xtop, home)
                if settings:
                    assert open(path).read() == OLD_SETTINGS, "starting it changed the settings"
                print(f"starts with {settings or 'no settings'}")


if __name__ == "__main__":
    main()
