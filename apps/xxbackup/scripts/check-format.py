# /// script
# requires-python = ">=3.11"
# dependencies = ["jsonschema>=4.19.2", "referencing>=0.35"]
# ///
"""Validate the v1 examples offline. Optionally materialize §10 in a new directory.

Run with uv run scripts/check-format.py [NEW_DIRECTORY] and stock b3sum, zstd, tar.
This fixture decodes the fixed hex vector in the spec.
"""

import argparse
import io
import json
import re
import subprocess
import tarfile
from pathlib import Path
from tempfile import TemporaryDirectory

from jsonschema import Draft202012Validator
from referencing import Registry, Resource

DOCS = Path(__file__).resolve().parents[1] / "docs"


def schemas():
    registry = Registry()
    definitions = {}
    for path in (DOCS / "schema").glob("*.schema.json"):
        schema = json.loads(path.read_text())
        Draft202012Validator.check_schema(schema)
        registry = registry.with_resource(schema["$id"], Resource.from_contents(schema))
        definitions[path.name.split(".")[0]] = schema
    return {
        k: Draft202012Validator(v, registry=registry) for k, v in definitions.items()
    }


def b3(data):
    return subprocess.check_output(["b3sum", "--no-names"], input=data).decode().strip()


def kit(part, name):
    files = {
        "restore.sh": (DOCS / "example/restore.sh").read_bytes(),
        "parts.txt": (name + "\n").encode(),
        f"members/{part}.lst0": b"hello.txt\0",
        **{
            f"{k}.lst0": b"" for k in ("copies", "chunked", "links", "fixups", "verify")
        },
    }
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for path, content in files.items():
            item = tarfile.TarInfo(path)
            item.size = len(content)
            tar.addfile(item, io.BytesIO(content))
    return out.getvalue()


def example(root):
    check = schemas()
    spec = (DOCS / "format.md").read_text()
    config, index = re.findall(r"^```json\n(.*?)^```", spec, re.MULTILINE | re.DOTALL)
    config = json.loads(config)
    check["config"].validate(config)
    manifest = spec.split("```jsonl\n")[1].split("```")[0].encode()
    header, entry = map(json.loads, manifest.splitlines())
    for row in (header, entry):
        check["manifest"].validate(row)
    check["manifest"].validate(dict(entry, path={"b64": "Yf8="}))
    check["manifest"].validate(dict(entry, loc={"chunks": [entry["b3"]]}))
    part = bytearray(5120)
    for offset, data in re.findall(r"^([0-9a-f]{4}): (.*)$", spec, re.MULTILINE):
        start = int(offset, 16)
        part[start : start + 16] = bytes.fromhex(data)
    pid = b3(part)
    assert pid == entry["loc"]["part"] and len(part) == 5120
    idx = index.encode()
    check["part"].validate(json.loads(idx))
    (row,) = json.loads(idx)["members"]
    with tarfile.open(fileobj=io.BytesIO(part)) as tar:
        member, trailer = tar.getmembers()
        assert member.name == row["member"] == entry["path"] == entry["loc"]["member"]
        assert member.offset_data == row["data_offset"] == row["header_offset"] + 512
        assert member.size == row["length"] == entry["size"]
        assert tar.extractfile(member).read() == b"abc"
        assert (
            tar.extractfile(trailer).read() == idx and trailer.name == ".xxb/part.json"
        )
        assert (
            b3(b"abc")
            == entry["b3"]
            == row["b3"]
            == row["id"]
            == member.pax_headers["XXBACKUP.b3"]
        )
        assert b3(idx) == trailer.pax_headers["XXBACKUP.b3"]
    rel = f"parts/{pid[:2]}/{pid}.tar"
    contents = {
        "manifest": subprocess.check_output(["zstd", "-q", "-c"], input=manifest),
        "files": f"{entry['b3']}  hello.txt\n".encode(),
        "parts": f"{pid}  {rel}\n".encode(),
        "restore_kit": kit(pid, rel),
    }
    assert all(contents[k].decode() in spec for k in ("files", "parts"))
    common = {"format": 1, "repo_id": config["repo_id"], "time": config["created"]}
    snapshot = dict(
        **common,
        snapshot_id=header["snapshot_id"],
        parts=[{"id": pid, "size": len(part), "idx_b3": b3(idx), "idx_size": len(idx)}],
    )
    commit = dict(
        **snapshot,
        host="example",
        user="demo",
        program="example 1",
        tags=[],
        paths=["hello.txt"],
        description="",
        signed=False,
        parent=None,
        standalone=True,
        stats={"entries": 1, "files": 1, "bytes": 3},
        hashes={k: b3(v) for k, v in contents.items()},
    )
    check["snapshot"].validate(commit)
    check["checkpoint"].validate(dict(**snapshot, sequence=1, entries=[entry]))
    check["lock"].validate(
        dict(
            **common,
            lock_id="1" * 32,
            lease_id="2" * 32,
            pid=1,
            host="example",
            mode="shared",
            state="held",
        )
    )
    check["pending-deletes"].validate(
        dict(
            **common,
            prune_id="3" * 32,
            delete_after="2026-12-20T00:00:00Z",
            objects=[{"path": rel, "b3": pid}],
        )
    )
    for name, bad in [
        ("config", dict(config, encryption="age")),
        ("manifest", dict(entry, path="../escape")),
        ("manifest", dict(entry, loc={"chunks": []})),
        ("manifest", dict(entry, type="symlink")),
        ("snapshot", dict(commit, format=2)),
        ("part", {"format": 1, "members": [dict(row, length=-1)]}),
    ]:
        assert not check[name].is_valid(bad), (name, bad)
    root.mkdir()
    recovery = (DOCS / "RECOVERY.md").read_text()
    for key in ("repo_id", "compression", "encryption"):
        recovery = recovery.replace("{{" + key + "}}", config[key])
    (root / "XXBACKUP-FORMAT.md").write_text(spec)
    (root / "RECOVERY.md").write_text(recovery)
    (root / "config.json").write_text(json.dumps(config) + "\n")
    (root / rel).parent.mkdir(parents=True)
    (root / rel).write_bytes(part)
    (root / rel).with_suffix(".idx").write_bytes(idx)
    snap = root / "snapshots" / header["snapshot_id"]
    snap.mkdir(parents=True)
    for key, filename in (
        ("manifest", "manifest.jsonl.zst"),
        ("files", "files.b3"),
        ("parts", "parts.b3"),
        ("restore_kit", "restore-kit.tar"),
    ):
        (snap / filename).write_bytes(contents[key])
    (snap / "snapshot.json").write_text(json.dumps(commit, indent=2) + "\n")
    subprocess.run(
        ["b3sum", "--check", snap.resolve() / "parts.b3"], cwd=root, check=True
    )
    return snap


def check_restore(root, snap, scratch):
    kit_dir = scratch / "kit"
    kit_dir.mkdir()
    subprocess.run(["tar", "-xf", snap / "restore-kit.tar", "-C", kit_dir], check=True)
    for i, args in enumerate(([], ["--repo", str(root)])):
        target = scratch / f"restore-{i}"
        subprocess.run(
            ["sh", kit_dir / "restore.sh", *args, target], cwd=root, check=True
        )
        assert list(target.iterdir()) == [target / "hello.txt"]
        assert (target / "hello.txt").read_bytes() == b"abc"
        subprocess.run(["b3sum", "--check", snap / "files.b3"], cwd=target, check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", nargs="?", type=Path)
    args = parser.parse_args()
    with TemporaryDirectory() as tmp:
        root = (args.directory or Path(tmp) / "example").absolute()
        snap = example(root)
        check_restore(root, snap, Path(tmp))
    print("Validated v1 schemas, worked examples, part bytes and example restores.")
