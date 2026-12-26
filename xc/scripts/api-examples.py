#!/usr/bin/env python3
"""Check that every function in xc-core's supported API is used in an example (API-10).

The examples in the documentation run as tests. This finds the functions and methods that none of
them calls. It reads rustdoc's JSON, whose format changes between Rust versions: the toolchain is
pinned, so only an upgrade of that can break it.

A type needs no example of its own: whoever calls the functions sees the types they take and return.
"""

import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

root = Path(__file__).resolve().parents[2]
# rustdoc writes JSON only when it takes unstable options. The variable for that is set for it alone:
# several crates are built again when it changes.
with tempfile.TemporaryDirectory() as folder:
    rustdoc = Path(folder, "rustdoc")
    rustdoc.write_text('#!/bin/sh\nRUSTC_BOOTSTRAP=1 exec rustdoc "$@"\n')
    rustdoc.chmod(0o755)
    subprocess.run(
        ["cargo", "rustdoc", "--locked", "--quiet", "-p", "xc-core", "--"]
        + ["-Z", "unstable-options", "--output-format", "json"],
        cwd=root,
        env={**os.environ, "RUSTDOC": str(rustdoc), "RUSTDOCFLAGS": ""},
        check=True,
    )
metadata = subprocess.run(
    ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
    cwd=root,
    stdout=subprocess.PIPE,
    check=True,
)
target = Path(json.loads(metadata.stdout)["target_directory"])
if triple := os.environ.get("CARGO_BUILD_TARGET"):
    target /= triple
api = json.loads((target / "doc" / "xc_core.json").read_text())
index = api["index"]

functions = {}  # the full name of each, and its own name
examples = []
seen = set()


def visit(item_id, path):
    """Follow what the documentation shows from here on."""
    item = index.get(str(item_id))
    if item is None or item["crate_id"] != 0 or "hidden" in json.dumps(item["attrs"]):
        return
    [(kind, inner)] = item["inner"].items()
    if kind == "use":
        if inner["id"] is not None:
            visit(inner["id"], path)
        return
    if item_id in seen:
        return
    seen.add(item_id)
    # A fence without a word, or with one that only says how to run it, is Rust.
    examples.extend(
        re.findall(r"^```(?:no_run|should_panic)?\n(.*?)^```", item["docs"] or "", re.S | re.M)
    )
    if item["name"]:
        path = [*path, item["name"]]
    if kind == "function":
        functions["::".join(path)] = item["name"]
    elif kind in ("module", "trait"):
        for child in inner["items"]:
            visit(child, path)
    elif kind in ("struct", "enum"):
        for implementation in inner["impls"]:
            implementation = index.get(str(implementation))
            if implementation and implementation["inner"]["impl"]["trait"] is None:
                for child in implementation["inner"]["impl"]["items"]:
                    visit(child, path)


visit(api["root"], [])
used = set(re.findall(r"\w+", "\n".join(examples)))
missing = sorted(name for name, own in functions.items() if own not in used)
if not functions or not examples:
    sys.exit("api-examples.py: found no functions or no examples. Did rustdoc's JSON change?")
if missing:
    print("These functions are in no example. Add one to their documentation, or to their type's:")
    print("\n".join(f"  {name}" for name in missing))
    print("What only the xc and xct commands use is marked #[doc(hidden)] instead.")
    sys.exit(1)
print(f"{len(examples)} examples use all {len(functions)} functions.")
