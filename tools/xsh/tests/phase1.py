#!/usr/bin/env python3
"""Exercise the standalone xs connector and in-process daemon on a private LAN."""

import argparse
import contextlib
import errno
import json
import os
from pathlib import Path
import select
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time


def environment(exe, home):
    return {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(home / ".config"),
        "XDG_STATE_HOME": str(home / ".state"),
        "XS_XSH_BIN": str(exe.with_name("xsh")),
    }


def run(exe, home, *args, ok=True, prefix=(), timeout=25):
    result = subprocess.run(
        [*prefix, exe, *args], cwd=home, env=environment(exe, home), capture_output=True, timeout=timeout
    )
    if ok is True:
        assert result.returncode == 0, (args, result)
    elif ok is False:
        assert result.returncode != 0, (args, result)
    return result


def wire_total(output, direction):
    label = f"Total bytes {direction}: ".encode()
    line = next(line for line in output.splitlines() if line.startswith(label))
    return int(line.removeprefix(label).replace(b",", b""))


@contextlib.contextmanager
def daemon(exe, home, sockets=(), prefix=(), allow_killed=False):
    command = [exe, "serve"]
    if sockets:
        # Reproduce the activation ABI while retaining the original listeners in this process.
        command = [sys.executable, "-c", """
import fcntl, os, sys
copies = [fcntl.fcntl(int(fd), fcntl.F_DUPFD_CLOEXEC, 5) for fd in sys.argv[1:3]]
for target, source in enumerate(copies, 3):
    os.dup2(source, target, inheritable=True)
for fd in set(map(int, sys.argv[1:3])) - {3, 4}:
    os.close(fd)
os.environ.update(LISTEN_PID=str(os.getpid()), LISTEN_FDS="2")
os.execv(sys.argv[3], sys.argv[3:])
""", *map(str, sockets), *command]
    log_path = home / "daemon.log"
    with log_path.open("wb") as log, subprocess.Popen(
        [*prefix, *command],
        cwd=home,
        env={
            "PATH": os.environ["PATH"],
            "HOME": str(home),
            "XDG_CONFIG_HOME": str(home / ".config"),
            "XDG_STATE_HOME": str(home / ".state"),
        },
        pass_fds=sockets,
        stderr=log,
    ) as process:
        try:
            deadline = time.monotonic() + 15
            ready = False
            while time.monotonic() < deadline:
                ready = b"listening on UDP" in log_path.read_bytes()
                if ready or process.poll() is not None:
                    break
                time.sleep(.025)
            assert ready, log_path.read_bytes()
            yield process
        finally:
            if process.poll() is None:
                process.terminate()
            try:
                process.wait(timeout=15)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
                raise
            expected = (0, -signal.SIGKILL) if allow_killed else (0,)
            assert process.returncode in expected, log_path.read_bytes()


def config(home, port, address="127.0.0.1"):
    directory = home / ".config/xcalibur"
    directory.mkdir(parents=True)
    (directory / "xsh.toml").write_text(
        f'[net]\nbind = "{address}"\nport = {port}\nlan_only = true\nmdns = false\n'
    )


def check_reload(peer, xsh, server, xs, owner, port):
    config = server / ".config/xcalibur/xsh.toml"
    valid = config.read_bytes()
    edited = config.with_suffix(".edit")
    log = server / "daemon.log"
    edited.write_bytes(valid + b"\n[peers.incomplete\n")
    edited.replace(config)
    try:
        rejected = run(xsh, server, "reload", ok=False)
        assert b"xsh.toml" in rejected.stderr and b"TOML parse error" in rejected.stderr, rejected
        listing = run(xs, owner, "--list-only", "xsh:server/archive/").stdout
        assert b"payload" in listing, listing
    finally:
        edited.write_bytes(valid)
        edited.replace(config)

    hosts = config.with_name("hosts.toml")
    hosts.write_text("[[host]\n")
    rejected = run(xsh, server, "reload", ok=False)
    assert b"hosts.toml" in rejected.stderr, rejected
    mark = log.stat().st_size
    peer.send_signal(signal.SIGHUP)
    deadline = time.monotonic() + 5
    while b"hosts.toml" not in log.read_bytes()[mark:]:
        assert peer.poll() is None, "the daemon exited after a bad reload"
        assert time.monotonic() < deadline, "SIGHUP did not report the malformed host catalog"
        time.sleep(.025)
    hosts.write_text('[[host]]\nname = "owner"\n')
    assert b"Reloaded xsh configuration" in run(xsh, server, "reload").stdout

    edited.write_bytes(valid.replace(f"port = {port}\n".encode(), b"port = 0\n"))
    edited.replace(config)
    pending = run(xsh, server, "reload").stdout
    assert b"Listener and discovery changes require a restart" in pending, pending
    listing = run(xs, owner, "--list-only", "xsh:server/archive/").stdout
    assert b"payload" in listing, listing
    # Removal still applies when a listener edit is pending and the host catalog is bad.
    hosts.write_text("[[host]\n")


def daemon_status(xsh, server):
    return json.loads(run(xsh, server, "status", "--json").stdout)


def check_status(xsh, server, xs, owner, fingerprint, port, size, lane_mode):
    before = daemon_status(xsh, server)
    assert before["fingerprint"] == fingerprint and before["port"] == port, before
    assert before["version"] and before["uptime_secs"] >= 0, before
    assert not before["peers"] and not before["services"], before
    assert before["bytes_in"] == before["bytes_out"] == 0, before
    assert fingerprint.encode() in run(xsh, server, "status").stdout

    with tempfile.TemporaryFile() as log, subprocess.Popen(
        [xs, "-aW", "--no-auto-compress", "--bwlimit=1m", "--lanes=3", "--progress=json",
         "source/", "xsh:server/status-check/"],
        cwd=owner, env=environment(xs, owner), stderr=log,
    ) as transfer:
        try:
            deadline = time.monotonic() + 8
            while True:
                live = daemon_status(xsh, server)
                if live["services"] == {"xs": 1} and live["bytes_in"] > 0:
                    break
                assert transfer.poll() is None and time.monotonic() < deadline, live
                time.sleep(.025)
            peer, = live["peers"]
            assert peer["name"] == "owner" and peer["fingerprint"].startswith("xsh:"), peer
            assert peer["path"] == "direct" and peer["rtt_us"] is not None, peer
            assert peer["streams"] == 1 and peer["services"] == {"xs": 1}, peer
            paired = {row["name"]: row for row in json.loads(run(xsh, server, "peers", "--json").stdout)}
            assert paired["owner"]["reachable"] is True and paired["owner"]["path"] == "direct", paired
            assert paired["guest"]["reachable"] is None, paired

            with subprocess.Popen(
                [xsh, "status", "--json", "--watch"], cwd=server,
                env=environment(xsh, server), stdout=subprocess.PIPE, bufsize=0,
            ) as watch:
                try:
                    samples = []
                    for _ in range(2):
                        assert select.select([watch.stdout], [], [], 5)[0], "status watch stalled"
                        samples.append(json.loads(watch.stdout.readline()))
                finally:
                    if watch.poll() is None:
                        watch.terminate()
                    watch.wait(timeout=5)
            assert samples[0]["bytes_in"] < samples[1]["bytes_in"], samples
            assert samples[0]["uptime_secs"] < samples[1]["uptime_secs"], samples
            assert transfer.wait(timeout=12) == 0
        finally:
            if transfer.poll() is None:
                transfer.kill()
                transfer.wait()
        log.seek(0)
        events = [json.loads(line) for line in log if line.startswith(b"{")]
        transport = next(event["transport"] for event in events if event["type"] == "start")
        assert transport["data_transport"] == lane_mode.lower(), transport

    deadline = time.monotonic() + 5
    while (after := daemon_status(xsh, server))["peers"] or after["services"]:
        assert time.monotonic() < deadline, after
        time.sleep(.025)
    assert size <= after["bytes_in"] <= size + (64 << 10), after
    assert after["bytes_out"] > 0, after


@contextlib.contextmanager
def listeners(inherited):
    udp, tcp = free_pair()
    with udp, tcp:
        port = udp.getsockname()[1]
        if inherited:
            tcp.listen()
            yield port, (udp.fileno(), tcp.fileno())
            return
    yield port, ()


def free_pair():
    """A UDP and a TCP socket on one port. A free UDP port may be in use for TCP."""
    for attempt in range(20):
        udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        tcp = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        try:
            udp.bind(("127.0.0.1", 0))
            tcp.bind(udp.getsockname())
            return udp, tcp
        except OSError as error:
            udp.close()
            tcp.close()
            if error.errno != errno.EADDRINUSE or attempt == 19:
                raise


def plain_hosts(binaries, owner, server, guest, payload):
    repo = Path(__file__).resolve().parents[3]
    xs, xshd = binaries / "xs", binaries / "xshd"
    ssh_home = owner / "ssh-home"
    ssh_home.mkdir()
    ssh = ssh_home / "ssh"
    ssh.write_text('''#!/bin/sh
if [ "$1" = -G ]; then printf 'loglevel QUIET\\n'; exit; fi
cd "$XS_TEST_SSH_HOME" || exit
if [ "${XS_TEST_RSYNC_ONLY:-}" = 1 ]; then
    case "$*" in *' xs --server') exit 127;; esac
fi
PATH="$XS_TEST_BIN_DIR:/usr/bin:/bin"
export PATH
exec "$XS_TEST_FAKESSH" "$@"
''')
    ssh.chmod(0o755)
    hosts = owner / "hosts.toml"
    base = '[[host]]\nname = "server"\nssh = "server"\n'

    def transfer(home, *args, variables=None, expected=None):
        env = environment(xs, home) | {
            "PATH": f"{ssh_home}{os.pathsep}{os.environ['PATH']}",
            "XS_TEST_SSH_HOME": str(ssh_home),
            "XS_TEST_FAKESSH": str(repo / "xs/tests/fakessh.sh"),
            "XS_TEST_BIN_DIR": str(binaries),
            "XCAL_HOSTS": str(hosts),
        } | (variables or {})
        result = subprocess.run([xs, *args], cwd=home, env=env, capture_output=True, timeout=20)
        if expected:
            assert result.returncode == 0, result
            events = list(map(json.loads, result.stderr.splitlines()))
            selected = next(event["transport"] for event in events if event["type"] == "done")
            assert selected["kind"] == expected, selected
            assert f"transport is {expected}".encode() in result.stdout, result
        return result

    hosts.write_text(base)
    options = ("-av", "--progress=json")
    transfer(owner, *options, "source/", "server:auto-push/", expected="xsh")
    assert (server / "auto-push/payload").read_bytes() == payload
    hosts.write_text(base + 'transport = "auto"\n')
    transfer(owner, *options, "--lanes=3", "server:auto-push/", "auto-pull/", expected="xsh")
    assert (owner / "auto-pull/payload").read_bytes() == payload

    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as silent:
        silent.bind(("127.0.0.1", 0))
        hosts.write_text(base + f'address = "127.0.0.1"\nport = {silent.getsockname()[1]}\n')
        transfer(owner, *options, "source/", "server:stale-address/", expected="xsh")
        assert (server / "stale-address/payload").read_bytes() == payload
    hosts.write_text(base + 'transport = "auto"\n')

    old_connector = owner / "old-xsh"
    old_connector.write_text("#!/bin/sh\nprintf 'unexpected argument --auto\\n' >&2\nexit 2\n")
    old_connector.chmod(0o755)
    transfer(owner, *options, "source/", "server:old-connector/",
             variables={"XS_XSH_BIN": str(old_connector)}, expected="ssh")
    assert (ssh_home / "old-connector/payload").read_bytes() == payload

    # An authenticated guest receives a service refusal. It must never start SSH.
    refused = transfer(guest, "--list-only", "server:ssh")
    assert refused.returncode != 0 and b"requires the owner role" in refused.stderr, refused

    hosts.write_text(base + 'transport = "ssh"\n')
    transfer(owner, *options, "source/", "server:force-ssh/", expected="ssh")
    hosts.write_text(base + 'transport = "xsh"\n')
    transfer(owner, *options, "source/", "server:force-xsh/", expected="xsh")
    transfer(owner, *options, "-e", str(ssh), "source/", "server:shell-option/", expected="ssh")
    transfer(owner, *options, "source/", "server:shell-env/", variables={"XSYNC_RSH": str(ssh)}, expected="ssh")
    assert (server / "force-xsh/payload").read_bytes() == payload
    for directory in ("force-ssh", "shell-option", "shell-env"):
        assert (ssh_home / directory / "payload").read_bytes() == payload
        assert not (server / directory).exists()

    hosts.write_text(base + '\n[[host]]\nname = "missing"\nssh = "missing"\ntransport = "xsh"\n')
    refused = transfer(owner, "-a", "source/", "missing:forced-missing/")
    assert refused.returncode != 0 and b"not paired" in refused.stderr, refused
    assert not (ssh_home / "forced-missing").exists()
    transfer(owner, *options, "source/", "unpaired:unpaired-fallback/", expected="ssh")

    offline = owner / "offline"
    config(offline, 47820)
    pin = json.loads(run(xshd, offline, "identity", "--json").stdout)["key"]
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as silent:
        silent.bind(("127.0.0.1", 0))
        port = silent.getsockname()[1]
        run(xshd, owner, "peers", "add", "offline", pin, "--address", f"127.0.0.1:{port}")
        started = time.monotonic()
        transfer(owner, *options, "--lanes=3", "source/", "offline:timeout-fallback/", expected="ssh")
        elapsed = time.monotonic() - started
        assert 0.28 <= elapsed < 5, elapsed
    for directory in ("unpaired-fallback", "timeout-fallback"):
        assert (ssh_home / directory / "payload").read_bytes() == payload
    if shutil.which("rsync"):
        copied = transfer(owner, "-av", "--lanes", "3", "source/", "unpaired:rsync-fallback/",
                          variables={"XS_TEST_RSYNC_ONLY": "1"})
        assert copied.returncode == 0 and b"falling back to rsync" in copied.stderr, copied
        assert (ssh_home / "rsync-fallback/payload").read_bytes() == payload
    print("Verified plain host selection, SSH overrides, refusal, and timeout fallback", flush=True)


def exercise(binaries, temp, integration_tests, difftest, lane_mode, port, sockets):
    xshd = binaries / "xshd"
    xs = binaries / "xs"
    server, owner, guest, stranger = (temp / name for name in ("server", "owner", "guest", "stranger"))
    for home in (server, owner, guest, stranger):
        config(home, port)

    legacy = server / ".config/xs-helper/secret.key"
    legacy.parent.mkdir()
    legacy.write_bytes(os.urandom(32))
    legacy.chmod(0o600)
    identity = json.loads(run(xshd, server, "identity", "--json").stdout)
    assert identity["adopted"] == "xs-helper", identity
    key_file = server / ".config/xcalibur/identity/secret.key"
    assert key_file.read_bytes() == legacy.read_bytes()
    assert key_file.stat().st_mode & 0o777 == 0o600
    server_key = identity["key"]
    assert server_key == json.loads(run(xshd, server, "identity", "--json").stdout)["key"]

    keys = {}
    for home in (owner, guest, stranger):
        keys[home.name] = json.loads(run(xshd, home, "identity", "--json").stdout)["key"]
        run(xshd, home, "peers", "add", "server", server_key, "--address", f"127.0.0.1:{port}")
    run(xshd, server, "peers", "add", "owner", keys["owner"])
    run(xshd, server, "peers", "add", "guest", keys["guest"], "--role", "guest")
    assert b"already paired" in run(xshd, server, "peers", "add", "owner", keys["owner"]).stdout
    pins = json.loads(run(xshd, server, "peers", "list", "--json").stdout)
    assert {pin["name"]: pin["key"] for pin in pins} == {name: keys[name] for name in ("guest", "owner")}

    source = owner / "source"
    source.mkdir()
    payload = os.urandom(3 * 1024 * 1024)
    (source / "payload").write_bytes(payload)
    (source / "nested").mkdir()
    (source / "nested/link").symlink_to("../payload")
    (source / "mode").write_bytes(b"a")
    (source / "mode").chmod(0o751)
    name = os.fsdecode(b"file-\xff")
    (source / name).write_bytes(b"preserve path bytes")

    with daemon(xshd, server, sockets) as peer:
        xsh = binaries / "xsh"
        check_status(xsh, server, xs, owner, identity["fingerprint"], port, len(payload), lane_mode)
        ping = run(xsh, guest, "ping", "server").stdout
        assert b"direct" in ping and b" ms setup, " in ping and b" ms RTT" in ping, ping
        denied = run(xsh, stranger, "ping", "server", ok=False)
        assert b"ms RTT" not in denied.stdout, denied
        guest_trace = run(xsh, guest, "trace", "server").stdout
        assert b"LAN/direct: ok" in guest_trace and b"TCP lane: unavailable" in guest_trace, guest_trace
        assert b"TCP lane requires the owner role" in guest_trace, guest_trace
        print("Verified diagnostics for paired guests and refusal for unpaired peers", flush=True)
        pushed = run(xs, owner, "-av", "--require-pq", "source/", "xsh:server/archive/")
        assert b"X25519MLKEM768" in pushed.stderr + pushed.stdout, pushed
        assert (server / "archive/payload").read_bytes() == payload
        assert (server / "archive/nested/link").readlink() == Path("../payload")
        assert (server / "archive/mode").stat().st_mode & 0o777 == 0o751
        assert (server / "archive" / name).read_bytes() == b"preserve path bytes"
        listed = run(xs, owner, "--list-only", "xsh:server/archive/").stdout
        assert b"payload" in listed, listed
        run(xs, owner, "-a", "xsh:server/archive/", "pulled/")
        assert (owner / "pulled/payload").read_bytes() == payload

        laned = run(xs, owner, "-av", "--stats", "--no-auto-compress", "--lanes", "3", "source/", "xsh:server/parallel/")
        assert f"3 {lane_mode} data lanes".encode() in laned.stderr, laned
        assert (server / "parallel/payload").read_bytes() == payload
        assert len(payload) <= wire_total(laned.stdout, "sent") < len(payload) + (64 << 10), laned.stdout
        bytes_out = daemon_status(xsh, server)["bytes_out"]
        laned = run(xs, owner, "-a", "--stats", "--progress=json", "--lanes=3", "xsh:server/parallel/", "parallel-pull/")
        events = [json.loads(line) for line in laned.stderr.splitlines()]
        transport = next(event["transport"] for event in events if event["type"] == "start")
        assert transport["kind"] == "xsh" and transport["peer"] == "server", transport
        assert transport["key"] == server_key and transport["fingerprint"] == identity["fingerprint"], transport
        assert transport["lanes"] == 3 and transport["data_transport"] == lane_mode.lower(), transport
        assert transport["kex"] == "X25519MLKEM768" and transport["ktls"] is False, transport
        if lane_mode == "TCP":
            assert transport["cipher"] in ("AES-256-GCM", "ChaCha20-Poly1305"), transport
        assert (owner / "parallel-pull/payload").read_bytes() == payload
        received = wire_total(laned.stdout, "received")
        assert len(payload) <= received < len(payload) + (64 << 10), laned.stdout
        sent = daemon_status(xsh, server)["bytes_out"] - bytes_out
        assert len(payload) <= sent < len(payload) + (64 << 10), sent
        done = next(event for event in events if event["type"] == "done")
        assert done["wire_bytes"] == received, (done, laned.stdout)

        if lane_mode == "TCP":
            plain_hosts(binaries, owner, server, guest, payload)

        (source / "mode").unlink()
        (source / "new").write_bytes(b"not present during dry run")
        run(xs, owner, "-an", "--delete", "source/", "xsh:server/archive/")
        assert (server / "archive/mode").is_file()
        assert not (server / "archive/new").exists()
        run(xs, owner, "-a", "--delete", "source/", "xsh:server/archive/")
        assert not (server / "archive/mode").exists()
        assert (server / "archive/new").read_bytes() == b"not present during dry run"

        suite_env = os.environ | {
            "XCAL_XSH_CONFIG": str(owner / ".config/xcalibur/xsh.toml"),
            "XS_TEST_XSH_PEER": "server",
            "XS_XSH_BIN": str(binaries / "xsh"),
        }
        for test in integration_tests:
            subprocess.run([test], env=suite_env, check=True, timeout=240)
        if difftest:
            repo = Path(__file__).resolve().parents[3]
            subprocess.run(
                [
                    sys.executable, repo / "xs/tests/difftest.py",
                    "--xsync", xs, "--rsync", difftest, "--xsh-peer", "server",
                ],
                env=suite_env, check=True, timeout=240,
            )

        refused = run(xs, guest, "--list-only", "xsh:server/archive/", ok=False)
        assert b"requires the owner role" in refused.stderr, refused
        refused = run(xs, stranger, "--list-only", "xsh:server/archive/", ok=False)
        assert b"refused" in refused.stderr + refused.stdout, refused
        check_reload(peer, xsh, server, xs, owner, port)
        run(xshd, server, "peers", "remove", "owner")
        deadline = time.monotonic() + 5
        while True:
            attempt = run(xs, owner, "--list-only", "xsh:server/archive/", ok=None)
            if attempt.returncode:
                assert b"refused" in attempt.stderr, attempt
                break
            assert time.monotonic() < deadline, "the daemon has not revoked the owner's key"
            time.sleep(.025)
    print(f"Verified xsh push and pull over one QUIC stream and parallel {lane_mode} lanes")
    print("Verified listing, dry run, delete, legacy seed adoption, and access refusal")
    print("Verified explicit reload, malformed configuration, listener settings, and live revocation")
    print("Verified daemon identity, live status, service cleanup, and cumulative traffic")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary_directory", type=lambda value: Path(value).resolve())
    parser.add_argument("--integration-test", "--everyday-test", action="append", default=[],
                        type=lambda value: Path(value).resolve(), metavar="PATH")
    parser.add_argument("--difftest", metavar="RSYNC", help="run the remote rsync comparison cases")
    parser.add_argument("--lane-mode", choices=("TCP", "QUIC"), default="TCP",
                        help="expected data lane transport in this test network")
    parser.add_argument("--inherited-sockets", action="store_true",
                        help="pass both prebound listeners through the Linux systemd activation ABI")
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xsh-phase1-") as directory, listeners(options.inherited_sockets) as (port, sockets):
        exercise(options.binary_directory, Path(directory), options.integration_test,
                 options.difftest, options.lane_mode, port, sockets)
