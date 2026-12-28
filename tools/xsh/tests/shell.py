#!/usr/bin/env python3
"""Log in, run commands, lose connections, forward ports and serve as other programs' ssh."""

import argparse
from contextlib import ExitStack, contextmanager
import errno
import fcntl
import hashlib
import itertools
import json
import os
from pathlib import Path
import pty
import re
import select
import shlex
import shutil
import signal
import socket
import socketserver
import struct
import subprocess
import tempfile
import termios
import threading
import time

from phase1 import config, daemon, environment, listeners, run

SFTP_SERVERS = ("/usr/lib/ssh/sftp-server", "/usr/lib/openssh/sftp-server",
                "/usr/libexec/openssh/sftp-server", "/usr/libexec/sftp-server")


def wait_for(predicate, failure, timeout=10):
    deadline = time.monotonic() + timeout
    while True:
        value = predicate()
        if value:
            return value
        assert time.monotonic() < deadline, failure() if callable(failure) else failure
        time.sleep(.03)


def alive(pid):
    try:
        return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0] != "Z"
    except (FileNotFoundError, ProcessLookupError):
        return False


class Terminal:
    """One xsh client in a pseudo-terminal of its own."""

    def __init__(self, argv, env, rows=24, cols=80):
        self.master, self.slave = pty.openpty()
        self.resize(rows, cols, notify=False)
        self.before = termios.tcgetattr(self.slave)
        self.child = subprocess.Popen(
            argv, env=env, stdin=self.slave, stdout=self.slave, stderr=self.slave,
            start_new_session=True, preexec_fn=lambda: fcntl.ioctl(0, termios.TIOCSCTTY, 0))
        self.seen = b""

    def resize(self, rows, cols, notify=True):
        fcntl.ioctl(self.master, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
        if notify:
            self.child.send_signal(signal.SIGWINCH)

    def read(self, wait=.05):
        if select.select([self.master], [], [], wait)[0]:
            try:
                data = os.read(self.master, 65536)
            except OSError as error:
                assert error.errno == errno.EIO
                return False
            self.seen += data
            return bool(data)
        return None

    def expect(self, pattern, timeout=10):
        """Wait for a pattern, and consume the output through it."""
        deadline = time.monotonic() + timeout
        while True:
            match = re.search(pattern, self.seen, re.S)
            if match:
                self.seen = self.seen[match.end():]
                return match
            assert time.monotonic() < deadline, (pattern, self.seen[-2000:])
            self.read()

    def type(self, text):
        os.write(self.master, text if isinstance(text, bytes) else text.encode())

    def run(self, command, pattern, timeout=10):
        self.type(command + "\r")
        return self.expect(pattern, timeout)

    def finish(self, timeout=10):
        deadline = time.monotonic() + timeout
        while self.child.poll() is None:
            assert time.monotonic() < deadline, ("still running", self.seen[-2000:])
            self.read()
        while self.read(0):
            pass
        assert termios.tcgetattr(self.slave) == self.before, "the terminal's modes were not restored"
        os.close(self.master)
        os.close(self.slave)
        return self.child.returncode


@contextmanager
def dead_link():
    """Drop every packet in silence, as a link does when a laptop leaves. Needs a namespace's root."""
    rules = ("table inet xsh_shell { chain input { type filter hook input priority 0; policy accept; "
             "iif lo meta l4proto udp drop; }; }")
    subprocess.run(["nft", "-f", "-"], input=rules.encode(), check=True)
    try:
        yield
    finally:
        subprocess.run(["nft", "delete", "table", "inet", "xsh_shell"], check=True)


@contextmanager
def no_lanes(port, verdict):
    """Refuse ("reject with tcp reset") or lose ("drop") what TCP lanes carry, also those that exist."""
    # A reset goes to the client, and must not be lost on its way there.
    ends = ("dport", "sport") if verdict == "drop" else ("dport",)
    rules = "".join(f"iif lo tcp {end} {port} {verdict}; " for end in ends)
    table = f"table inet xsh_lanes {{ chain input {{ type filter hook input priority 0; policy accept; {rules}}}; }}"
    subprocess.run(["nft", "-f", "-"], input=table.encode(), check=True)
    try:
        yield
    finally:
        subprocess.run(["nft", "delete", "table", "inet", "xsh_lanes"], check=True)


def free():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def listening(port):
    with socket.socket() as probe:
        return probe.connect_ex(("127.0.0.1", port)) == 0


class Fixture:
    def __init__(self, binaries, root, stack):
        self.binaries, self.root, self.stack = binaries, root, stack
        self.xsh, self.xshd = binaries / "xsh", binaries / "xshd"
        self.server = root / "server"
        self.port, self.sockets = stack.enter_context(listeners(True))
        config(self.server, self.port)
        self.key = self.identity(self.server)
        self.cfg = self.server / ".config/xcalibur/xsh.toml"
        self.clients = {}
        for name, role, grants in (("laptop", "owner", ("login", "forward")), ("desktop", "guest", ("login",)),
                                   ("tool", "owner", ())):
            home = root / name
            config(home, 0)
            run(self.xshd, home, "peers", "add", "apollo", self.key, "--address", f"127.0.0.1:{self.port}")
            run(self.xshd, self.server, "peers", "add", name, self.identity(home), "--role", role)
            if grants:
                run(self.xshd, self.server, "peers", "grant", name, *grants)
            self.clients[name] = home
        for name in (".profile", ".bash_profile"):
            (self.server / name).write_text("unset PROMPT_COMMAND PS0\nPS1='READY> '\n")
        (self.server / ".inputrc").write_text("set enable-bracketed-paste off\n")
        self.killed = set()
        self.audit = self.server / ".state/xcalibur/xsh/audit.jsonl"

    def identity(self, home):
        return json.loads(run(self.xshd, home, "identity", "--json").stdout)["key"]

    def env(self, client="laptop", **extra):
        return environment(self.xsh, self.clients[client]) | {"TERM": "xterm-256color", "LANG": "C.UTF-8"} | extra

    def terminal(self, *argv, client="laptop", rows=24, cols=80, **extra):
        return Terminal([self.xsh, *argv], self.env(client, **extra), rows, cols)

    def call(self, *argv, client="laptop", data=b"", code=0, **extra):
        result = subprocess.run([self.xsh, *argv], env=self.env(client, **extra), input=data,
                                capture_output=True, timeout=60)
        assert code is None or result.returncode == code, (argv, result, self.log())
        return result

    def log_text(self):
        return (self.server / "daemon.log").read_text()

    def log(self):
        return self.log_text()[-3000:]

    def sessions(self, **options):
        return {row["name"]: row for row in json.loads(self.call("apollo", "--sessions", "--json", **options).stdout)}

    def records(self, event):
        lines = self.audit.read_text().splitlines() if self.audit.exists() else []
        return [record for record in map(json.loads, lines) if record["event"] == event]

    def holders(self):
        uid = os.getuid()
        found = []
        for path in Path("/proc").glob("[0-9]*/cmdline"):
            try:
                words = path.read_bytes().split(b"\0")
                # Another run of the same build has its own.
                mine = str(self.root).encode() in (path.parent / "environ").read_bytes()
                if path.stat().st_uid == uid and mine and words[:2] == [str(self.xshd).encode(), b"__hold"]:
                    found.append(int(path.parent.name))
            except OSError:
                pass
        return found


def check_login(fixture):
    term = fixture.terminal("apollo", TERM_PROGRAM="tester", LD_PRELOAD_X="no")
    term.expect(rb"READY> ")
    home = term.run("echo [$0][$PWD][$TERM][$TERM_PROGRAM][$LANG][${LD_PRELOAD_X-unset}]", rb"\[(-\w+)\]\[([^]]+)\]\[([^]]+)\]\[([^]]+)\]\[([^]]+)\]\[([^]]+)\]")
    assert home.groups()[1:] == (str(fixture.server).encode(), b"xterm-256color", b"tester", b"C.UTF-8", b"unset"), home
    term.run("stty size", rb"\n24 80\r")
    term.resize(40, 132)
    # The new size can arrive just after Enter. Bash then redraws the finished command line, and the
    # output starts at its end, without a newline before it.
    term.run("until stty size | grep -x '40 132'; do sleep .05; done", rb"40 132\r")
    term.type("sleep 100\r")
    time.sleep(.3)
    term.type(b"\x03")
    term.run("echo still-$((40+2))", rb"still-42")
    # Job control needs the terminal to be the shell's own.
    term.type("sleep 100\r")
    time.sleep(.3)
    term.type(b"\x1a")
    term.expect(rb"Stopped")
    term.run("kill %1; while [ -n \"$(jobs -s)\" ]; do sleep .05; done; echo gone", rb"\ngone")
    # At a password prompt keys go on a clock, in frames of one size. All of them must arrive, also
    # a burst within one tick and a paste longer than one frame.
    term.type("read -rs -p 'P''W: ' secret; echo; echo got-${#secret}-$secret\r")
    term.expect(rb"PW: ")
    term.type("s3cret")
    time.sleep(.1)
    term.type("x" * 40 + "\r")
    term.expect(rb"got-46-s3cretx{40}\r")
    term.type("\r~?")
    term.expect(rb"detach, and leave the session running")
    term.type("exit 3\r")
    assert term.finish() == 3

    term = fixture.terminal("apollo")
    term.expect(rb"READY> ")
    pid = int(term.run("echo pid=$$", rb"pid=(\d+)")[1])
    term.type("\r~.")
    assert term.finish() == 255
    wait_for(lambda: not alive(pid), "~. left the shell running")

    # Suspended and resumed under a shell's job control, as ssh can be.
    local = Terminal(["bash", "--norc", "-i"], fixture.env() | {"PS1": "LOCAL> "})
    local.expect(rb"LOCAL> ")
    local.run(f"'{fixture.xsh}' apollo", rb"READY> ")
    local.type("\r~\x1a")
    local.expect(rb"Stopped.*LOCAL> ")
    local.run("echo here-$((1+1))", rb"here-2.*LOCAL> ")
    local.type("fg\r")
    time.sleep(.3)
    local.run("echo there-$((1+1))", rb"there-2")
    local.type("exit\r")
    local.expect(rb"LOCAL> ")
    local.type("exit\r")
    assert local.finish() == 0

    plain = fixture.terminal("-e", "none", "apollo")
    plain.expect(rb"READY> ")
    plain.run("~.", rb"~\..*READY> ")
    plain.type("exit\r")
    plain.finish()
    print("Verified a login shell, resizes, job control, escapes and restored terminal modes")


def through(fixture, kind, data):
    """Send data through a remote `cat`, with standard input and output of this kind."""
    with ExitStack() as stack, tempfile.TemporaryDirectory() as folder:
        source, result = Path(folder, "source"), Path(folder, "result")
        ends, seen = [], []
        if kind == "file":
            source.write_bytes(data)
            stdin, stdout = stack.enter_context(open(source, "rb")), stack.enter_context(open(result, "wb"))
        elif kind == "named pipe":
            for path in (source, result):
                os.mkfifo(path)
            # Open for both, so that no open waits for the other end.
            stdin, stdout = (stack.enter_context(open(path, "r+b", buffering=0)) for path in (source, result))
            ends = [open(source, "wb", buffering=0), open(result, "rb", buffering=0)]
        elif kind == "socket":
            (near, stdin), (stdout, far) = socket.socketpair(), socket.socketpair()
            ends = [near.makefile("wb", buffering=0), far.makefile("rb", buffering=0)]
            near.close(), far.close()
        else:
            reader, writer = os.pipe()
            back, out = os.pipe()
            if kind == "non-blocking pipe":
                os.set_blocking(reader, False), os.set_blocking(out, False)
            stdin, stdout = open(reader, "rb", buffering=0), open(out, "wb", buffering=0)
            ends = [open(writer, "wb", buffering=0), open(back, "rb", buffering=0)]
        blocking = [os.get_blocking(end.fileno()) for end in (stdin, stdout)]
        length = len(data)
        with subprocess.Popen([fixture.xsh, "apollo", f"head -c {length}"], env=fixture.env(), stdin=stdin,
                              stdout=stdout, stderr=subprocess.PIPE) as client:
            def feed():
                rest = memoryview(data)
                while rest:
                    rest = rest[ends[0].write(rest[:1 << 20]):]
            if ends:
                feeding = threading.Thread(target=feed)
                feeding.start()
                # A reader that takes its time fills everything on the way.
                time.sleep(.5)
                while sum(map(len, seen)) < length:
                    seen.append(ends[1].read(1 << 20))
                    assert seen[-1], "the output was cut"
                feeding.join()
            assert client.wait(30) == 0, client.stderr.read()
        assert [os.get_blocking(end.fileno()) for end in (stdin, stdout)] == blocking, "the pipe was changed"
        for end in (*ends, stdin, stdout):
            end.close()
        return b"".join(seen) if ends else result.read_bytes()


def check_commands(fixture):
    result = fixture.call("apollo", "printf out; printf err >&2; exit 7", code=7)
    assert (result.stdout, result.stderr) == (b"out", b"err"), result
    assert fixture.call("apollo", "echo", "a  b", "|", "tr a-z A-Z").stdout == b"A B\n"
    assert fixture.call("apollo", "--argv", "--", "printf", "%s|", "a  b", "$HOME", "*").stdout == b"a  b|$HOME|*|"
    assert fixture.call("apollo", "cat; echo end", data=b"typed").stdout == b"typedend\n"
    assert fixture.call("apollo", data=b"echo from-stdin; exit 4\n", code=4).stdout.endswith(b"from-stdin\n")
    assert fixture.call("-n", "apollo", "cat").stdout == b""
    killed = fixture.call("apollo", "kill -9 $$", code=137)
    assert b"SIGKILL" in killed.stderr, killed
    assert b"not paired" in fixture.call("nowhere", "true", code=255).stderr
    assert b"cannot run" in fixture.call("apollo", "--argv", "--", "/no/such/program", code=255).stderr
    assert b"cannot log in as" in fixture.call("nobody-here@apollo", "true", code=255).stderr
    assert b"over xsh, direct" in fixture.call("-v", "apollo", "true").stderr
    assert b"\r\n" in fixture.call("-tt", "apollo", "echo through a terminal").stdout

    payload = os.urandom(48 << 20)
    echoed = fixture.call("apollo", "cat", data=payload).stdout
    assert hashlib.sha256(echoed).digest() == hashlib.sha256(payload).digest()
    for kind in ("file", "pipe", "non-blocking pipe", "named pipe", "socket"):
        assert through(fixture, kind, payload[:20 << 20]) == payload[:20 << 20], kind
    # A reader that goes away closes the pipe on the far side too.
    script = f"'{fixture.xsh}' apollo 'yes; echo status $? >&2' | head -n 1"
    result = subprocess.run(["bash", "-c", script], env=fixture.env(), capture_output=True, timeout=20)
    assert result.stdout == b"y\n", result

    for number, code in ((signal.SIGINT, 130), (signal.SIGTERM, 143)):
        # Background jobs of a shell without job control ignore SIGINT, as with ssh.
        command = "echo $$; sleep 70.5; :" if number == signal.SIGINT else "sleep 70.5 & echo $!; wait"
        child = subprocess.Popen([fixture.xsh, "apollo", command], env=fixture.env(),
                                 stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        pid = int(child.stdout.readline())
        child.send_signal(number)
        assert child.wait(timeout=10) == code
        wait_for(lambda: not alive(pid), "the signal missed the remote process group")
        child.stdout.close()
    # One more waits for the next session.
    sessions = fixture.cfg.with_name("xsh.toml.sessions")
    wait_for(lambda: len(fixture.holders()) <= 1 and not list(sessions.iterdir()),
             lambda: f"a finished command left its holder behind: {fixture.holders()} {list(sessions.iterdir())}")
    print("Verified commands: separate streams, argv, exit statuses, signals, closed pipes, "
          "files, named pipes and sockets, and 48 MiB both ways")


def check_grants(fixture):
    before = len(fixture.records("start"))
    for argv in (("apollo",), ("apollo", "true"), ("apollo", "--sessions")):
        refused = fixture.call(*argv, client="tool", code=255)
        assert b"does not have the login grant" in refused.stderr, refused
    assert len(fixture.records("start")) == before, "a process started for a peer without the grant"
    assert [record["service"] for record in fixture.records("refused")][-3:] == ["shell"] * 3

    # A login that loses its grant ends, at once, with everything in it.
    term = fixture.terminal("apollo", client="desktop")
    term.expect(rb"READY> ")
    pid = int(term.run("echo pid=$$", rb"pid=(\d+)")[1])
    run(fixture.xshd, fixture.server, "peers", "revoke", "desktop", "login")
    assert term.finish() == 255
    wait_for(lambda: not alive(pid), "a revoked login kept its shell")
    run(fixture.xshd, fixture.server, "peers", "grant", "desktop", "login")
    wait_for(lambda: fixture.call("apollo", "true", client="desktop", code=None).returncode == 0,
             "the grant did not come back")

    term = fixture.terminal("apollo", client="desktop")
    term.expect(rb"READY> ")
    pid = int(term.run("echo pid=$$", rb"pid=(\d+)")[1])
    run(fixture.xshd, fixture.server, "peers", "remove", "desktop")
    assert term.finish() == 255
    wait_for(lambda: not alive(pid), "a removed peer kept its shell")
    run(fixture.xshd, fixture.server, "peers", "add", "desktop", fixture.identity(fixture.clients["desktop"]),
        "--role", "guest")
    run(fixture.xshd, fixture.server, "peers", "grant", "desktop", "login")
    print("Verified the login grant, its refusal, and its revocation during a session")


def check_sessions(fixture):
    term = fixture.terminal("apollo", "--session", "build")
    term.expect(rb"READY> ")
    pid = int(term.run("echo pid=$$", rb"pid=(\d+)")[1])
    term.run("MARK=kept", rb"READY> ")
    term.type("\r~d")
    assert term.finish() == 0
    row = fixture.sessions()["build"]
    assert row["clients"] == 0 and row["peer"] == "laptop" and "bash" in row["command"], row
    assert b"build  started" in fixture.call("apollo", "--sessions").stdout

    # Another machine continues it, and the first is told.
    first = fixture.terminal("apollo", "--attach")
    first.expect(rb"READY> ")
    first.run("echo [$MARK]", rb"\[kept\]")
    viewer = fixture.terminal("apollo", "--attach", "build", "--view", client="desktop")
    viewer.expect(rb"\[kept\]")
    viewer.type("echo intruder\r")
    first.run("echo shown-to-$((1+1))", rb"shown-to-2")
    viewer.expect(rb"shown-to-2")
    second = fixture.terminal("apollo", "--attach", "build", client="desktop")
    second.expect(rb"READY> ")
    first.expect(rb"taken over by another client")
    assert first.finish() == 0
    second.run("echo [$MARK] $$", rb"\[kept\] %d" % pid)
    assert b"intruder" not in second.seen and b"intruder" not in viewer.seen
    viewer.type(b"\x03")
    assert viewer.finish() == 0
    second.type("exit 5\r")
    assert second.finish() == 5
    assert b"no session is named" in fixture.call("apollo", "--attach", "build", code=255).stderr

    # A full-screen program is drawn again, in the modes it expects.
    # Bash ignores a Ctrl-C that arrives just as a program it ran ends. So this loop runs none, and the
    # Ctrl-C waits for the end of `stty`.
    term = fixture.terminal("-t", "apollo", "--session", "screen",
                            r"printf '\033[?1049h\033[?25l'; trap 'stty size </dev/tty' WINCH; while :; do read -rt .05 <> <(:); done")
    term.expect(rb"1049h")
    term.type("\r~d")
    term.expect(rb"\x1b\[\?25h\x1b\[\?1049l")
    assert term.finish() == 0
    term = fixture.terminal("apollo", "--attach", "screen", rows=30, cols=100)
    term.expect(rb"\x1b\[\?25l\x1b\[\?1049h")
    term.expect(rb"30 100")
    time.sleep(.3)
    term.type(b"\x03")
    assert term.finish() == 130
    print("Verified named sessions, detaching, attaching, take-over, viewing and full-screen programs")


def check_survival(fixture, server):
    """Everything here must arrive once: through a break, from a killed client, over a restart."""
    counter = "i=0; while [ $i -lt 400 ]; do i=$((i+1)); echo line-$i; sleep .02; done; echo counted"

    # The link goes away and comes back: nothing is missing, and nothing is there twice.
    term = fixture.terminal("apollo")
    term.expect(rb"READY> ")
    term.type("clear; " + counter + "\r")
    term.expect(rb"line-20\r")
    with dead_link():
        before = term.expect(rb"(.*)lost the connection", timeout=40)[1]
        term.type("echo typed-while-away\r")
        time.sleep(fixture.outage)
    term.expect(rb"reconnected", timeout=30)
    after = term.expect(rb"(.*)\ncounted\r", timeout=30)[1]
    lines = [int(number) for number in re.findall(rb"line-(\d+)\r", before + after)]
    assert b"line-400\r" in after and lines == list(range(21, 401)), lines
    term.expect(rb"\ntyped-while-away\r")
    term.type("exit\r")
    assert term.finish() == 0

    # The client is killed. Another picks up the output nobody saw.
    term = fixture.terminal("apollo", "--session", "count")
    term.expect(rb"READY> ")
    term.type(counter + "\r")
    term.expect(rb"line-30\r")
    term.child.kill()
    term.child.wait()
    wait_for(lambda: fixture.sessions()["count"]["clients"] == 0, "the killed client stayed attached", 40)
    term = fixture.terminal("apollo", "--attach", "count")
    match = term.expect(rb"(.*)\ncounted\r", timeout=30)
    lines = [int(number) for number in re.findall(rb"line-(\d+)\r", match[1])]
    assert lines == list(range(lines[0], 401)) and lines[0] <= 31, lines[:5]
    term.run("echo again", rb"\nagain")

    # The daemon restarts under a shell and under a transfer of a command's output.
    digest = "seq 1 400000 | while read -r line; do echo \"$line\"; done"
    command = subprocess.Popen([fixture.xsh, "apollo", digest], env=fixture.env(), stdin=subprocess.DEVNULL,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    head = os.read(command.stdout.fileno(), 1000)
    server["daemon"].close()
    server["daemon"] = ExitStack()
    server["daemon"].enter_context(daemon(fixture.xshd, fixture.server, fixture.sockets))
    rest, errors = command.communicate(timeout=60)
    expected = b"".join(b"%d\n" % number for number in range(1, 400001))
    assert command.returncode == 0 and head + rest == expected, (command.returncode, errors, len(head + rest))
    term.expect(rb"reconnected", timeout=30)
    term.run("echo survived", rb"\nsurvived")
    term.type("exit 6\r")
    assert term.finish() == 6

    # More output than is kept: the client says how much is gone, and shows the rest.
    term = fixture.terminal("apollo")
    term.expect(rb"READY> ")
    term.type("sleep 18; seq 1 900000; echo tail\r")
    with dead_link():
        term.expect(rb"lost the connection", timeout=40)
        time.sleep(8)
    term.expect(rb"bytes of output were not kept", timeout=30)
    term.expect(rb"\n899999\r\n900000\r\ntail\r", timeout=30)
    term.type("exit\r")
    assert term.finish() == 0
    print("Verified sessions and commands across a dead link, a killed client and a daemon restart")


def check_forwards(fixture):
    payload = os.urandom(32 << 20)

    class Handler(socketserver.BaseRequestHandler):
        def handle(self):
            request = self.request.recv(100)
            self.request.sendall(payload if request == b"get\n" else b"echo " + request)

    class Server(socketserver.ThreadingTCPServer):
        allow_reuse_address = True
        daemon_threads = True

    service = fixture.stack.enter_context(Server(("127.0.0.1", 0), Handler))
    threading.Thread(target=service.serve_forever, daemon=True).start()
    target = service.server_address[1]

    def ask(port, request, handshake=b"", family=socket.AF_INET):
        with socket.socket(family) as client:
            client.settimeout(20)
            client.connect(("::1" if family == socket.AF_INET6 else "127.0.0.1", port))
            if handshake:
                client.sendall(b"\x05\x01\x00")
                assert client.recv(2) == b"\x05\x00"
                client.sendall(handshake)
                assert client.recv(10)[:2] == b"\x05\x00"
            client.sendall(request)
            client.shutdown(socket.SHUT_WR)
            return b"".join(iter(lambda: client.recv(1 << 16), b""))

    local, dynamic, remote = free(), free(), free()
    holder = subprocess.Popen([fixture.xsh, "-N", "-L", f"{local}:localhost:{target}", "-D", str(dynamic), "-R",
                               f"{remote}:127.0.0.1:{target}", "apollo"], env=fixture.env(),
                              stdin=subprocess.DEVNULL, stderr=subprocess.PIPE)
    wait_for(lambda: listening(remote), "the far side never listened")
    assert ask(local, b"get\n") == payload
    name = b"\x05\x01\x00\x03\x09localhost" + struct.pack("!H", target)
    assert ask(dynamic, b"hello", name) == b"echo hello"
    address = b"\x05\x01\x00\x01\x7f\x00\x00\x01" + struct.pack("!H", target)
    assert ask(dynamic, b"get\n", address) == payload
    assert ask(remote, b"get\n") == payload
    run(fixture.xshd, fixture.server, "peers", "revoke", "laptop", "forward")
    wait_for(lambda: not listening(remote), "a revoked forward kept listening")
    run(fixture.xshd, fixture.server, "peers", "grant", "laptop", "forward")
    holder.terminate()
    assert holder.wait(timeout=10) == 143
    holder.stderr.close()

    assert fixture.call("-W", f"localhost:{target}", "apollo", data=b"hi").stdout == b"echo hi"
    refused = fixture.call("-N", "-L", f"{free()}:localhost:1", "apollo", client="desktop", code=255)
    assert b"forward grant" in refused.stderr, refused
    started = time.monotonic()
    port = free()
    # As with ssh, the process in the background keeps the output open.
    subprocess.run([fixture.xsh, "-f", "-N", "-L", f"{port}:localhost:{target}", "apollo"], env=fixture.env(),
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True, timeout=10)
    assert ask(port, b"x") == b"echo x" and time.monotonic() - started < 10
    for path in Path("/proc").glob("[0-9]*/cmdline"):
        try:
            if f"{port}:localhost:{target}".encode() in path.read_bytes():
                os.kill(int(path.parent.name), signal.SIGTERM)
        except OSError:
            pass
    print("Verified -L, -R, -D, -W and -f, with 32 MiB through each, and the forward grant")


def tree(root):
    root.mkdir()
    (root / "empty").touch()
    (root / "one").write_bytes(b"1")
    (root / "block").write_bytes(os.urandom(1 << 20))
    (root / "over").write_bytes(os.urandom((4 << 20) + 1))
    (root / "a b'c").write_bytes(b"spaces and quotes")
    (root / "deep/er").mkdir(parents=True)
    for number in range(200):
        (root / "deep/er" / f"file-{number}").write_bytes(os.urandom(number))


def contents(root):
    return {str(path.relative_to(root)): path.read_bytes() for path in root.rglob("*") if path.is_file()}


def check_lanes(fixture, server):
    """Transfers that carry a lot leave QUIC for TCP, and come back when TCP breaks."""
    size = 48 << 20
    payload = os.urandom(size)
    digest = hashlib.sha256(payload).hexdigest()
    (fixture.server / "payload").write_bytes(payload)
    step = 1 << 18
    reset = "reject with tcp reset"
    # Long enough for a lane to come, break and be given up.
    pause, early = 9, 6 << 20
    arrived = {}

    class Handler(socketserver.BaseRequestHandler):
        """Sends the payload, or takes one and answers with its digest."""

        def handle(self):
            wish = self.request.recv(1)
            if wish == b"d":
                self.request.sendall(payload)
                return
            seen = hashlib.sha256()
            if wish == b"s":
                seen.update(self.request.recv(early, socket.MSG_WAITALL))
                time.sleep(pause)
            while data := self.request.recv(1 << 18):
                seen.update(data)
            self.request.sendall(seen.hexdigest().encode())

    class Server(socketserver.ThreadingTCPServer):
        allow_reuse_address = True
        daemon_threads = True

        def handle_error(self, request, client_address):
            arrived["error"] = True

    with ExitStack() as stack:
        service = stack.enter_context(Server(("127.0.0.1", 0), Handler))
        threading.Thread(target=service.serve_forever, daemon=True).start()
        target = service.server_address[1]
        log = stack.enter_context(open(fixture.root / "lanes.log", "w+b"))

        def said():
            return Path(log.name).read_bytes()

        def forget():
            log.truncate(0)
            log.seek(0)

        def start(*argv, **options):
            forget()
            return subprocess.Popen([fixture.xsh, "-v", *argv], env=fixture.env(**options), stdin=subprocess.PIPE,
                                    stdout=subprocess.PIPE, stderr=log)

        local, remote = free(), free()

        @contextmanager
        def forwards():
            holder = start("-N", "-L", f"{local}:localhost:{target}", "-R", f"{remote}:localhost:{target}", "apollo")
            try:
                wait_for(lambda: listening(remote), said)
                forget()
                yield
            finally:
                holder.terminate()
                holder.communicate()

        @contextmanager
        def shell(command):
            """A remote command, as a way to read and a way to write."""
            with start("apollo", command) as client:
                def close():
                    client.stdin.close()
                yield client.stdout.read, client.stdin.write, close
                assert client.wait(timeout=20) == 0, said()

        @contextmanager
        def pipe(first):
            with start("-W", f"localhost:{target}", "apollo") as client:
                os.write(client.stdin.fileno(), first)
                yield client.stdout.read, client.stdin.write, client.stdin.close
                assert client.wait(timeout=20) == 0, said()

        @contextmanager
        def connection(port, first):
            with socket.create_connection(("127.0.0.1", port)) as client:
                client.settimeout(40)
                client.sendall(first)
                with client.makefile("rb") as reader:
                    yield reader.read, client.sendall, lambda: client.shutdown(socket.SHUT_WR)

        ways = {
            "command, down": (False, lambda: shell("cat payload")), "command, up": (True, lambda: shell("sha256sum")),
            "-W, down": (False, lambda: pipe(b"d")), "-W, up": (True, lambda: pipe(b"u")),
            "-L, down": (False, lambda: connection(local, b"d")), "-L, up": (True, lambda: connection(local, b"u")),
            "-R, down": (False, lambda: connection(remote, b"d")), "-R, up": (True, lambda: connection(remote, b"u")),
        }

        def transfer(name, trouble=None, found=b"on to TCP"):
            """Carry the payload, with trouble for the lane once there is one."""
            upload, way = ways[name]
            forget()
            seen = hashlib.sha256()
            with way() as (read, write, close), ExitStack() as blocked:
                waiting, moved = trouble, False
                for offset in range(0, size, step):
                    if upload:
                        write(payload[offset:offset + step])
                    else:
                        seen.update(read(step))
                    if offset >= size // 4 and not moved:
                        # What is on its way is less than what is left.
                        wait_for(lambda: found in said(), lambda: (name, said()), 15)
                        moved = True
                        if waiting:
                            blocked.enter_context(no_lanes(fixture.port, waiting))
                    if waiting and moved and b"going back" in said():
                        blocked.close()
                        waiting = None
                if upload:
                    close()
                    result = read()[:64].decode()
                else:
                    assert not read(1), name
                    result = seen.hexdigest()
                assert result == digest, (name, said())
            assert (b"going back" in said()) == bool(trouble), (name, said())
            assert trouble != reset or b"timed out" not in said(), (name, said())

        def stall(name, way):
            """Let the lane break while the program at the end reads nothing, so that all windows are full."""
            forget()
            with way() as (read, write, close), ExitStack() as blocked:
                upload = name.endswith("up")
                if upload:
                    sender = threading.Thread(target=lambda: (write(payload), close()))
                    sender.start()
                else:
                    first = read(early)
                wait_for(lambda: b"on to TCP" in said(), lambda: (name, said()), 15)
                time.sleep(.5)
                blocked.enter_context(no_lanes(fixture.port, reset))
                wait_for(lambda: b"going back" in said(), lambda: (name, said()), 15)
                blocked.close()
                if upload:
                    result = read()[:64].decode()
                    sender.join()
                else:
                    time.sleep(1)
                    result = hashlib.sha256(first + read()).hexdigest()
                assert result == digest, (name, said())
            assert said().count(b"going back") == 1 and b"lost the connection" not in said(), (name, said())

        # What is short stays where it is.
        with shell("head -c 2M payload") as (read, _, close):
            assert read() == payload[:2 << 20]
        assert b"TCP" not in said(), said()
        with forwards():
            for name in ways:
                transfer(name)
                for verdict in (reset, "drop"):
                    transfer(name, verdict)
            stalled = {
                "command, down": ways["command, down"][1], "command, up": lambda: shell(f"sleep {pause}; sha256sum"),
                "-W, down": ways["-W, down"][1], "-W, up": lambda: pipe(b"s"),
                "-L, down": ways["-L, down"][1], "-L, up": lambda: connection(local, b"s"),
                "-R, down": ways["-R, down"][1], "-R, up": lambda: connection(remote, b"s"),
            }
            for name, way in stalled.items():
                stall(name, way)
            # An idle direction does not count as a broken lane.
            forget()
            with connection(local, b"d") as (read, _, _):
                seen = hashlib.sha256(read(size // 2))
                wait_for(lambda: b"on to TCP" in said(), said)
                time.sleep(8)
                seen.update(read())
                assert seen.hexdigest() == digest and b"going back" not in said(), said()

            with no_lanes(fixture.port, reset):
                for name in ("command, down", "command, up", "-L, down", "-R, up"):
                    transfer(name, found=b"no TCP lane")
                    assert b"on to TCP" not in said(), (name, said())

            # A client that is killed on a lane does not come back, and nobody waits for it.
            with socket.create_server(("127.0.0.1", 0)) as quiet:
                client = start("-W", f"localhost:{quiet.getsockname()[1]}", "apollo")
                with quiet.accept()[0] as accepted:
                    accepted.settimeout(25)
                    sender = threading.Thread(target=accepted.sendall, args=(payload[:size // 4],))
                    sender.start()
                    assert client.stdout.read(size // 4) == payload[:size // 4]
                    sender.join()
                    wait_for(lambda: b"on to TCP" in said(), said)
                    client.kill()
                    client.communicate()
                    started = time.monotonic()
                    try:
                        raise AssertionError(f"a killed client's connection ended well: {accepted.recv(1)}")
                    except ConnectionResetError:
                        # Without a local daemon its connection falls silent, which takes QUIC longer to notice.
                        assert time.monotonic() - started < (3 if fixture.daemons else 20)

            # One that breaks does not look like one that ended.
            for lane in (True, False):
                with connection(local, b"d") as (read, _, _), ExitStack() as blocked:
                    if not lane:
                        blocked.enter_context(no_lanes(fixture.port, reset))
                    read(size // 4)
                    server["daemon"].close()
                    try:
                        rest = read()
                        raise AssertionError(f"a truncated transfer ended well after {len(rest)} bytes")
                    except ConnectionResetError:
                        pass
                server["daemon"] = ExitStack()
                server["daemon"].enter_context(daemon(fixture.xshd, fixture.server, fixture.sockets))
                wait_for(lambda: listening(remote), said, 30)

        # A guest may have a lane for what it was granted.
        with start("apollo", "cat payload", client="desktop") as client:
            assert hashlib.sha256(client.stdout.read()).hexdigest() == digest
            client.stdin.close()
        assert b"on to TCP" in said(), said()
    moves = [record for record in fixture.records("end") if record.get("detail", "").startswith("move")]
    assert not moves, moves
    print(f"Verified {len(ways)} kinds of transfers on TCP lanes, each also with a lane that was reset, one that "
          "fell silent and one that broke while nobody read, refused lanes, and that broken forwards look broken")


def check_handover(fixture, server):
    """The session's holder serves a client's lane itself, for as long as the daemon allows it."""
    size = 64 << 20
    payload = os.urandom(size)
    digest = hashlib.sha256(payload).hexdigest()
    (fixture.server / "payload").write_bytes(payload)
    log = open(fixture.root / "handover.log", "w+b")
    said = lambda: Path(log.name).read_bytes()

    def owners():
        """The processes that have the daemon's side of a lane."""
        inodes = set()
        for table in ("tcp", "tcp6"):
            for line in Path("/proc/net", table).read_text().splitlines()[1:]:
                words = line.split()
                if words[3] == "01" and int(words[1].rsplit(":", 1)[1], 16) == fixture.port:
                    inodes.add(f"socket:[{words[9]}]")
        found = set()
        for entry in Path("/proc").glob("[0-9]*/fd/*"):
            try:
                if os.readlink(entry) in inodes:
                    found.add(int(entry.parts[2]))
            except OSError:
                pass
        return found

    def start(command):
        log.truncate(0)
        log.seek(0)
        return subprocess.Popen([fixture.xsh, "-v", "apollo", command], env=fixture.env(), stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, stderr=log)

    def on_lane():
        wait_for(lambda: b"on to TCP" in said(), said, 15)
        # The offer is accepted before the lane is in use.
        wait_for(lambda: len(owners()) == 1 and owners() <= set(fixture.holders()),
                 lambda: (owners(), fixture.holders(), said()))
        return owners().pop()

    def traffic():
        row = json.loads(run(fixture.xsh, fixture.server, "status", "--json").stdout)
        return row["bytes_in"], row["bytes_out"]

    def restart(kill):
        if kill:
            serving.kill()
            serving.wait()
        server["daemon"].close()
        server["daemon"] = ExitStack()
        return server["daemon"].enter_context(daemon(fixture.xshd, fixture.server, fixture.sockets, allow_killed=True))

    serving = restart(False)
    with log:
        # Both directions, the error output and the exit code, with the daemon only counting.
        before = traffic()
        with start("cat > copy; cat copy; echo problem >&2; exit 7") as client:
            client.stdin.write(payload)
            on_lane()
            client.stdin.close()
            result = client.stdout.read()
            assert client.wait(timeout=20) == 7 and result == payload, (len(result), said())
        assert b"problem" in said() and b"lost" not in said(), said()
        wait_for(lambda: all(now - then >= size for now, then in zip(traffic(), before)), lambda: (before, traffic()), 5)

        # A daemon that ends takes the lane with it, whether or not it could say so. Nothing is lost.
        for kill in (False, True):
            for upload in (False, True):
                with start("sha256sum" if upload else "cat payload") as client:
                    seen = hashlib.sha256()
                    for offset in range(0, size, 1 << 18):
                        if upload:
                            client.stdin.write(payload[offset:offset + (1 << 18)])
                        else:
                            seen.update(client.stdout.read(1 << 18))
                        if offset == size // 4:
                            on_lane()
                            serving = restart(kill)
                    client.stdin.close()
                    rest = client.stdout.read()
                    result = rest[:64].decode() if upload else seen.hexdigest()
                    assert client.wait(timeout=30) == 0 and result == digest, (kill, upload, said())
                assert b"lost" in said(), said()

        # A peer that loses its grant loses the lane and the program at once.
        with start("cat payload; sleep 600") as client:
            client.stdout.read(size // 4)
            holder = on_lane()
            run(fixture.xshd, fixture.server, "peers", "revoke", "laptop", "login")
            started = time.monotonic()
            wait_for(lambda: not owners() and not alive(holder), lambda: (owners(), alive(holder)), 5)
            client.stdout.read()
            assert client.wait(timeout=60) == 255, said()
            took = time.monotonic() - started
        run(fixture.xshd, fixture.server, "peers", "grant", "laptop", "login")

        # A holder that dies ends its client, which learns that the session is gone.
        with start("cat payload") as client:
            client.stdout.read(size // 4)
            os.kill(on_lane(), signal.SIGKILL)
            # It cannot record the end of its session.
            fixture.killed.add(fixture.records("start")[-1]["id"])
            client.stdout.read()
            assert client.wait(timeout=60) == 255 and b"the session ended" in said(), said()
    print(f"Verified that holders serve lanes themselves, through four restarts of the daemon, and that a revoked "
          f"grant ends them (the client knew after {took:.1f} s)")


def check_programs(fixture):
    root = fixture.root
    source = root / "source"
    tree(source)
    expected = contents(source)
    env = fixture.env()
    checked = []

    def tool(*argv, **extra):
        result = subprocess.run(list(map(str, argv)), env=env | extra, cwd=root, stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=90)
        assert result.returncode == 0, (argv, result, fixture.log())
        return result

    if shutil.which("rsync"):
        tool("rsync", "-a", "-e", fixture.xsh, "source/", "apollo:by-rsync/")
        assert contents(fixture.server / "by-rsync") == expected
        tool("rsync", "-a", "-e", fixture.xsh, "apollo:by-rsync/", "back-rsync/")
        assert contents(root / "back-rsync") == expected
        checked.append("rsync")
    if shutil.which("git"):
        who = {f"GIT_{role}_{field}": "tester@example.invalid" for role in ("AUTHOR", "COMMITTER")
               for field in ("NAME", "EMAIL")}
        git = who | {"GIT_SSH_COMMAND": str(fixture.xsh), "GIT_CONFIG_NOSYSTEM": "1"}
        run_git = lambda *argv: tool("git", *argv, **git)
        run_git("init", "-q", "-b", "main", "repository")
        (root / "repository/file").write_text("first\n")
        run_git("-C", "repository", "add", ".")
        run_git("-C", "repository", "commit", "-qm", "first")
        run_git("clone", "-q", "--bare", "repository", fixture.server / "far.git")
        run_git("clone", "-q", "apollo:far.git", "cloned")
        (root / "cloned/file").write_text("second\n")
        run_git("-C", "cloned", "commit", "-qam", "second")
        run_git("-C", "cloned", "push", "-q", "origin", "main")
        run_git("-C", "repository", "fetch", "-q", "apollo:far.git", "main")
        assert run_git("-C", "repository", "show", "FETCH_HEAD:file").stdout == b"second\n"
        checked.append("git")
    if any(map(os.path.exists, SFTP_SERVERS)):
        if shutil.which("scp"):
            tool("scp", "-q", "-r", "-S", fixture.xsh, "source", "apollo:by-scp")
            assert contents(fixture.server / "by-scp") == expected
            tool("scp", "-q", "-r", "-O", "-S", fixture.xsh, "apollo:by-scp", "back-scp")
            assert contents(root / "back-scp") == expected
            checked.append("scp")
        if shutil.which("sftp"):
            batch = root / "batch"
            batch.write_text("put -r source by-sftp\nget -r by-sftp back-sftp\n")
            (fixture.server / "by-sftp").mkdir()
            tool("sftp", "-q", "-S", fixture.xsh, "-b", batch, "apollo")
            assert contents(root / "back-sftp").keys() and expected == {
                name.removeprefix("source/"): data for name, data in contents(root / "back-sftp").items()}
            checked.append("sftp")
    xs = fixture.binaries / "xs"
    (fixture.server / "bin").mkdir(exist_ok=True)
    tool(xs, "-a", "-e", fixture.xsh, "--rsync-path", xs, "source/", "apollo:by-xs/")
    assert contents(fixture.server / "by-xs") == expected
    tool(fixture.xsh, "cp", "source/", "apollo:by-cp/")
    tool(fixture.xsh, "cp", f"apollo:{fixture.server}/by-cp/", "back-cp/")
    assert contents(fixture.server / "by-cp") == contents(root / "back-cp") == expected
    checked += ["xs", "xsh cp"]
    if fixture.cpp_xs:
        tool(fixture.cpp_xs, "-a", "-e", fixture.xsh, "--rsync-path", fixture.cpp_xs, "source/", "apollo:by-cpp-xs/")
        assert contents(fixture.server / "by-cpp-xs") == expected
        tool(fixture.cpp_xs, "-a", "-e", fixture.xsh, "--rsync-path", fixture.cpp_xs, "apollo:by-cpp-xs/", "back-cpp-xs/")
        assert contents(root / "back-cpp-xs") == expected
        checked.append("the C++ xs")
    archive = subprocess.Popen(["tar", "-C", source, "-cf", "-", "."], stdout=subprocess.PIPE)
    subprocess.run([fixture.xsh, "apollo", "mkdir by-tar && tar -C by-tar -xf -"], env=env, stdin=archive.stdout,
                   check=True, timeout=60)
    archive.stdout.close()
    assert archive.wait() == 0 and contents(fixture.server / "by-tar") == expected
    print(f"Verified the same tree through {', '.join(checked)} and a tar pipe")


def check_names(fixture):
    home = fixture.clients["laptop"]
    (home / ".ssh").mkdir(mode=0o700)
    tools = fixture.root / "tools"
    tools.mkdir()
    ssh = tools / "ssh"
    ssh.write_text('#!/bin/sh\n[ "$1 $3" = "-G alias" ] && echo "hostname 127.0.0.1" || echo "hostname $3"\n')
    ssh.chmod(0o755)
    path = {"PATH": f"{tools}:{os.environ['PATH']}"}
    assert fixture.call("alias", "echo by-address", **path).stdout == b"by-address\n"
    assert b"not paired" in fixture.call("unknown", "true", code=255, **path).stderr
    assert fixture.call("__hosts").stdout == b"apollo\n"

    # A terminal the far side has never heard of.
    entry = home / ".terminfo/x/xsh-test-term"
    entry.parent.mkdir(parents=True)
    compiled = next(path for path in (Path(base) / "x/xterm" for base in
                                      ("/usr/share/terminfo", "/lib/terminfo", "/etc/terminfo")) if path.exists())
    entry.write_bytes(compiled.read_bytes())
    for term, expected in (("xsh-test-term", b"xsh-test-term"), ("xsh-unknown-term", b"xterm-256color")):
        shell = fixture.terminal("-t", "apollo", "echo [$TERM]", TERM=term)
        shell.expect(rb"\[%s\]" % expected)
        assert shell.finish() == 0
    assert (fixture.server / ".terminfo/x/xsh-test-term").read_bytes() == compiled.read_bytes()
    print("Verified ssh aliases by address, host names for completion, and terminal descriptions")


def check_pairing(fixture):
    """`xsh pair` asks about logins, and takes silence for no."""
    root = fixture.root / "pairing"
    tools = root / "tools"
    tools.mkdir(parents=True)
    ssh = tools / "ssh"
    ssh.write_text(f"""#!/bin/sh
if [ "$1" = -G ]; then echo "loglevel QUIET"; exit; fi
for last; do :; done
PATH="{fixture.binaries}:$PATH" HOME="{root}/west" XDG_CONFIG_HOME="{root}/west/.config" \\
XDG_STATE_HOME="{root}/west/.state" exec sh -c "$last"
""")
    ssh.chmod(0o755)
    hosts = root / "hosts.toml"
    hosts.write_text('[[host]]\nname = "east"\n[[host]]\nname = "west"\nssh = "west"\n')

    def grants(home):
        return {row["name"]: row["grants"] for row in json.loads(
            run(fixture.xshd, home, "peers", "list", "--json").stdout)}

    for answer, expected in (("", []), ("y", ["login"])):
        for name in ("east", "west"):
            shutil.rmtree(root / name, ignore_errors=True)
            config(root / name, 0)
        (root / "run").mkdir(mode=0o700, exist_ok=True)
        env = environment(fixture.xsh, root / "east") | {
            "XCAL_HOSTS": str(hosts), "XCAL_SSH": str(ssh), "XDG_RUNTIME_DIR": str(root / "run")}
        term = Terminal([fixture.xsh, "pair", "--ssh", "@all"], env)
        term.expect(rb"log in to each other and run commands\? \[y/N\] ")
        term.type(answer + "\r")
        assert term.finish() == 0, term.seen
        assert grants(root / "east") == {"west": expected} and grants(root / "west") == {"east": expected}
    print("Verified that pairing asks whether hosts may log in, with no as the default")


def check_audit(fixture):
    # A client may hang up as soon as it is done, and that is no failure. Being killed is one.
    xs = fixture.binaries / "xs"
    payload = fixture.root / "audited"
    payload.write_bytes(os.urandom(8 << 20))
    copies = lambda event: [r for r in fixture.records(event) if r.get("service", "").startswith("xs.") and "probe" not in r["service"]]
    ended, failed, lost = (len(copies(event)) for event in ("end", "failed", "lost"))
    for number in range(12):
        subprocess.run([xs, "-aW", payload, f"xsh:apollo/audited-{number}"], env=fixture.env(), check=True, timeout=60,
                       stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    records = lambda: [len(copies(event)) for event in ("end", "failed", "lost")]
    wait_for(lambda: sum(records()) >= ended + failed + lost + 12, "a copy has no record", 30)
    assert records() == [ended + 12, failed, lost], "a copy that succeeded is recorded as something else"
    with subprocess.Popen([xs, "-aW", "--bwlimit=1m", payload, "xsh:apollo/audited-killed"], env=fixture.env(),
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as copy:
        wait_for(lambda: any(part.stat().st_size for part in fixture.server.glob(".audited*")), "the copy never began", 20)
        copy.kill()
    # "lost" when the connection goes before the engine has answered.
    wait_for(lambda: len(copies("failed")) + len(copies("lost")) == failed + lost + 1, "a killed copy was not recorded", 40)
    assert len(copies("end")) == ended + 12
    assert not (fixture.server / "audited-killed").exists()
    # A command whose client is gone has its end when it ends, not when its result is given up.
    with subprocess.Popen([fixture.xsh, "apollo", "echo on; exec sleep 1"], env=fixture.env(),
                          stdout=subprocess.PIPE) as client:
        assert client.stdout.readline() == b"on\n"
        client.kill()
    orphans = lambda: [r for r in fixture.records("end") if r.get("argv") == ["echo on; exec sleep 1"]]
    wait_for(orphans, "a command whose client was killed has no end", 20)
    assert [record["exit"] for record in orphans()] == [{"code": 0}], orphans()
    ends = {record["id"]: record for record in fixture.records("end") if "id" in record}
    starts = fixture.records("start")
    unended = [record for record in starts if record["id"] not in {*ends, *fixture.killed}]
    assert starts and not unended, (unended, fixture.sessions(), fixture.log())
    three = next(record for record in starts if record["argv"] == ["printf out; printf err >&2; exit 7"])
    assert ends[three["id"]]["exit"] == {"code": 7} and three["peer"] == "laptop" and three["user"], three
    assert any(record.get("service", "").startswith("xs") and record["in"] > 1 << 20 for record in fixture.records("end"))
    shown = run(fixture.xsh, fixture.server, "log", "--peer", "tool").stdout
    assert shown and all(b"  tool  refused  shell" in line for line in shown.splitlines()), shown
    assert run(fixture.xsh, fixture.server, "log", "--since", "0").stdout.count(b"\n") <= len(starts)
    rows = run(fixture.xsh, fixture.server, "log", "--json", "--since", "1h").stdout.splitlines()
    assert all(json.loads(row)["time"] for row in rows)
    assert fixture.audit.stat().st_mode & 0o777 == 0o600
    print(f"Verified the audit log: {len(starts)} sessions, each with a start and an end")


def check_speed(fixture):
    times = []
    for _ in range(8):
        started = time.monotonic()
        fixture.call("apollo", "true")
        times.append(time.monotonic() - started)
    prompts = []
    for _ in range(5):
        started = time.monotonic()
        term = fixture.terminal("apollo")
        term.expect(rb"READY> ")
        prompts.append(time.monotonic() - started)
        term.type("exit\r")
        term.finish()
    print(f"Measured a command in {sorted(times)[4] * 1000:.0f} ms and a prompt in "
          f"{sorted(prompts)[2] * 1000:.0f} ms, " + ("on a kept connection" if fixture.daemons else "each with a new connection"))


def check_sharing(fixture, server):
    """Clients use one connection of the local daemon, and do without it when they must."""
    home = fixture.clients["laptop"]
    kept = ExitStack()
    local = kept.enter_context(daemon(fixture.xshd, home))
    connected = lambda: fixture.log_text().count(" direct RTT ")

    def peers():
        rows = json.loads(run(fixture.xsh, home, "status", "--json").stdout)["peers"]
        assert all(row["outgoing"] and row["name"] == "apollo" for row in rows), rows
        return rows

    def how(*argv, **options):
        return fixture.call("-v", *argv, "apollo", "true", **options).stderr

    # Many clients at once wait for one connection.
    before = connected()
    commands = [subprocess.Popen([fixture.xsh, "apollo", f"sleep .5; echo {number}; exit {number}"], env=fixture.env(),
                                 stdin=subprocess.DEVNULL, stdout=subprocess.PIPE) for number in range(20)]
    for number, command in enumerate(commands):
        assert command.communicate(timeout=30)[0] == b"%d\n" % number and command.returncode == number
    assert connected() == before + 1 and len(peers()) == 1, fixture.log()
    assert b"connection kept by the local daemon" in how()
    # A connection of its own says where its time went.
    dialed = re.search(rb"connected in \S+s \(\S+s before that, socket after \S+s, first packet after \S+s\)", how("-S", "none"))
    assert dialed and connected() == before + 2
    # A large transfer moves to a TCP lane of that connection, or without one to a connection of its own. In either
    # direction every byte arrives once.
    size = 256 << 20
    source = f"import sys; b = bytes(range(251)) * 4096\nfor i in range({size} // len(b)): sys.stdout.buffer.write(i.to_bytes(4) + b)"
    data = subprocess.check_output(["python3", "-c", source])
    for moved in (b"on to TCP", b"connected in"):
        with ExitStack() as blocked:
            if moved == b"connected in":
                blocked.enter_context(no_lanes(fixture.port, "reject with tcp reset"))
            before = connected()
            down = fixture.call("-v", "apollo", "python3 -c " + shlex.quote(source))
            assert hashlib.sha256(down.stdout).digest() == hashlib.sha256(data).digest(), len(down.stdout)
            with tempfile.TemporaryFile() as errors, subprocess.Popen(
                    [fixture.xsh, "-v", "apollo", "sha256sum"], env=fixture.env(), stdin=subprocess.PIPE,
                    stdout=subprocess.PIPE, stderr=errors) as up:
                digest, deadline, extra = hashlib.sha256(), time.monotonic() + 60, 64
                said = lambda: os.pread(errors.fileno(), 1 << 16, 0)
                # A debug build takes seconds to connect beside an upload, so send until it has.
                for number in itertools.count():
                    block = number.to_bytes(4) + data[:1 << 20]
                    digest.update(block)
                    up.stdin.write(block)
                    if moved in said():
                        extra -= 1
                    if not extra:
                        break
                    assert time.monotonic() < deadline, said()
                up.stdin.close()
                assert up.stdout.read().split()[0].decode() == digest.hexdigest()
                assert up.wait(timeout=30) == 0
                sent = said()
            for errors in (down.stderr, sent):
                assert b"kept by the local daemon" in errors and moved in errors, errors
                assert b"lost" not in errors and b"reconnected" not in errors, errors
            assert connected() == before + (2 if moved == b"connected in" else 0) and len(peers()) == 1
    # A signal sent while a transfer moves still reaches the command.
    for number in range(24):
        with subprocess.Popen([fixture.xsh, "apollo", "echo $$ >&2; exec cat /dev/zero"], env=fixture.env(),
                              stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as command:
            pid = int(command.stderr.readline())
            command.stdout.read(16 << 20)
            drain = threading.Thread(target=lambda: shutil.copyfileobj(command.stdout, open(os.devnull, "wb")))
            drain.start()
            time.sleep(number * .004)
            command.send_signal(signal.SIGTERM)
            assert command.wait(timeout=30) == 128 + signal.SIGTERM
            drain.join()
            wait_for(lambda: not Path(f"/proc/{pid}").exists(), f"the command outlived signal {number}")
    # A peer that lacks the grant is refused as it is without a daemon.
    refused = fixture.call("-W", "localhost:1", "apollo", code=255)
    assert b"service was refused: connect to localhost:1" in refused.stderr, refused

    # Nobody else may use it, even where the files let them.
    program = "import os, sys; os.setgid(65534); os.setuid(65534); os.execv(sys.argv[1], sys.argv[1:])"
    probe = """import socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(5)
try:
    s.sendall(bytes([2, 0, int(sys.argv[2])]) + sys.argv[3].encode()); print(len(s.recv(100)))
except OSError: print(0)"""
    path = home / ".config/xcalibur/xsh.toml.sock"
    question = [shutil.which("python3"), "-c", probe, path, str(len(str(home / ".config/xcalibur/xsh.toml"))),
                home / ".config/xcalibur/xsh.toml"]
    assert int(subprocess.check_output(question)) > 0
    opened = [parent for parent in path.parents if parent.is_relative_to(fixture.root)]
    modes = {item: item.stat().st_mode & 0o7777 for item in [path, *opened]}
    for item in modes:
        item.chmod(0o777)
    other = subprocess.run([shutil.which("python3"), "-c", program, *question], capture_output=True)
    for item, mode in modes.items():
        item.chmod(mode)
    if b"setgid" in other.stderr:
        print("Skipped another user's access: this namespace has only one")
    else:
        assert other.stdout == b"0\n" and not other.returncode, other

    # A killed client leaves at once, also where the far side says nothing.
    term = fixture.terminal("apollo", "--session", "quiet")
    term.expect(rb"READY> ")
    term.child.kill()
    term.child.wait()
    wait_for(lambda: fixture.sessions()["quiet"]["clients"] == 0, "the killed client stayed attached", 3)
    with socket.create_server(("127.0.0.1", 0)) as target:
        forward = subprocess.Popen([fixture.xsh, "-W", f"localhost:{target.getsockname()[1]}", "apollo"],
                                   env=fixture.env(), stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        with target.accept()[0] as accepted:
            accepted.settimeout(10)
            forward.kill()
            forward.communicate()
            try:
                raise AssertionError(f"a killed client's connection ended well: {accepted.recv(1)}")
            except ConnectionResetError:
                pass
            wait_for(lambda: not peers()[0]["services"].get("forward"), "the killed client's stream stayed", 5)

    # The same while the peer reads nothing and the input is stuck.
    stuck = subprocess.Popen([fixture.xsh, "apollo", "echo $$; exec sleep 300"], env=fixture.env(), stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE)
    sleeper = int(stuck.stdout.readline())
    os.set_blocking(stuck.stdin.fileno(), False)
    wait_for(lambda: peers()[0]["services"].get("shell"), "the command never began")
    quiet = time.monotonic()
    while time.monotonic() < quiet + 1.5:
        try:
            os.write(stuck.stdin.fileno(), bytes(1 << 16))
            quiet = time.monotonic()
        except BlockingIOError:
            time.sleep(.05)
    stuck.kill()
    stuck.wait()
    stuck.stdin.close()
    stuck.stdout.close()
    wait_for(lambda: not peers()[0]["services"].get("shell"), "the killed client's stuck stream stayed", 6)
    # The session itself waits ten minutes for its client to return. End it, through its holder.
    holder = int(Path(f"/proc/{sleeper}/stat").read_text().rsplit(")", 1)[1].split()[1])
    assert holder in fixture.holders()
    os.kill(holder, signal.SIGTERM)
    wait_for(lambda: not alive(sleeper), "the session outlived its holder")

    # The local daemon ends under a shell and under a transfer. They go on by themselves.
    expected = b"".join(b"%d\n" % number for number in range(1, 400001))
    digest = "seq 1 400000 | while read -r line; do echo \"$line\"; done"
    term = fixture.terminal("apollo", "--attach", "quiet")
    term.run("echo here", rb"\nhere")
    command = subprocess.Popen([fixture.xsh, "apollo", digest], env=fixture.env(), stdin=subprocess.DEVNULL,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    head = os.read(command.stdout.fileno(), 1000)
    local.kill()
    local.wait()
    rest, errors = command.communicate(timeout=60)
    assert command.returncode == 0 and head + rest == expected, (command.returncode, errors, len(head + rest))
    assert b"the local xshd stopped" in errors, errors
    term.expect(rb"reconnected", timeout=30)
    term.run("echo alone", rb"\nalone")
    assert b"without a daemon: no local xshd answers" in how()
    local.returncode = 0
    kept.close()
    kept = fixture.stack.enter_context(ExitStack())
    local = kept.enter_context(daemon(fixture.xshd, home))
    assert b"connected by the local daemon" in how() and b"connection kept by" in how()

    # The peer restarts without a word, which the kept connection cannot know.
    server["daemon"].close()
    server["daemon"] = ExitStack()
    lost = server["daemon"].enter_context(daemon(fixture.xshd, fixture.server, fixture.sockets, allow_killed=True))
    term.expect(rb"reconnected", timeout=30)
    how()
    lost.kill()
    lost.wait()
    server["daemon"].close()
    server["daemon"] = ExitStack()
    server["daemon"].enter_context(daemon(fixture.xshd, fixture.server, fixture.sockets))
    started = time.monotonic()
    assert b"by the local daemon" in how()
    again = time.monotonic() - started
    assert again < 4, again
    term.expect(rb"reconnected", timeout=30)
    term.type("exit 4\r")
    assert term.finish() == 4
    # The client leaves its last words to the local daemon. The restarts below must not overtake them, or
    # the session waits for a client to return.
    wait_for(lambda: "quiet" not in fixture.sessions(), "the session outlived its shell")
    # The peer goes away during an upload. The client says why, not only that its socket broke.
    for _ in range(4):
        with subprocess.Popen([fixture.xsh, "apollo", "sha256sum"], env=fixture.env(), stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as upload:
            digest = hashlib.sha256()
            for number in range(200):
                if number == 60:
                    server["daemon"].close()
                    server["daemon"] = ExitStack()
                    server["daemon"].enter_context(daemon(fixture.xshd, fixture.server, fixture.sockets))
                block = number.to_bytes(4) * (1 << 13)
                digest.update(block)
                upload.stdin.write(block)
                upload.stdin.flush()
                time.sleep(.002)
            rest, errors = upload.communicate(timeout=60)
        assert rest.split()[0].decode() == digest.hexdigest() and upload.returncode == 0, errors
        assert b"lost the connection" in errors, errors
        assert b"the local xshd stopped" not in errors and b"Broken pipe" not in errors, errors
    # A connection that breaks in the middle is no regular end.
    with socket.create_server(("127.0.0.1", 0)) as target:
        forward = subprocess.Popen([fixture.xsh, "-W", f"localhost:{target.getsockname()[1]}", "apollo"],
                                   env=fixture.env(), stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        with target.accept()[0] as accepted:
            accepted.sendall(b"part")
            assert os.read(forward.stdout.fileno(), 10) == b"part"
            server["daemon"].close()
            forward.stdin.close()
            assert forward.wait(timeout=30) == 255, forward.stderr.read()
            forward.stdout.close()
            forward.stderr.close()
    server["daemon"] = ExitStack()
    server["daemon"].enter_context(daemon(fixture.xshd, fixture.server, fixture.sockets))

    # Many clients of a peer that is away learn of it together.
    server["daemon"].close()
    started = time.monotonic()
    waiting = [subprocess.Popen([fixture.xsh, "apollo", "true"], env=fixture.env(), stdin=subprocess.DEVNULL,
                                stderr=subprocess.PIPE) for _ in range(6)]
    for client in waiting:
        assert b"the local xshd" in client.communicate(timeout=60)[1] and client.returncode == 255
    away = time.monotonic() - started
    assert away < 40, away
    server["daemon"] = ExitStack()
    server["daemon"].enter_context(daemon(fixture.xshd, fixture.server, fixture.sockets))

    # It is closed once nobody used it for a while, and at once when the peer is removed.
    how()
    settings = home / ".config/xcalibur/xsh.toml"
    original = settings.read_text()
    settings.write_text(original.replace("[net]\n", "[net]\nidle_timeout_secs = 1\n"))
    run(fixture.xsh, home, "reload")
    seen = how()
    assert len(peers()) == 1, (seen, peers())
    wait_for(lambda: not peers(), "an idle connection was kept", 5)
    settings.write_text(original)
    run(fixture.xsh, home, "reload")
    how()
    # A client that is running keeps what it loaded, as it does without a daemon.
    busy = subprocess.Popen([fixture.xsh, "apollo", "echo; read -r line; echo $line"], env=fixture.env(),
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    assert os.read(busy.stdout.fileno(), 10) == b"\n"
    run(fixture.xshd, home, "peers", "remove", "apollo")
    run(fixture.xsh, home, "reload")
    wait_for(lambda: not peers(), "the connection to a removed peer was kept", 5)
    assert b"not paired" in fixture.call("apollo", "true", code=255).stderr
    assert busy.communicate(b"on\n", timeout=30)[0] == b"on\n" and busy.returncode == 0
    settings.write_text(original)
    kept.close()
    print(f"Verified one connection for 20 clients, the same refusals, a killed client, either daemon's end "
          f"(the peer's took {again:.1f} s to notice), and the end of unused connections")


CHECKS = {
    "login": check_login, "commands": check_commands, "grants": check_grants, "sessions": check_sessions,
    "survival": check_survival, "forwards": check_forwards, "lanes": check_lanes,
    "handover": check_handover, "programs": check_programs, "names": check_names, "pairing": check_pairing,
    "sharing": check_sharing, "audit": check_audit, "speed": check_speed,
}
# These stop the daemon that serves the others.
RESTARTING = (check_survival, check_lanes, check_handover, check_sharing)


@contextmanager
def cleanup(fixture):
    try:
        yield
    finally:
        for pid in fixture.holders():
            os.kill(pid, signal.SIGKILL)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    parser.add_argument("--only", action="append", choices=CHECKS)
    parser.add_argument("--cpp-xs", type=lambda value: Path(value).resolve(), help="also test this build of the C++ xs")
    parser.add_argument("--shared", action="store_true", help="clients use the connections of a daemon of their own")
    parser.add_argument("--outage", type=float, default=2, help="seconds without a link after it is noticed")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xsh-shell-") as scratch, ExitStack() as stack:
        fixture = Fixture(args.binaries, Path(scratch), stack)
        fixture.outage, fixture.cpp_xs = args.outage, args.cpp_xs
        server = {"daemon": ExitStack()}
        stack.callback(lambda: server["daemon"].close())
        server["daemon"].enter_context(daemon(fixture.xshd, fixture.server, fixture.sockets))
        stack.enter_context(cleanup(fixture))
        fixture.daemons = {}
        for name, home in fixture.clients.items() if args.shared else ():
            local = fixture.daemons[name] = stack.enter_context(ExitStack())
            local.enter_context(daemon(fixture.xshd, home))
        names = args.only or list(CHECKS)
        if "audit" in names:
            # It reads the records that these leave behind.
            names = [name for name in CHECKS if name in {*names, "commands", "grants", "programs"}]
        for name in names:
            check = CHECKS[name]
            if check is check_sharing and fixture.daemons:
                fixture.daemons["laptop"].close()
            check(fixture, server) if check in RESTARTING else check(fixture)
