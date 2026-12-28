"""Runs xxplorer for the Mac's checks (MAC-T3 to T5): on a disk of its own, with its own home,
settings and clipboard, driven over its test socket (crates/xx-ui/src/test_socket.rs).

Nothing here needs Accessibility or Screen Recording permission, takes the keyboard from the
person at the Mac, or touches their files, Trash, settings or clipboard. Keys are sent by their
place on a US keyboard, so choose a US layout if yours is another.
"""

import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).absolute()


def build(features, release=False):
    """Build xxplorer with test `features`, in a target folder of its own: the features change
    GPUI, and the usual build would otherwise be made again after each check."""
    target = TARGET / "mac-checks"
    command = ["cargo", "build", "--locked", "-p", "xxplorer", "--bins", "--features", features]
    command += ["--target-dir", str(target)] + (["--release"] if release else [])
    subprocess.run(command, cwd=ROOT, check=True)
    return target / ("release" if release else "debug") / "xxplorer"


class Disk:
    """A disk image, so that the Trash is the image's own and nothing is left behind."""

    def __init__(self, megabytes=512, case_sensitive=False):
        self.folder = Path(tempfile.mkdtemp(prefix="xxplorer-check-")).resolve()
        self.path = self.folder / "disk"
        image = self.folder / "disk.sparseimage"
        filesystem = "Case-sensitive APFS" if case_sensitive else "APFS"
        create = ["hdiutil", "create", "-size", f"{megabytes}m", "-type", "SPARSE",
                  "-fs", filesystem, "-volname", "Checks", str(image)]
        # The system may be busy with another disk for a moment, and says so only without -quiet.
        for left in reversed(range(4)):
            image.unlink(missing_ok=True)
            made = subprocess.run(create, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                                  text=True)
            if made.returncode == 0:
                break
            print(f"hdiutil create: {made.stderr.strip()}", file=sys.stderr)
            if not left:
                made.check_returncode()
            time.sleep(3)
        self.path.mkdir()
        # -owners on: the Trash of a disk that ignores owners is another folder.
        run("hdiutil", "attach", "-quiet", "-nobrowse", "-owners", "on",
            "-mountpoint", str(self.path), str(image))

    def __enter__(self):
        return self

    def __exit__(self, *_):
        for _ in range(10):
            detach = ["hdiutil", "detach", "-quiet", str(self.path)]
            if subprocess.run(detach, stderr=subprocess.DEVNULL).returncode == 0:
                shutil.rmtree(self.folder)
                return
            time.sleep(0.5)
        print(f"could not detach {self.path}; its image stays in {self.folder}", file=sys.stderr)


def run(*command):
    subprocess.run(command, check=True)


class App:
    """One run of xxplorer. `home` holds everything it reads and writes."""

    def __init__(self, binary, home, *args, theme=None, log=None, variables=None):
        self.log = Path(log or home / "xxplorer.log")
        # A socket's path may have 104 characters at most.
        self.sockets = tempfile.mkdtemp(prefix="xx", dir="/tmp")
        path = f"{self.sockets}/s"
        keep = ("PATH", "TMPDIR", "USER", "LOGNAME", "LANG", "SHELL", "RUST_BACKTRACE")
        env = {name: os.environ[name] for name in keep if name in os.environ}
        env |= {"HOME": str(home), "CFFIXED_USER_HOME": str(home), "XXPLORER_TEST_SOCKET": path}
        if theme:
            env["XXPLORER_THEME"] = theme
        env |= variables or {}
        self.started = time.monotonic()
        self.process = subprocess.Popen(
            [str(binary), *map(str, args)], env=env, cwd=home,
            stdout=subprocess.DEVNULL, stderr=self.log.open("a"),
        )
        self.socket = socket.socket(socket.AF_UNIX)
        try:
            self.wait("the test socket", lambda: self._connect(path))
        except Failed:
            self.__exit__()
            raise
        self.lines = self.socket.makefile("r")

    def _connect(self, path):
        if self.process.poll() is not None:
            raise Failed(f"xxplorer ended at once:\n{self.log.read_text()}")
        try:
            self.socket.connect(path)
            return True
        except (FileNotFoundError, ConnectionRefusedError):
            return False

    def __enter__(self):
        return self

    def __exit__(self, *_):
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(10)
            except subprocess.TimeoutExpired:
                self.process.kill()
        self.socket.close()
        shutil.rmtree(self.sockets, ignore_errors=True)

    def ask(self, line):
        self.socket.sendall(f"{line}\n".encode())
        answer = self.lines.readline()
        if not answer:
            raise Failed(f"xxplorer ended during {line!r}:\n{self.log.read_text()[-3000:]}")
        answer = json.loads(answer)
        if "error" in answer:
            raise Failed(f"{line!r}: {answer['error']}")
        return answer["ok"]

    def keys(self, *keys):
        self.ask("key " + " ".join(keys))

    def type(self, text):
        self.ask("type " + text)

    def quit(self):
        self.ask("quit")
        try:
            self.process.wait(20)
        except subprocess.TimeoutExpired:
            stacks = subprocess.run(
                ["sample", str(self.process.pid), "1", "-mayDie"], capture_output=True, text=True
            ).stdout
            raise Failed(f"xxplorer didn't quit in 20 s:\n{stacks}") from None

    def pane(self):
        """The front pane: its folder, how many items it lists (None while it loads), and the
        selected paths."""
        lines = self.ask("locations")
        if not lines:
            return "", None, []
        place, count, *selected = lines[0].split("\t")
        return place, None if count.endswith("…") else int(count), selected

    def at(self, folder, count=None):
        """Wait until the front pane shows `folder`, whole."""
        def there():
            place, listed, _ = self.pane()
            return place == str(folder) and listed is not None and count in (None, listed)
        wanted = f"{folder}" + (f" with {count} items" if count is not None else "")
        self.wait(wanted, there)

    def select(self, path):
        """Select an item of the folder shown by typing its name."""
        self.type(path.name)
        self.wait(f"{path.name} selected", lambda: self.pane()[2] == [str(path)])
        # The next name typed is a new one, not more of this one.
        time.sleep(1.1)

    def wait(self, what, done, seconds=20):
        """Wait for `done()`. A busy machine takes longer, and a healthy one doesn't wait."""
        end = time.monotonic() + seconds
        while not (value := done()):
            if time.monotonic() > end:
                now = f" The pane shows {self.pane()}." if hasattr(self, "lines") else ""
                raise Failed(f"no sign of {what} after {seconds} s.{now}")
            time.sleep(0.02)
        return value


class Failed(Exception):
    pass


def layout_is_us():
    """Whether keys sent by place type what they do on a US keyboard."""
    out = subprocess.run(
        ["defaults", "read", "com.apple.HIToolbox", "AppleSelectedInputSources"],
        capture_output=True, text=True,
    ).stdout
    names = re.findall(r'"KeyboardLayout Name" = "?([^";]+)', out)
    return not names or names[0] in ("U.S.", "ABC", "British", "Australian", "Canadian")
