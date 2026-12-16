#!/usr/bin/env python3
"""Provision an isolated two-container SSH rig and run requested test modules."""
import os
import pathlib
import subprocess
import tempfile
import uuid
import sys

REPO = pathlib.Path(__file__).resolve().parents[2]
IMAGE = "xsync-p0-rig"


def docker(*args, **kwargs):
    return subprocess.run(["docker", *map(str, args)], check=True, **kwargs)


def main():
    hybrid = os.environ.get("XSYNC_RIG_HYBRID_SSH") == "1"
    key_type = "mldsa44-ed25519" if hybrid else "ed25519"
    artifact = os.environ.get("XSYNC_RIG_BINARY")
    if artifact:
        artifact = pathlib.Path(artifact).resolve(strict=True)
        if not artifact.is_file():
            raise ValueError("XSYNC_RIG_BINARY must name a local Linux executable")
    image = IMAGE + "-hybrid" if hybrid else IMAGE
    build_args = ["--build-arg", "DEBIAN_RELEASE=trixie"] if hybrid else []
    docker("build", *build_args, "-t", image, "-f", REPO / "tests/rig/Dockerfile", REPO)
    tag = "xsync-rig-" + uuid.uuid4().hex[:10]
    network, client, server = tag + "-net", tag + "-client", tag + "-server"
    created, have_network = [], False
    with tempfile.TemporaryDirectory(prefix="xsync-ssh-keys-") as tmp:
        keys = pathlib.Path(tmp)
        key = keys / "id test"
        subprocess.run(["ssh-keygen", "-q", "-t", key_type, "-N", "", "-f", str(key)], check=True)
        try:
            docker("network", "create", "--internal", network, capture_output=True)
            have_network = True
            for name, alias in ((server, "server"), (client, "client")):
                # Deliberately test the byte-path contract on a filesystem
                # that allows every POSIX filename, regardless of the
                # host's container backing filesystem or Unicode policy.
                docker("run", "-d", "--name", name, "--network", network,
                       "--network-alias", alias, "--tmpfs", "/rig:mode=1777,exec",
                       "-v", str(keys) + ":/keys:ro",
                       "-v", str(REPO / "tests") + ":/work/tests:ro", image, capture_output=True)
                created.append(name)
                if artifact:
                    docker("cp", artifact, name + ":/usr/local/bin/xs")
                    docker("exec", name, "chmod", "755", "/usr/local/bin/xs")
                docker("exec", name, "mkdir", "-p", "/rig")
            docker("cp", str(key) + ".pub", server + ":/root/.ssh/authorized_keys")
            docker("exec", server, "chown", "root:root", "/root/.ssh/authorized_keys")
            docker("exec", server, "chmod", "700", "/root/.ssh")
            docker("exec", server, "chmod", "600", "/root/.ssh/authorized_keys")
            sshd_args = []
            if hybrid:
                host_key = f"/etc/ssh/ssh_host_{key_type}_key"
                docker("exec", server, "ssh-keygen", "-q", "-t", key_type, "-N", "", "-f", host_key)
                sshd_args = ["-h", host_key, "-o", f"HostKeyAlgorithms=ssh-{key_type}",
                             "-o", f"PubkeyAcceptedAlgorithms=ssh-{key_type}"]
            docker("exec", "-d", server, "/usr/sbin/sshd", "-D", "-E", "/rig/sshd.log", *sshd_args)
            modules = sys.argv[1:] or ["ssh_test.py"]
            for module in modules:
                print("Running " + module + " over real SSH", flush=True)
                filename, _, method = module.partition(':')
                docker("exec", "-e", "XSYNC_RIG_HOST=server", "-e", "XSYNC_TEST_BINARY=/usr/local/bin/xs",
                       "-e", f"XSYNC_RIG_SSH_KEY_TYPE={key_type}",
                       client, "python3", "/work/tests/" + filename, "-v", *([method] if method else []))
        except Exception:
            if server in created:
                subprocess.run(["docker", "exec", server, "cat", "/rig/sshd.log"])
            raise
        finally:
            for name in reversed(created):
                subprocess.run(["docker", "rm", "-f", name], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            if have_network:
                subprocess.run(["docker", "network", "rm", network], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


if __name__ == "__main__":
    main()
