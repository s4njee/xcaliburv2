#!/usr/bin/env python3
"""Verify xsh between two NAT routers with a private hybrid TLS relay."""

import argparse
from contextlib import ExitStack, contextmanager
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from lan import make_corpus, namespace, ns, verify
from phase1 import daemon, environment, run


RELAY = "192.0.2.1"
HTTPS = 8443
PORT = 47820


def command(pid, *args, **options):
    return subprocess.run([*ns(pid), *args], check=True, **options)


def link(left, right):
    left_pid, left_name, left_addr = left
    right_pid, right_name, right_addr = right
    subprocess.run(["ip", "link", "add", left_name, "netns", str(left_pid), "type", "veth",
                    "peer", "name", right_name, "netns", str(right_pid)], check=True)
    for pid, name, address in (left, right):
        command(pid, "ip", "address", "add", address, "dev", name)
        command(pid, "ip", "link", "set", name, "up")


def configure_nat(left, left_router, spine, right_router, right):
    link((left, "xsh0", "10.80.0.2/24"), (left_router, "lan", "10.80.0.1/24"))
    link((left_router, "wan", "192.0.2.2/30"), (spine, "west", f"{RELAY}/30"))
    link((spine, "east", "198.51.100.1/30"), (right_router, "wan", "198.51.100.2/30"))
    link((right_router, "lan", "10.81.0.1/24"), (right, "xsh0", "10.81.0.2/24"))
    for pid in (left, left_router, spine, right_router, right):
        command(pid, "ip", "link", "set", "lo", "up")
    for pid, gateway in ((left, "10.80.0.1"), (left_router, RELAY),
                         (right, "10.81.0.1"), (right_router, "198.51.100.1")):
        command(pid, "ip", "route", "add", "default", "via", gateway)
    for pid in (left_router, right_router, spine):
        command(pid, "sysctl", "-qw", "net.ipv4.ip_forward=1")
    for pid in (left_router, right_router):
        command(pid, "nft", "-f", "-", text=True, input="""
table inet xsh_nat {
    chain input {
        type filter hook input priority filter;
        # Unsolicited UDP still addressed to the router has no NAT mapping.
        iifname "wan" meta l4proto udp drop
    }
    chain forward {
        type filter hook forward priority filter; policy drop;
        ct state established,related accept
        iifname "lan" oifname "wan" accept
    }
    chain nat {
        type nat hook postrouting priority srcnat;
        oifname "wan" masquerade
    }
}
""")
    command(spine, "nft", "-f", "-", text=True, input=f"""
table inet xsh_paths {{
    counter direct {{ }}
    counter relay {{ }}
    chain forward {{
        type filter hook forward priority filter;
        meta l4proto udp counter name direct
    }}
    chain input {{
        type filter hook input priority filter;
        ip daddr {RELAY} tcp dport {HTTPS} counter name relay
    }}
}}
""")


def certs(root):
    for args in (
        ("req", "-x509", "-days", "2", "-sha256", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
         "-nodes", "-subj", "/CN=xsh fixture CA", "-addext", "basicConstraints=critical,CA:TRUE",
         "-keyout", "ca.key", "-out", "ca.pem"),
        ("req", "-new", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-subj", f"/CN={RELAY}",
         "-addext", f"subjectAltName=IP:{RELAY}", "-addext", "extendedKeyUsage=serverAuth",
         "-keyout", "relay.key", "-out", "relay.csr"),
        ("x509", "-req", "-days", "2", "-sha256", "-in", "relay.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
         "-set_serial", "1", "-copy_extensions", "copy", "-out", "relay.pem"),
    ):
        subprocess.run(["openssl", *args], cwd=root, capture_output=True, check=True)


@contextmanager
def relay(xsh, root, pid):
    certs(root)
    log = root / "relay.log"
    with log.open("wb") as output, subprocess.Popen(
        [*ns(pid), xsh, "relay", "--listen", f"{RELAY}:{HTTPS}", "--cert", "relay.pem", "--key", "relay.key"],
        cwd=root, env=environment(xsh, root), stderr=output,
    ) as process:
        try:
            deadline = time.monotonic() + 10
            while b"relay listening" not in log.read_bytes():
                assert process.poll() is None and time.monotonic() < deadline, log.read_text()
                time.sleep(.02)
            yield
        finally:
            if process.poll() is None:
                process.terminate()
            try:
                assert process.wait(timeout=10) == 0, log.read_text()
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
                raise


def config(home, address, ca):
    directory = home / ".config/xcalibur"
    directory.mkdir(parents=True)
    (directory / "xsh.toml").write_text(f"""[net]
bind = "{address}"
port = {PORT}
mdns = false
relays = ["https://{RELAY}:{HTTPS}"]
relay_ca = {json.dumps(str(ca))}
""")


def bytes_on(pid, name):
    result = command(pid, "nft", "-j", "list", "counter", "inet", "xsh_paths", name, capture_output=True)
    return next(item["counter"]["bytes"] for item in json.loads(result.stdout)["nftables"] if "counter" in item)


def transfer(binaries, client, left, spine, source, dest, paths, via_relay, full):
    direct_before = bytes_on(spine, "direct")
    relay_before = bytes_on(spine, "relay")
    options = ("-aHAXSz", "--numeric-ids") if full else ("-aW", "--no-auto-compress", "--bwlimit=4m")
    copy = run(binaries / "xs-rs", client, *options, "--progress=json", *paths, prefix=ns(left),
               timeout=300 if full else 35)
    events = list(map(json.loads, copy.stderr.splitlines()))
    reports = [event["transport"] for event in events if event["type"] in ("start", "done")]
    assert all(report["kind"] == "xsh" and report["kex"] == "X25519MLKEM768" for report in reports), reports
    direct_bytes = bytes_on(spine, "direct") - direct_before
    relay_bytes = bytes_on(spine, "relay") - relay_before
    if full:
        verify(binaries, source, dest, None)
    else:
        subprocess.run([binaries / "xsum", "diff", source, dest], check=True, timeout=20)
    size = 1 if full else (source / "payload").stat().st_size
    print(f"{paths} reported {reports[0]['path']} -> {reports[-1]['path']}, "
          f"{direct_bytes} direct bytes, {relay_bytes} relay ingress bytes", flush=True)
    if via_relay:
        assert direct_bytes == 0 and relay_bytes >= size and reports[-1]["path"] == "relayed", reports
    else:
        assert direct_bytes >= size // 2 and reports[-1]["path"] == "punched", reports


def exercise(binaries, root, left, spine, right, full):
    xshd = binaries / "xshd"
    client, server = root / "client", root / "server"
    for home, address in ((client, "10.80.0.2"), (server, "10.81.0.2")):
        config(home, address, root / "ca.pem")
    client_key, server_key = (json.loads(run(xshd, home, "identity", "--json").stdout)["key"] for home in (client, server))
    # No private or public endpoint address is supplied. The relay introduces the peers.
    run(xshd, server, "peers", "add", "client", client_key)
    run(xshd, client, "peers", "add", "server", server_key)
    source = client / "source"
    if full:
        make_corpus(source, True)
        subprocess.run(["setfacl", "-m", f"u:{os.getuid()}:r--", "--", source / "aligned"], check=True)
    else:
        source.mkdir()
        (source / "payload").write_bytes(os.urandom(24 << 20))
    with relay(binaries / "xsh", root, spine), daemon(xshd, server, prefix=ns(right)):
        classical = subprocess.run([*ns(left), "openssl", "s_client", "-connect", f"{RELAY}:{HTTPS}",
                                    "-CAfile", root / "ca.pem", "-verify_ip", RELAY, "-verify_return_error",
                                    "-tls1_3", "-groups", "X25519"], input=b"", capture_output=True, timeout=5)
        assert classical.returncode != 0 and b"handshake failure" in classical.stderr, classical.stderr
        modes = (("relayed", True),) if full else (("punched", False), ("relayed", True))
        for name, via_relay in modes:
            if via_relay:
                # The only forwarded UDP is between the routers. Traffic to the relay itself uses input.
                command(spine, "nft", "insert", "rule", "inet", "xsh_paths", "forward", "meta", "l4proto", "udp", "drop")
            if not full:
                trace = run(binaries / "xsh", client, "trace", "server", prefix=ns(left), timeout=55).stdout
                assert b"LAN/direct: unavailable" in trace and b"relay: ok" in trace, trace
                if via_relay:
                    assert b"punched: unavailable (no direct path was selected" in trace, trace
                    assert b"TCP lane: unavailable (no direct IP address for TCP)" in trace, trace
                    ping = run(binaries / "xsh", client, "ping", "server", prefix=ns(left)).stdout
                    assert b"relayed" in ping and b" ms RTT" in ping, ping
                    peers = run(binaries / "xsh", client, "peers", "--probe", "--json", prefix=ns(left))
                    row, = json.loads(peers.stdout)
                    assert row["reachable"] is True and row["path"] == "relayed" and row["version"], row
                    direct = run(binaries / "xsh", client, "--lan-only", "peers", "--probe", "--json", prefix=ns(left))
                    row, = json.loads(direct.stdout)
                    assert row["reachable"] is False, row
                    declined = run(binaries / "xsh", client, "--lan-only", "trace", "server", prefix=ns(left), ok=False)
                    assert b"relay: skipped (LAN-only mode)" in declined.stdout, declined
                    assert b"no authenticated QUIC path" in declined.stderr, declined
                else:
                    assert b"punched: ok (punched via" in trace, trace
                    assert b"TCP lane: unavailable" in trace, trace
                print(trace.decode().strip(), flush=True)
            received, restored = server / name, client / name
            transfer(binaries, client, left, spine, source, received, ("source/", f"xsh:server/{name}/"), via_relay, full)
            transfer(binaries, client, left, spine, received, restored, (f"xsh:server/{name}/", f"{name}/"), via_relay, full)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    parser.add_argument("--scratch", type=lambda value: Path(value).resolve())
    parser.add_argument("--full", action="store_true", help="verify the full LAN corpus over relay only")
    args = parser.parse_args()
    if args.full and args.scratch is None:
        parser.error("--full requires --scratch on a disk filesystem")
    with ExitStack() as fixture:
        root = Path(fixture.enter_context(tempfile.TemporaryDirectory(prefix="xsh-relay-", dir=args.scratch)))
        left, left_router, spine, right_router, right = [fixture.enter_context(namespace()) for _ in range(5)]
        configure_nat(left, left_router, spine, right_router, right)
        try:
            exercise(args.binaries, root, left, spine, right, args.full)
        except Exception:
            for path in (root / "relay.log", root / "server/daemon.log"):
                if path.exists():
                    print(path.read_text(), flush=True)
            raise


if __name__ == "__main__":
    main()
