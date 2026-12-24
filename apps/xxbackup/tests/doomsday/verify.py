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


def suffix(identity):
    return ".age" if identity else ""


def age_tool():
    tool = shutil.which("age") or shutil.which("rage")
    if tool is None:
        raise RuntimeError("age or rage is required")
    return tool


def decode(path, identity=None):
    name = path.name
    if name.endswith(".age"):
        assert identity
        data = run(
            age_tool(), "-d", "-i", identity, path, stdout=subprocess.PIPE
        ).stdout
        name = name.removesuffix(".age")
    else:
        data = path.read_bytes()
    if name.endswith(".zst"):
        data = run("zstd", "-dc", input=data, stdout=subprocess.PIPE).stdout
    return data


def commit(repo, identity):
    (snapshot,) = list((repo / "snapshots").iterdir())
    metadata = json.loads(
        decode(snapshot / ("snapshot.json" + suffix(identity)), identity)
    )
    assert metadata["snapshot_id"] == snapshot.name
    return snapshot, metadata


def verify_attachments(snapshot, metadata, identity):
    paths = {
        "manifest": "manifest.jsonl.zst",
        "parts": "parts.b3",
        "files": "files.b3",
        "restore_kit": "restore-kit.tar",
    }
    for key, filename in paths.items():
        if key != "parts":
            filename += suffix(identity)
        if digest(snapshot / filename) != metadata["hashes"][key]:
            raise ValueError(f"{filename} digest disagrees with the commit")


def recover(repo, scratch, identity):
    snapshot, metadata = commit(repo, identity)
    verify_attachments(snapshot, metadata, identity)
    recipe = (repo / "RECOVERY.md").read_text()
    blocks = re.findall(r"^```sh\n(.*?)^```", recipe, re.MULTILINE | re.DOTALL)
    # Unsigned fixture. Use the actual shell blocks, with the documented
    # manual substitutions for repository and snapshot.
    assert len(blocks) == 10, "review recovery recipe block selection"
    selected = [blocks[k] for k in (0, 2 if identity else 1, 3, 5, 6, 7, 8)]
    if identity:
        selected[1] = selected[1].replace(
            'identity="$work/repo.key"', 'identity="$XXB_IDENTITY"'
        )
        selected[1] = selected[1].replace(
            "open_object() { age -d", 'open_object() { "$XXB_AGE" -d'
        )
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
            XXB_IDENTITY=str(identity or ""),
            XXB_AGE=age_tool() if identity else "",
        ),
    )
    return Path(capture.read_text().rstrip("\n"))


def compare(tree, repo, identity):
    snapshot, _ = commit(repo, identity)
    manifest = decode(
        snapshot / ("manifest.jsonl.zst" + suffix(identity)), identity
    ).splitlines()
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


def part_paths(repo, info, identity):
    config = json.loads((repo / "config.json").read_text())
    part = info["id"]
    folder = repo / "parts" / part[:2]
    layer = (".zst" if config["compression"] != "off" else "") + suffix(identity)
    return folder / f"{part}.tar{layer}", folder / f"{part}.idx{layer}"


def verify_parts(repo, identity):
    _, metadata = commit(repo, identity)
    for info in metadata["parts"]:
        path, index = part_paths(repo, info, identity)
        assert path.stat().st_size == info["size"]
        assert index.stat().st_size == info["idx_size"]
        assert digest(path) == info["id"]
        assert digest(index) == info["idx_b3"]
        with tarfile.open(fileobj=io.BytesIO(decode(path, identity))) as archive:
            assert archive.extractfile(".xxb/part.json").read() == decode(
                index, identity
            )


def unpack(repo, scratch):
    """Restore a standalone snapshot with tar and nothing else."""
    _, metadata = commit(repo, None)
    target = scratch / "unpacked"
    target.mkdir(mode=0o700)
    for info in metadata["parts"]:
        path, _ = part_paths(repo, info, None)
        options = ["--xattrs"] if sys.platform.startswith("linux") else []
        run("tar", "-xpf", str(path), *options, "-C", str(target))
        (target / ".xxb/part.json").unlink()
        (target / ".xxb").rmdir()
    return target


def check_mutations(repo, scratch, identity):
    snapshot, metadata = commit(repo, identity)
    damaged = scratch / "damaged"
    shutil.copytree(repo, damaged)
    bad_snap = damaged / "snapshots" / snapshot.name
    extension = suffix(identity)
    for name in (
        "parts.b3",
        "files.b3" + extension,
        "manifest.jsonl.zst" + extension,
        "restore-kit.tar" + extension,
    ):
        path = bad_snap / name
        original = path.read_bytes()
        path.write_bytes(original + b"broken")
        try:
            verify_attachments(bad_snap, metadata, identity)
        except ValueError:
            pass
        else:
            raise AssertionError(f"mutation escaped attachment checks: {name}")
        path.write_bytes(original)
    if not identity:
        check_kit_mutations(bad_snap, metadata)
    # Damage a part while keeping its checksum list and metadata untouched.
    path, _ = part_paths(damaged, metadata["parts"][0], identity)
    with path.open("ab") as stream:
        stream.write(b"broken")
    try:
        recover(damaged, scratch, identity)
    except subprocess.CalledProcessError:
        pass
    else:
        raise AssertionError("mutation escaped stored-part verification")


def paper_key(page, scratch):
    """Type the key and its checksum from the printed recovery kit."""
    text = page.read_text()
    key = re.search(r'<pre id="key">([A-Z0-9-]+)</pre>', text)[1]
    checksum = re.search(r'<code id="sum">([0-9a-f]{16})</code>', text)[1]
    path = scratch / "repository.key"
    path.touch(mode=0o600)
    path.write_text(key + "\n")
    if not digest(path).startswith(checksum):
        raise AssertionError("the checksum of the paper key is wrong")
    return path


def check_kit_mutations(snapshot, metadata):
    kit = snapshot / "restore-kit.tar"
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
            verify_attachments(snapshot, metadata, None)
        except ValueError:
            pass
        else:
            raise AssertionError(f"mutation escaped kit verification: {changed.name}")
    kit.write_bytes(original)


if __name__ == "__main__":
    repository = Path(sys.argv[1]).resolve(strict=True)
    identity_file = (
        Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) > 2 else None
    )
    with tempfile.TemporaryDirectory(prefix="xxbackup-doomsday-") as tmp:
        scratch = Path(tmp)
        if identity_file:
            identity_file = paper_key(identity_file, scratch)
        verify_parts(repository, identity_file)
        compare(recover(repository, scratch, identity_file), repository, identity_file)
        if not identity_file and commit(repository, None)[1]["standalone"]:
            compare(unpack(repository, scratch), repository, None)
        check_mutations(repository, scratch, identity_file)
    print("Stock-tool recovery, metadata and mutation checks passed.")
