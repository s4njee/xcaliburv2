"""Run the repository's recovery instructions using only stock tools."""

import io
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path


def run(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


def digest(path):
    return (
        run("b3sum", "--no-names", path, stdout=subprocess.PIPE).stdout.decode().strip()
    )


def commit(repo):
    (snapshot,) = list((repo / "snapshots").iterdir())
    metadata = json.loads((snapshot / "snapshot.json").read_text())
    assert metadata["snapshot_id"] == snapshot.name
    return snapshot, metadata


def verify_attachments(snapshot, metadata):
    paths = {
        "manifest": "manifest.jsonl.zst",
        "parts": "parts.b3",
        "files": "files.b3",
        "restore_kit": "restore-kit.tar",
    }
    for key, filename in paths.items():
        if digest(snapshot / filename) != metadata["hashes"][key]:
            raise ValueError(f"{filename} digest disagrees with the commit")


def recover(repo, scratch):
    snapshot, metadata = commit(repo)
    verify_attachments(snapshot, metadata)
    recipe = (repo / "RECOVERY.md").read_text()
    blocks = re.findall(r"^```sh\n(.*?)^```", recipe, re.MULTILINE | re.DOTALL)
    # Plain unsigned fixture. Use the actual shell blocks, with the documented
    # manual substitutions for repository and snapshot.
    assert len(blocks) == 10, "review recovery recipe block selection"
    selected = [blocks[k] for k in (0, 1, 3, 5, 6, 7, 8)]
    selected[0] = selected[0].replace(
        "repo=/absolute/path/to/repository", 'repo="$XXB_REPO"'
    )
    selected[0] = selected[0].replace(
        "id=YYYYMMDDTHHMMSSZ-0123456789abcdef", 'id="$XXB_SNAPSHOT"'
    )
    capture = scratch / "location"
    script = "\n".join(selected) + '\nprintf "%s\\n" "$work/restored" >"$XXB_CAPTURE"\n'
    run(
        "sh",
        "-c",
        script,
        env=dict(
            os.environ,
            TMPDIR=str(scratch),
            XXB_REPO=str(repo),
            XXB_SNAPSHOT=snapshot.name,
            XXB_CAPTURE=str(capture),
        ),
    )
    return Path(capture.read_text().rstrip("\n"))


def compare(tree, repo):
    snapshot, _ = commit(repo)
    manifest = run(
        "zstd", "-dc", snapshot / "manifest.jsonl.zst", stdout=subprocess.PIPE
    ).stdout.splitlines()
    first_entry = json.loads(manifest[1])
    owner = (first_entry["uid"], first_entry["gid"])
    restored = os.fsencode(tree)
    inventory = {
        b"tree": set(),
        b"tree/line\n": set(),
        b"tree/renamed\n": b"contents",
        b"tree/link": b"contents",
        b"tree/line\n/raw-\xff\n\\": b"raw",
        b"tree/chunks": b"12345123",
        b"tree/sparse": bytes(4096) + b"data" + bytes(4092),
        b"tree/sym": b"renamed\n",
    }
    actual = set()
    for root, dirs, files in os.walk(restored):
        actual.update(
            os.path.relpath(os.path.join(root, name), restored) for name in dirs + files
        )
    assert actual == set(inventory), actual
    for name, content in inventory.items():
        path = os.path.join(restored, name)
        metadata = os.lstat(path)
        if os.geteuid() == 0:
            assert (metadata.st_uid, metadata.st_gid) == owner, name
        if name in (b"tree", b"tree/line\n"):
            assert stat.S_IMODE(os.stat(path).st_mode) == 0o750
            assert os.stat(path).st_mtime_ns == 1_700_000_000_123_000_000
        elif name == b"tree/sym":
            assert os.readlink(path) == content
        else:
            with open(path, "rb") as file:
                assert file.read() == content, name
            assert stat.S_IMODE(os.stat(path).st_mode) == 0o600
            assert int(os.stat(path).st_mtime) == 1_700_000_000
            if (
                name == b"tree/sparse"
                and sys.platform.startswith("linux")
                and shutil.which("setfattr")
            ):
                assert os.getxattr(path, b"user.xxbackup") == b"fixture"
    assert (
        os.stat(os.path.join(restored, b"tree/link")).st_ino
        == os.stat(os.path.join(restored, b"tree/renamed\n")).st_ino
    )


def check_mutations(repo, scratch):
    snapshot, metadata = commit(repo)
    damaged = scratch / "damaged"
    shutil.copytree(repo, damaged)
    bad_snap = damaged / "snapshots" / snapshot.name
    for name in ("parts.b3", "files.b3", "manifest.jsonl.zst", "restore-kit.tar"):
        path = bad_snap / name
        original = path.read_bytes()
        path.write_bytes(original + b"broken")
        try:
            verify_attachments(bad_snap, metadata)
        except ValueError:
            pass
        else:
            raise AssertionError(f"mutation escaped attachment checks: {name}")
        path.write_bytes(original)
    kit = bad_snap / "restore-kit.tar"
    original = kit.read_bytes()
    with tarfile.open(fileobj=io.BytesIO(original)) as archive:
        members = [(member, archive.extractfile(member).read()) for member in archive]
    for changed, _ in members:
        with tarfile.open(kit, "w") as archive:
            for item, data in members:
                if item.name == changed.name:
                    data += b"broken"
                item.size = len(data)
                archive.addfile(item, io.BytesIO(data))
        try:
            verify_attachments(bad_snap, metadata)
        except ValueError:
            pass
        else:
            raise AssertionError(f"mutation escaped kit verification: {changed.name}")
    kit.write_bytes(original)
    # Damage a part while keeping its checksum list and metadata untouched.
    part = metadata["parts"][0]["id"]
    path = damaged / "parts" / part[:2] / f"{part}.tar"
    with path.open("ab") as stream:
        stream.write(b"broken")
    try:
        recover(damaged, scratch)
    except subprocess.CalledProcessError:
        pass
    else:
        raise AssertionError("mutation escaped stored-part verification")


if __name__ == "__main__":
    repository = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="xxbackup-doomsday-") as tmp:
        scratch = Path(tmp)
        compare(recover(repository, scratch), repository)
        check_mutations(repository, scratch)
    print("Stock-tool recovery, metadata and mutation checks passed.")
