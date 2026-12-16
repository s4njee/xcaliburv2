#!/usr/bin/env python3
"""Exercise a remote xq queue through the paired daemon's Unix socket proxy."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import select
import socket
import subprocess
import tempfile
import time

from phase1 import config, daemon, environment, listeners, run


def wait_for(predicate, failure, timeout=8):
    deadline = time.monotonic() + timeout
    while not predicate():
        assert time.monotonic() < deadline, failure
        time.sleep(.05)


def stop(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()


def identity(xshd, home):
    return json.loads(run(xshd, home, "identity", "--json").stdout)["key"]


def process_state(pid):
    try:
        status = Path(f"/proc/{pid}/status").read_text()
    except FileNotFoundError:
        return None
    return next(line.split()[1] for line in status.splitlines() if line.startswith("State:"))


def exercise(binaries, root):
    xsh, xshd, xq = (binaries / name for name in ("xsh", "xshd", "xq"))
    worker, owner, denied, guest = (root / name for name in ("worker", "owner", "denied", "guest"))
    queue = worker / "queue"
    marker = root / "ssh-used"
    ssh = root / "ssh"
    ssh.write_text('#!/bin/sh\ntouch "$TEST_SSH_MARKER"\nexit 53\n')
    ssh.chmod(0o755)
    hosts = root / "hosts.toml"
    hosts.write_text('[[host]]\nname = "apollo"\nssh = "apollo"\ntransport = "xsh"\n')
    worker_log = root / "queue.log"

    with ExitStack() as cleanup:
        port, sockets = cleanup.enter_context(listeners(True))
        config(worker, port)
        worker_key = identity(xshd, worker)
        for home in (owner, denied, guest):
            config(home, 0)
            run(xshd, home, "peers", "add", "apollo", worker_key, "--address", f"127.0.0.1:{port}")
        cfg = worker / ".config/xcalibur/xsh.toml"
        with cfg.open("a") as output:
            output.write(f"\n[xq]\nsocket = {json.dumps(str(queue / 'xq.sock'))}\n")
            for home, role, grant in ((owner, "owner", True), (denied, "owner", False),
                                      (guest, "guest", True)):
                output.write(f'\n[peers.{home.name}]\nkey = "{identity(xshd, home)}"\nrole = "{role}"\n')
                if grant:
                    output.write('grants = ["login"]\n')
        cleanup.enter_context(daemon(xshd, worker, sockets))

        worker_env = environment(xsh, worker)
        worker_env.update(XCAL_XQ_DIR=str(queue), TEST_QUEUE_SIDE="remote")
        log = cleanup.enter_context(worker_log.open("wb"))
        xqd = subprocess.Popen([xq, "daemon"], cwd=worker, env=worker_env, stdin=subprocess.DEVNULL,
                               stdout=log, stderr=log)
        cleanup.callback(stop, xqd)
        wait_for(lambda: (queue / "xq.sock").exists(), "remote queue never started")

        def env(home):
            result = environment(xsh, home)
            result.update(XCAL_HOSTS=str(hosts), XCAL_SSH=str(ssh), XCAL_XQ_DIR=str(home / "queue"),
                          TEST_SSH_MARKER=str(marker), TEST_QUEUE_SIDE="local", TEST_LOCAL_SECRET="private")
            return result

        def cli(*argv, home=owner, check=True):
            ret = subprocess.run([xq, *argv], cwd=root, env=env(home), capture_output=True, timeout=15)
            if check:
                assert ret.returncode == 0, (ret, worker_log.read_text())
            return ret

        def remote(*argv, **options):
            return cli("--queue-host", "apollo", *argv, **options)

        for home in (denied, guest):
            result = remote("list", "--json", home=home, check=False)
            assert result.returncode != 0 and b"owner role and login grant" in result.stderr, result
        assert not marker.exists()

        submitted = cli("--on", "apollo", "-e", "EXPLICIT=forwarded", "/bin/sh", "-c",
                        'printf "%s,%s,%s\\n" "$TEST_QUEUE_SIDE" "$EXPLICIT" "${TEST_LOCAL_SECRET:-absent}"')
        job = submitted.stdout.strip().decode()
        remote("wait", job)
        assert remote("log", job).stdout == b"remote,forwarded,absent\n"
        assert not (owner / "queue" / "xq.db").exists()
        assert (queue / "xq.db").is_file()

        follow = remote("add", "-f", "/bin/sh", "-c", "printf '\\377'; sleep .2; exit 7", check=False)
        assert follow.returncode == 7 and follow.stdout == b"\xff", follow

        job = remote("add", "/bin/sh", "-c", 'sleep 30 & printf "%s\\n" "$!"; wait').stdout.strip().decode()

        def show():
            return json.loads(remote("show", job, "--json").stdout)

        def log_child():
            output = remote("log", job).stdout.strip()
            return int(output) if output else None

        wait_for(log_child, "job did not launch its child")
        pid = log_child()
        assert isinstance(pid, int)

        remote("pause", job)
        wait_for(lambda: process_state(pid) == "T", "pause did not reach the remote process group")
        assert show()["state"] == "paused"
        remote("resume", job)
        wait_for(lambda: process_state(pid) in {"R", "S"}, "resume did not reach the remote process group")
        remote("kill", job)
        wait_for(lambda: show()["state"] == "killed" and process_state(pid) in {None, "Z"},
                 "kill did not reach the remote process group")

        with subprocess.Popen([xq, "--queue-host", "apollo", "events", "--json"], cwd=root,
                              env=env(owner), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, bufsize=0) as events:
            try:
                def subscribed():
                    status = json.loads(run(xsh, worker, "status", "--json").stdout)
                    return status["services"].get("xq") == 1

                wait_for(subscribed, "event subscription missing from xsh status")
                event_job = remote("add", "/bin/true").stdout.strip().decode()
                assert select.select([events.stdout], [], [], 5)[0], "remote event was not forwarded"
                assert json.loads(events.stdout.readline())["id"] == int(event_job)
                valid = cfg.read_text()
                cfg.write_text(valid.replace('grants = ["login"]', 'grants = []', 1))
                run(xsh, worker, "reload")
                events.wait(timeout=5)
                refused = remote("list", "--json", check=False)
                assert refused.returncode != 0 and b"owner role and login grant" in refused.stderr, refused
                cfg.write_text(valid)
                run(xsh, worker, "reload")
                remote("show", event_job, "--json")
            finally:
                stop(events)
        assert not marker.exists(), "xq tried to reach the peer through SSH"

    print("Verified the xq ledger, job output, exit status, process-group controls and events over authenticated xsh")


def exercise_selectors(binaries, root):
    xsh, xshd, xq = (binaries / name for name in ("xsh", "xshd", "xq"))
    owner = root / "coordinator"
    config(owner, 0)
    key = identity(xshd, owner)
    hosts = root / "hosts.toml"
    marker = root / "ssh-used"
    ssh = root / "ssh"
    ssh.write_text('#!/bin/sh\ntouch "$TEST_SSH_MARKER"\nexit 53\n')
    ssh.chmod(0o755)

    with ExitStack() as cleanup:
        def start_queue(home, name):
            queue = home / "queue"
            env = environment(xsh, home)
            env.update(XCAL_XQ_DIR=str(queue), XCAL_HOSTS=str(hosts), TEST_QUEUE_SIDE=name,
                       XCAL_SSH=str(ssh), TEST_SSH_MARKER=str(marker))
            log = cleanup.enter_context((home / "queue.log").open("ab"))
            process = subprocess.Popen([xq, "daemon"], cwd=home, env=env,
                                       stdin=subprocess.DEVNULL, stdout=log, stderr=log)
            cleanup.callback(stop, process)
            def online():
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as probe:
                    try:
                        probe.connect(str(queue / "xq.sock"))
                    except (FileNotFoundError, ConnectionRefusedError):
                        return False
                    return True
            wait_for(online, "queue socket missing")
            return process, env

        for name in ("apollo", "zeus"):
            home = root / name
            port, sockets = cleanup.enter_context(listeners(True))
            config(home, port)
            run(xshd, owner, "peers", "add", name, identity(xshd, home),
                "--address", f"127.0.0.1:{port}")
            sock = home / "queue/xq.sock"
            with (home / ".config/xcalibur/xsh.toml").open("a") as cfg:
                cfg.write(f'\n[peers.coordinator]\nkey = "{key}"\nrole = "owner"\n'
                          f'grants = ["login"]\n\n[xq]\nsocket = {json.dumps(str(sock))}\n')
            with hosts.open("a") as cfg:
                cfg.write(f'\n[[host]]\nname = "{name}"\nssh = "{name}"\n'
                          'transport = "xsh"\ngroups = ["gpu"]\nslots = 1\n')
            cleanup.enter_context(daemon(xshd, home, sockets))
        for name in ("apollo", "zeus"):
            start_queue(root / name, name)
        local, env = start_queue(owner, "coordinator")

        def cli(*argv):
            output = subprocess.run([xq, *argv], cwd=root, env=env,
                                    capture_output=True, timeout=12)
            assert output.returncode == 0, output
            return output.stdout

        def show(job):
            return json.loads(cli("show", job, "--json"))

        cli("-j", "2")
        command = ["/bin/sh", "-c", 'printf "%s:%s\\n" "$TEST_QUEUE_SIDE" "$$"; exec /bin/sleep 30']
        first = cli("add", "--on", "any", *command).strip().decode()
        second = cli("add", "--on", "@gpu", *command).strip().decode()

        def pid_in_log(job, peer):
            tag = (peer + ":").encode()
            return next((int(line[len(tag):]) for line in cli("log", job).splitlines()
                         if line.startswith(tag)), None)

        wait_for(lambda: pid_in_log(first, "apollo"), "--on any did not start on apollo")
        wait_for(lambda: pid_in_log(second, "zeus"), "the selector did not find the free host")
        assert show(first)["host"] == "apollo" and show(second)["host"] == "zeus"
        pid = pid_in_log(first, "apollo")
        cli("pause", first)
        wait_for(lambda: process_state(pid) == "T", "scheduler pause did not reach the peer")
        cli("resume", first)
        wait_for(lambda: process_state(pid) in {"R", "S"}, "scheduler resume did not reach the peer")
        cli("kill", first, second)
        wait_for(lambda: all(show(job)["state"] == "killed" for job in (first, second)),
                 "scheduler kill did not settle both attempts")
        assert process_state(pid) in {None, "Z"}

        # The durable held attempt can be cancelled even before its submission arrives.
        def request_queue(request):
            handle = subprocess.run([xsh, "__stdio", "apollo", "xq"], cwd=owner, env=env,
                                    input=json.dumps(request).encode() + b"\n", capture_output=True,
                                    check=True, timeout=8)
            assert handle.stdout.startswith(b"\0"), handle
            return json.loads(handle.stdout[1:])

        token = "1" * 32
        assert request_queue({"op": "delegation", "key": token, "action": "cancel"})["jobs"] == []
        assert request_queue({"op": "delegate", "key": token, "job": {
            "group": "default", "shell": False, "argv": [list(b"/bin/true")],
            "cwd": list(str(root).encode()), "env": [], "after": [], "after_any": False,
            "retry_interrupted": False,
        }})["ids"] == []

        attempts = root / "attempt-pids"
        job = cli("add", "--on", "@gpu", "--retry-interrupted", "/bin/sh", "-c",
                  'printf "%s\\n" "$$" >> "$1"; exec /bin/sleep 30', "job", attempts).strip().decode()
        wait_for(lambda: attempts.exists() and attempts.read_text().strip(), "first attempt did not start")
        original = int(attempts.read_text().strip())
        local.kill()
        local.wait()
        restarted, env = start_queue(owner, "coordinator")
        wait_for(lambda: len(attempts.read_text().splitlines()) == 2, "restart did not settle and retry", timeout=15)
        assert process_state(original) in {None, "Z"}, "the retry overlapped its interrupted attempt"
        cli("kill", job)
        wait_for(lambda: show(job)["state"] == "killed", "retry did not stop")
        assert restarted.poll() is None

        attempts = root / "cancelled-attempt-pids"
        job = cli("add", "--on", "@gpu", "--retry-interrupted", "/bin/sh", "-c",
                  'printf "%s\\n" "$$" >> "$1"; exec /bin/sleep 30', "job", attempts).strip().decode()
        wait_for(lambda: attempts.exists() and attempts.read_text().strip(), "attempt did not start")
        original = int(attempts.read_text().strip())
        socket_path = root / show(job)["host"] / "queue/xq.sock"
        offline = socket_path.with_suffix(".offline")
        socket_path.rename(offline)
        try:
            restarted.kill()
            restarted.wait()
            _, env = start_queue(owner, "coordinator")
            cli("kill", job)
        finally:
            offline.rename(socket_path)
        wait_for(lambda: show(job)["state"] == "killed", "kill during recovery was lost")
        assert process_state(original) in {None, "Z"}
        assert attempts.read_text().splitlines() == [str(original)]
        assert not marker.exists()

    print("Verified xsh host selectors, slot routing, process controls, cancellation before submit and during recovery")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xq-xsh-") as directory:
        root = Path(directory)
        exercise(args.binaries, root)
        exercise_selectors(args.binaries, root / "selectors")
