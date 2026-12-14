#!/usr/bin/env python3
"""Copy and verify a corpus between two paired daemons linked by a private veth."""

import argparse
import contextlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

from phase1 import config, daemon, environment, run


@contextlib.contextmanager
def namespace(*, mount=False):
    # Keep the namespace alive without registering a named namespace on the host.
    with subprocess.Popen(
        ["unshare", "--net", *(["--mount"] if mount else []), "--", "cat"],
        stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
    ) as keeper:
        try:
            origin = os.stat("/proc/self/ns/net").st_ino
            deadline = time.monotonic() + 5
            while keeper.poll() is None and time.monotonic() < deadline:
                if os.stat(f"/proc/{keeper.pid}/ns/net").st_ino != origin:
                    break
                time.sleep(.025)
            else:
                raise RuntimeError("could not create the fixture network namespace")
            yield keeper.pid
        finally:
            keeper.stdin.close()
            try:
                keeper.wait(timeout=5)
            except subprocess.TimeoutExpired:
                keeper.kill()
                keeper.wait()


def ns(pid, *, mount=False, cwd=None):
    command = ["nsenter", "--target", str(pid), "--net"]
    if mount:
        command.append("--mount")
    if cwd is not None:
        command.append(f"--wdns={cwd}")
    return [*command, "--"]


def as_user(pid, uid, *, mount=False, cwd=None):
    prefix = ns(pid, mount=mount, cwd=cwd)
    return prefix if uid is None else [
        *prefix, "setpriv", "--reuid", str(uid), "--regid", str(uid), "--clear-groups",
    ]


def pair(xshd, client, server, client_prefix, server_prefix, port):
    pins = [json.loads(run(xshd, home, "identity", "--json", prefix=prefix).stdout)["key"]
            for home, prefix in ((client, client_prefix), (server, server_prefix))]
    assert pins[0] != pins[1]
    run(xshd, client, "peers", "add", "server", pins[1], "--address", f"192.0.2.2:{port}", prefix=client_prefix)
    run(xshd, server, "peers", "add", "client", pins[0], "--address", f"192.0.2.1:{port}", prefix=server_prefix)


def block_tcp(pid, *, reject):
    verdict = ["reject", "with", "tcp", "reset"] if reject else ["drop"]
    for args in (["add", "table", "inet", "xsh_fixture"],
                 ["add", "chain", "inet", "xsh_fixture", "output { type filter hook output priority 0; policy accept; }"],
                 ["add", "rule", "inet", "xsh_fixture", "output", "meta", "l4proto", "tcp", *verdict]):
        subprocess.run([*ns(pid), "nft", *args], check=True)


def lan(left, right):
    # Both devices are created inside the fixture. Even momentarily they never touch the host LAN.
    subprocess.run([
        "ip", "link", "add", "xsh0", "netns", str(left), "type", "veth",
        "peer", "name", "xsh0", "netns", str(right),
    ], check=True)
    for pid, address in ((left, "192.0.2.1"), (right, "192.0.2.2")):
        subprocess.run([*ns(pid), "ip", "link", "set", "lo", "up"], check=True)
        subprocess.run([*ns(pid), "ip", "address", "add", f"{address}/30", "dev", "xsh0"], check=True)
        subprocess.run([*ns(pid), "ip", "link", "set", "xsh0", "up"], check=True)


def own_tree(root, uid):
    if uid is not None:
        os.chown(root, uid, uid)
        for directory, children, files in os.walk(root):
            for name in children + files:
                os.chown(Path(directory) / name, uid, uid, follow_symlinks=False)


def make_corpus(source, full):
    source.mkdir()
    (source / "empty").touch()
    (source / "byte").write_bytes(b"x")
    (source / "aligned").write_bytes(os.urandom(1 << 20))
    (source / "unaligned").write_bytes(os.urandom((1 << 20) + 1))
    (source / os.fsdecode(b"raw-\xff")).write_bytes(b"non-UTF-8 path")
    os.link(source / "unaligned", source / "hardlink")
    (source / "symlink").symlink_to("unaligned")
    os.setxattr(source / "aligned", "user.xsh.fixture", b"xattr\x00value")
    deep = source.joinpath(*[f"level-{i}" for i in range(24)])
    deep.mkdir(parents=True)
    (deep / "leaf").write_bytes(b"deep leaf")
    (source / "empty-dir").mkdir()
    count = 100_000 if full else 512
    for group in range((count + 999) // 1000):
        bucket = source / f"small-{group:03}"
        bucket.mkdir()
        for index in range(min(1000, count - group * 1000)):
            (bucket / f"{index:03}").write_bytes(b"small")
    with (source / "sparse").open("wb") as sparse:
        sparse.write(b"start")
        sparse.seek(((20 << 30) if full else (16 << 20)) - 4)
        sparse.write(b"tail")


def acl(path):
    return subprocess.check_output(["getfacl", "--absolute-names", "--omit-header", "--numeric", "--", path])


def verify(binaries, source, dest, uid):
    subprocess.run([binaries / "xsum", "diff", source, dest], check=True, timeout=240)
    assert (dest / "symlink").readlink() == Path("unaligned")
    assert (dest / "hardlink").stat().st_ino == (dest / "unaligned").stat().st_ino
    assert os.getxattr(dest / "aligned", "user.xsh.fixture") == os.getxattr(source / "aligned", "user.xsh.fixture")
    assert acl(dest / "aligned") == acl(source / "aligned")
    assert (dest / "empty-dir").is_dir()
    assert (dest / "sparse").stat().st_blocks * 512 < 1 << 20
    if uid is not None:
        assert (dest / "aligned").stat().st_uid == uid


def discover(binaries, client, server, left, right, client_prefix, server_prefix):
    xshd = binaries / "xshd"
    for pid in (left, right):
        subprocess.run([*ns(pid), "ip", "route", "replace", "224.0.0.251/32", "dev", "xsh0"], check=True)
    peers = [(client, client_prefix), (server, server_prefix)]
    keys = [json.loads(run(xshd, home, "identity", "--json", prefix=prefix).stdout) for home, prefix in peers]
    for i, (home, prefix) in enumerate(peers):
        remote = peers[1 - i][0].name
        run(xshd, home, "peers", "remove", remote, prefix=prefix)
        run(xshd, home, "peers", "add", remote, keys[1 - i]["key"], prefix=prefix)
        config_path = home / ".config/xcalibur/xsh.toml"
        config_path.write_text(config_path.read_text().replace("mdns = false", "mdns = true"))

    # Observe the actual multicast TXT record on the same isolated LAN.
    listener = r"""
import socket
import sys
with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as mdns:
    mdns.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    mdns.bind(("", 5353))
    mdns.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP,
                    socket.inet_aton("224.0.0.251") + socket.inet_aton("192.0.2.1"))
    mdns.settimeout(12)
    print("ready", flush=True)
    while True:
        data = mdns.recv(9000)
        if b"\x04_xsh\x04_udp" in data and sys.argv[1].encode() in data:
            break
"""
    with subprocess.Popen([*ns(left), sys.executable, "-c", listener, f"user-data={keys[1]['fingerprint']}"],
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as capture:
        try:
            assert capture.stdout.readline().strip() == b"ready", capture.stderr.read()
            with daemon(xshd, server, prefix=server_prefix):
                ping = run(binaries / "xsh", client, "--lan-only", "ping", "server", prefix=client_prefix).stdout
                assert b"direct via 192.0.2.2:" in ping and keys[1]["fingerprint"].encode() in ping, ping
                result = run(binaries / "xs-rs", client, "-a", "--lanes=0", "--progress=json",
                             "source/byte", "xsh:server/discovered", prefix=client_prefix)
                start = next(event for event in map(json.loads, result.stderr.splitlines()) if event["type"] == "start")
                assert start["transport"]["path"] == "direct" and start["transport"]["key"] == keys[1]["key"], start
                assert (server / "discovered").read_bytes() == b"x"
                assert capture.wait(timeout=12) == 0, capture.stderr.read()
        finally:
            if capture.poll() is None:
                capture.kill()
                capture.wait()
    print("Verified _xsh._udp fingerprint TXT and a direct copy without configured addresses", flush=True)


def port_forward(binaries, client, server, left, right, client_prefix, server_prefix, bind_port):
    public_port = bind_port + 1
    rules = f"""
table ip xsh_port_forward {{
    chain prerouting {{
        type nat hook prerouting priority dstnat;
        ip daddr 192.0.2.2 udp dport {public_port} dnat to :{bind_port}
        ip daddr 192.0.2.2 tcp dport {public_port} dnat to :{bind_port}
    }}
}}
"""
    subprocess.run([*ns(right), "nft", "-f", "-"], check=True, input=rules, text=True)
    # Model a public forward where the daemon's private listener is unreachable.
    filter_rules = f"""
table inet xsh_private_port {{
    chain input {{
        type filter hook input priority filter;
        ip saddr 192.0.2.2 udp sport {bind_port} drop
        ip saddr 192.0.2.2 tcp sport {bind_port} drop
    }}
    chain output {{
        type filter hook output priority filter;
        ip daddr 192.0.2.2 udp dport {bind_port} drop
        ip daddr 192.0.2.2 tcp dport {bind_port} drop
    }}
}}
"""
    subprocess.run([*ns(left), "nft", "-f", "-"], check=True, input=filter_rules, text=True)
    xshd = binaries / "xshd"
    key = json.loads(run(xshd, server, "identity", "--json", prefix=server_prefix).stdout)["key"]
    hosts = client / ".config/xcalibur/hosts.toml"
    hosts.write_text(f'[[host]]\nname = "server"\nssh = "server"\naddress = "192.0.2.2"\nport = {public_port}\n')
    run(xshd, client, "peers", "remove", "server", prefix=client_prefix)
    run(xshd, client, "peers", "add", "server", key, prefix=client_prefix)
    try:
        trace = run(binaries / "xsh", client, "trace", "server", prefix=client_prefix).stdout
        assert f"LAN/direct: ok (direct via 192.0.2.2:{public_port},".encode() in trace, trace
        assert f"TCP lane: ok (192.0.2.2:{public_port},".encode() in trace, trace
        for route, basename in (("xsh:server/", "forward-explicit"), ("server:", "forward-auto")):
            transfer = run(binaries / "xs-rs", client, "-a", "--lanes=2", "--progress=json", "source/byte", route + basename,
                           prefix=client_prefix)
            start = next(event for event in map(json.loads, transfer.stderr.splitlines()) if event["type"] == "start")
            transport = start["transport"]
            assert transport["path"] == "direct" and transport["data_transport"] == "tcp" and transport["key"] == key, transport
            assert (server / basename).read_bytes() == b"x"
    finally:
        hosts.unlink()
        run(xshd, client, "peers", "remove", "server", prefix=client_prefix)
        run(xshd, client, "peers", "add", "server", key, "--address", f"192.0.2.2:{bind_port}", prefix=client_prefix)
        subprocess.run([*ns(left), "nft", "delete", "table", "inet", "xsh_private_port"], check=True)
        subprocess.run([*ns(right), "nft", "delete", "table", "ip", "xsh_port_forward"], check=True)
    print("Verified hosts.toml UDP and TCP port forwarding with discovery disabled", flush=True)


def integration_scratch(root, server_ns, client_uid, server_uid):
    scratch = root / "integration"
    scratch.mkdir(mode=0o700)
    os.chown(scratch, client_uid, client_uid)
    server_prefix = ns(server_ns, mount=True)
    # Map only the test scratch directory. Each account owns its view of the
    # files, so fixtures can still test exact modes and unreadable directories.
    subprocess.run([
        *server_prefix, "mount", "-n", "--bind", "-o",
        f"X-mount.idmap=b:{client_uid}:{server_uid}:1", str(scratch), str(scratch),
    ], check=True)
    server_owner = subprocess.check_output([
        *as_user(server_ns, server_uid, mount=True), sys.executable, "-c",
        'import os, sys; s = os.stat(sys.argv[1]); print(s.st_uid, s.st_gid, s.st_mode & 0o777)',
        str(scratch),
    ], text=True).strip()
    assert server_owner == f"{server_uid} {server_uid} {0o700}", server_owner
    client_owner = scratch.stat()
    assert (client_owner.st_uid, client_owner.st_gid) == (client_uid, client_uid)
    return scratch


def run_integration(tests, binaries, client, client_prefix, scratch):
    env = environment(binaries / "xs-rs", client) | {
        "XCAL_XSH_CONFIG": str(client / ".config/xcalibur/xsh.toml"),
        "XS_TEST_XSH_PEER": "server",
        "XS_TEST_BIN_DIR": str(binaries),
        "TMPDIR": str(scratch),
    }
    for test in tests:
        subprocess.run([*client_prefix, test], cwd=client, env=env, check=True, timeout=240)
    print(f"Verified {len(tests)} xs-rs integration binaries across separate UIDs and network namespaces", flush=True)


def exercise(binaries, root, left, right, separate_users, full, tests):
    client, server = root / "client", root / "server"
    uids = (65533, 65534) if separate_users else (None, None)
    client_prefix = as_user(left, uids[0])
    # Resolve the daemon's home inside the new mount namespace so relative
    # destinations are still interpreted from that home.
    server_prefix = as_user(right, uids[1], mount=bool(tests), cwd=server if tests else None)
    xshd = binaries / "xshd"
    xs = binaries / "xs-rs"
    port = 47820
    config(client, port, "192.0.2.1")
    config(server, port, "192.0.2.2")
    source = client / "source"
    make_corpus(source, full)
    own_tree(client, uids[0])
    own_tree(server, uids[1])
    # A rootless user namespace may map only our own UID.
    acl_uid = 65532 if separate_users else os.getuid()
    subprocess.run(["setfacl", "-m", f"u:{acl_uid}:r--", "--", source / "aligned"], check=True)
    client.chmod(0o700)
    server.chmod(0o700)
    pair(xshd, client, server, client_prefix, server_prefix, port)
    scratch = integration_scratch(root, right, *uids) if tests else None

    with daemon(xshd, server, prefix=server_prefix), daemon(xshd, client, prefix=client_prefix):
        if scratch is not None:
            run_integration(tests, binaries, client, client_prefix, scratch)
        if not full:
            port_forward(binaries, client, server, left, right, client_prefix, server_prefix, port)
        xsh = binaries / "xsh"
        trace = run(xsh, client, "trace", "server", "--lan-only", prefix=client_prefix).stdout
        assert b"LAN/direct: ok" in trace and b"TCP lane: ok" in trace, trace
        assert b"punched: skipped (LAN-only mode)" in trace and b"relay: skipped (LAN-only mode)" in trace, trace
        for mode, lanes in (("quic_control", 0), ("tcp", 3), ("quic", 3)):
            if mode == "quic":
                block_tcp(left, reject=True)
                trace = run(xsh, client, "trace", "server", prefix=client_prefix).stdout
                assert b"LAN/direct: ok" in trace and b"TCP lane: unavailable" in trace, trace
                assert b"Connection refused" in trace or b"TCP lane timed out" in trace, trace
                print("Verified direct trace and TCP lane reports with and without a reachable listener", flush=True)
            for direction, paths, sender, receiver, uid in (
                ("push", ("source/", "xsh:server/received/"), source, server / "received", uids[1]),
                ("pull", ("xsh:server/received/", "restored/"), server / "received", client / "restored", uids[0]),
            ):
                copied = run(xs, client, "-aHAXSz", "--numeric-ids", f"--lanes={lanes}", "--progress=json", *paths,
                             prefix=client_prefix, timeout=300)
                event = next(event for event in map(json.loads, copied.stderr.splitlines()) if event["type"] == "start")
                transport = event["transport"]
                assert transport["data_transport"] == mode and transport["lanes"] == lanes, transport
                assert transport["kex"] == "X25519MLKEM768", transport
                verify(binaries, sender, receiver, uid)
                print(f"Verified {mode} {direction} across two network namespaces", flush=True)
            shutil.rmtree(server / "received")
            shutil.rmtree(client / "restored")
    if not full:
        discover(binaries, client, server, left, right, client_prefix, server_prefix)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    parser.add_argument("--scratch", type=lambda value: Path(value).resolve())
    parser.add_argument("--separate-users", action="store_true", help="run the peers with distinct Linux UIDs (requires root)")
    parser.add_argument("--full", action="store_true", help="use 100,000 small files and a 20 GiB sparse file")
    parser.add_argument("--integration-test", action="append", default=[], type=lambda value: Path(value).resolve(),
                        metavar="PATH", help="run an xs-rs integration binary across both users")
    args = parser.parse_args()
    if args.full and args.scratch is None:
        parser.error("--full requires --scratch on a disk filesystem")
    if args.integration_test and not args.separate_users:
        parser.error("--integration-test requires --separate-users")
    with tempfile.TemporaryDirectory(prefix="xsh-lan-", dir=args.scratch) as tmp, namespace() as left, \
            namespace(mount=bool(args.integration_test)) as right:
        root = Path(tmp)
        binaries = args.binaries
        tests = []
        if args.separate_users:
            # CI's checkout may be private. Give the fixture users only these binaries.
            root.chmod(0o755)
            binaries = root / "bin"
            binaries.mkdir()
            for name in ("xsh", "xshd", "xs-rs", "xsum"):
                shutil.copy2(args.binaries / name, binaries / name)
            if args.integration_test:
                script = Path(__file__).resolve().parents[2] / "xs/tests/fakessh.sh"
                shutil.copy2(script, binaries / script.name)
                for index, test in enumerate(args.integration_test):
                    target = binaries / f"integration-{index}"
                    shutil.copy2(test, target)
                    tests.append(target)
        lan(left, right)
        exercise(binaries, root, left, right, args.separate_users, args.full, tests)


if __name__ == "__main__":
    main()
