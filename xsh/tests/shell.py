#!/usr/bin/env python3
"""Log in, run commands, lose connections, forward ports and serve as other programs' ssh."""

import argparse
from contextlib import ExitStack, contextmanager
import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pty
import re
import select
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
    except FileNotFoundError:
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

    def log(self):
        return (self.server / "daemon.log").read_text()[-3000:]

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
                if path.stat().st_uid == uid and words[:2] == [str(self.xshd).encode(), b"__hold"]:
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
    term.run("sleep .1; stty size", rb"\n40 132\r")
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
    wait_for(lambda: not fixture.holders(), "a finished command left its holder behind")
    print("Verified commands: separate streams, argv, exit statuses, signals, closed pipes and 48 MiB both ways")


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
    term = fixture.terminal("-t", "apollo", "--session", "screen",
                            r"printf '\033[?1049h\033[?25l'; trap 'stty size' WINCH; while :; do sleep .05; done")
    term.expect(rb"1049h")
    term.type("\r~d")
    term.expect(rb"\x1b\[\?25h\x1b\[\?1049l")
    assert term.finish() == 0
    term = fixture.terminal("apollo", "--attach", "screen", rows=30, cols=100)
    term.expect(rb"\x1b\[\?25l\x1b\[\?1049h")
    term.expect(rb"30 100")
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

    def free():
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            return probe.getsockname()[1]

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

    def listening(port):
        with socket.socket() as probe:
            return probe.connect_ex(("127.0.0.1", port)) == 0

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
    xs = fixture.binaries / "xs-rs"
    (fixture.server / "bin").mkdir(exist_ok=True)
    tool(xs, "-a", "-e", fixture.xsh, "--rsync-path", xs, "source/", "apollo:by-xs/")
    assert contents(fixture.server / "by-xs") == expected
    tool(fixture.xsh, "cp", "source/", "apollo:by-cp/")
    tool(fixture.xsh, "cp", f"apollo:{fixture.server}/by-cp/", "back-cp/")
    assert contents(fixture.server / "by-cp") == contents(root / "back-cp") == expected
    checked += ["xs-rs", "xsh cp"]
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
    xs = fixture.binaries / "xs-rs"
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
    ends = {record["id"]: record for record in fixture.records("end") if "id" in record}
    starts = fixture.records("start")
    assert starts and all(record["id"] in ends for record in starts), "a session has no end"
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
          f"{sorted(prompts)[2] * 1000:.0f} ms, each with a new connection")


CHECKS = {
    "login": check_login, "commands": check_commands, "grants": check_grants, "sessions": check_sessions,
    "survival": check_survival, "forwards": check_forwards, "programs": check_programs, "names": check_names, "pairing": check_pairing,
    "audit": check_audit, "speed": check_speed,
}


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
    parser.add_argument("--outage", type=float, default=2, help="seconds without a link after it is noticed")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xsh-shell-") as scratch, ExitStack() as stack:
        fixture = Fixture(args.binaries, Path(scratch), stack)
        fixture.outage, fixture.cpp_xs = args.outage, args.cpp_xs
        server = {"daemon": ExitStack()}
        stack.callback(lambda: server["daemon"].close())
        server["daemon"].enter_context(daemon(fixture.xshd, fixture.server, fixture.sockets))
        stack.enter_context(cleanup(fixture))
        names = args.only or list(CHECKS)
        if "audit" in names:
            # It reads the records that these leave behind.
            names = [name for name in CHECKS if name in {*names, "commands", "grants", "programs"}]
        for name in names:
            check = CHECKS[name]
            check(fixture, server) if check is check_survival else check(fixture)
