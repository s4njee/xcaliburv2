#!/usr/bin/env python3
"""Exercise a configured stdio service and remote xsum over authenticated xsh."""

import argparse
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time

from phase1 import config, daemon, environment, listeners, run


def identity(xshd, home):
    return json.loads(run(xshd, home, "identity", "--json").stdout)["key"]


def wait_for(predicate, message, timeout=5):
    deadline = time.monotonic() + timeout
    while not predicate():
        assert time.monotonic() < deadline, message
        time.sleep(.05)


def exercise(binaries, root):
    xsh, xshd, xsum = (binaries / name for name in ("xsh", "xshd", "xsum"))
    server, owner, guest = (root / name for name in ("server", "owner", "guest"))
    with listeners(True) as (port, sockets):
        for home in (server, owner, guest):
            config(home, port)
        for name, home in (("owner", owner), ("guest", guest)):
            run(xshd, home, "peers", "add", "apollo", identity(xshd, server),
                "--address", f"127.0.0.1:{port}")
            run(xshd, server, "peers", "add", name, identity(xshd, home), "--role", name)

        fixture = root / "fixture.py"
        fixture.write_text(
            "import json, os, sys, time\n"
            "if sys.argv[1] == 'wait':\n"
            "    print(os.getpid(), flush=True)\n"
            "    time.sleep(60)\n"
            "else:\n"
            "    with open('sample-invocations', 'a') as marker:\n"
            "        marker.write('sample\\n')\n"
            "    print(json.dumps([os.getenv('XSH_PEER'), os.getenv('XSH_PEER_ROLE'),\n"
            "        os.getenv('XSH_TEST_SENTINEL'), sys.argv[1], sys.stdin.read(),\n"
            "        [list(os.fsencode(arg)) for arg in sys.argv[2:]]]))\n"
        )
        cfg = server / ".config/xcalibur/xsh.toml"
        with cfg.open("a") as out:
            for name, exec_args in {
                "xsum": [str(xsum), "__peer"],
                "sample": [sys.executable, str(fixture), "literal ; argument"],
                "wait": [sys.executable, str(fixture), "wait"],
                "fail": ["/bin/false"],
            }.items():
                out.write(f"\n[services.{name}]\nexec = {json.dumps(exec_args)}\n")
                if name == "sample":
                    out.write('args = [[], ["--format", "two words"], [[255, 32, 128]]]\n')

        left, right = owner / "tree", server / "tree"
        left.mkdir()
        right.mkdir()
        payload = bytes(range(256)) * 4096
        for tree in (left, right):
            (tree / "file with spaces").write_bytes(payload)
        marker = root / "ssh-attempted"
        false_ssh = root / "false-ssh"
        false_ssh.write_text("#!/bin/sh\nprintf '%s\\n' attempted >> \"$XSH_TEST_SSH_MARKER\"\nexit 55\n")
        false_ssh.chmod(0o755)

        def diff(home):
            env = environment(xsh, home)
            env["XDG_RUNTIME_DIR"] = str(root / "runtime")
            env["RAYON_NUM_THREADS"] = "2"
            env.pop("XCAL_XSUM_REMOTE_BIN", None)
            env.update(XCAL_SSH=str(false_ssh), XSH_TEST_SSH_MARKER=str(marker),
                       XS_XSH_BIN=str(xsh), XCAL_HOSTS=str(owner / "hosts.toml"))
            return subprocess.run(
                [xsum, "diff", "tree", "apollo:tree"], cwd=home, env=env,
                capture_output=True, timeout=15,
            )

        def stats():
            return json.loads(run(xsh, server, "status", "--json").stdout)

        with daemon(xshd, server, sockets, prefix=("env", "XSH_TEST_SENTINEL=private")):
            (owner / "hosts.toml").write_text('[[host]]\nname = "apollo"\nssh = "apollo"\n')
            equal = diff(owner)
            assert equal.returncode == 0, equal
            (right / "file with spaces").write_bytes(payload[:-1] + b"X")
            different = diff(owner)
            assert different.returncode == 1 and b'CHANGED "file with spaces"' in different.stdout, different
            outbound = stats()["bytes_out"]
            assert 0 < outbound < len(payload), outbound

            (guest / "tree").mkdir()
            (guest / "tree/file with spaces").write_bytes(payload)
            denied = diff(guest)
            assert denied.returncode != 0 and b"requires the owner role" in denied.stderr, denied
            assert not marker.exists(), "xsum attempted to use SSH"

            cfg.write_text(cfg.read_text().replace("[services.xsum]", "[services.xsum_unused]"))
            run(xsh, server, "reload")
            hosts_file = owner / "hosts.toml"
            host_config = hosts_file.read_text()
            hosts_file.write_text(host_config + 'transport = "xsh"\n')
            unregistered = diff(owner)
            assert unregistered.returncode != 0 and b"unknown service" in unregistered.stderr, unregistered
            assert not marker.exists(), "transport = xsh fell back to SSH"
            hosts_file.write_text(host_config)
            fallback = diff(owner)
            assert fallback.returncode != 0 and marker.read_text() == "attempted\n", fallback

            def sample(*args):
                return subprocess.run([xsh, "__stdio", "apollo", "sample", *args],
                                      cwd=owner, env=environment(xsh, owner),
                                      input=b"client data", capture_output=True, timeout=10)

            for argv in ((), (b"--format", b"two words"), (b"\xff \x80",)):
                result = sample("--", *argv) if argv else sample()
                assert result.returncode == 0 and result.stdout.startswith(b"\0"), result
                expected = ["owner", "owner", None, "literal ; argument", "client data",
                            [list(arg) for arg in argv]]
                assert json.loads(result.stdout[1:]) == expected, result
            for argv in (("--format",), ("two words", "--format"), ("--format", "json"),
                         ("--format", "two words", "extra"), (b"\xff \x81",)):
                result = sample("--", *argv)
                assert result.returncode != 0 and b"arguments are not declared" in result.stderr, result
                assert not result.stdout, result
            assert (server / "sample-invocations").read_text().splitlines() == ["sample"] * 3

            rejected = run(xsh, owner, "__stdio", "apollo", "xs", "--", "extra", ok=False)
            assert b"unexpected stdio arguments for built-in service" in rejected.stderr, rejected
            rejected = run(xsh, owner, "__stdio", "apollo", "wait", "--", "extra", ok=False)
            assert b"arguments are not declared" in rejected.stderr, rejected

            valid_config = cfg.read_text()
            cfg.write_text(valid_config.replace("[[255, 32, 128]]", "[[0]]"))
            rejected = run(xsh, server, "reload", ok=False)
            assert b"without NUL bytes" in rejected.stderr, rejected
            cfg.write_text(valid_config)
            run(xsh, server, "reload")

            failed = subprocess.run([xsh, "__stdio", "apollo", "fail"], cwd=owner,
                                    env=environment(xsh, owner), input=b"",
                                    capture_output=True, timeout=10)
            assert failed.returncode != 0 and b"reset" in failed.stderr, failed
            with subprocess.Popen([xsh, "__stdio", "apollo", "wait"], cwd=owner,
                                  env=environment(xsh, owner), stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as waiting:
                try:
                    line = b""
                    deadline = time.monotonic() + 8
                    while not line.endswith(b"\n") and time.monotonic() < deadline:
                        if select.select([waiting.stdout], [], [], .10)[0]:
                            chunk = os.read(waiting.stdout.fileno(), 256)
                            assert chunk, waiting.poll()
                            line += chunk
                    assert line.endswith(b"\n"), "service never started"
                    pid = int(line.removeprefix(b"\0"))
                    assert stats()["services"].get("wait") == 1
                    run(xshd, server, "peers", "remove", "owner")
                    assert waiting.wait(timeout=5) != 0
                    wait_for(lambda: not Path(f"/proc/{pid}").exists(), "service survived peer revocation")
                finally:
                    if waiting.poll() is None:
                        waiting.kill()
                        waiting.wait()

    print("Verified xsum without SSH, transport policy, owner-only stdio, declared text and byte arguments, environment, exit failure, and revocation")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xsh-stdio-") as scratch:
        exercise(args.binaries, Path(scratch))
