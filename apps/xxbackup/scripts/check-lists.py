#!/usr/bin/env python3
"""Compare the two lists of libraries that each program has (SEC-9): the one that cargo-auditable put in the
program, and the SBOM beside the packages.

    scripts/check-lists.py PACKAGES

It needs objcopy and dpkg-deb. The SBOM may name more: it has what a library can bring, also when nothing
of it was built.
"""
import json
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

packages = Path(sys.argv[1])
bad = 0
with tempfile.TemporaryDirectory() as work:
    for package in packages.glob("*.deb"):
        subprocess.run(["dpkg-deb", "-x", package, work], check=True)
    for program in ["xxbackup", "xxbackupd", "xxbackup-desktop", "xxbackup-tray"]:
        section = Path(work, "section")
        subprocess.run(
            ["objcopy", "--dump-section", f".dep-v0={section}", f"{work}/usr/bin/{program}", "/dev/null"], check=True
        )
        inside = json.loads(zlib.decompress(section.read_bytes()))["packages"]
        inside = {(p["name"], p["version"]) for p in inside if p.get("kind", "runtime") == "runtime"}
        [sbom] = packages.glob(f"{program}-[0-9]*.cdx.json")
        text = sbom.read_text()
        bom = json.loads(text)
        listed = {(c["name"], c["version"]) for c in bom["components"] + [bom["metadata"]["component"]]}
        missing = sorted(inside - listed)
        local = "/home/" in text or "/tmp/" in text
        print(f"{program}: {len(inside)} in the program, {len(listed)} in {sbom.name}")
        if missing or local or len(inside) < 20:
            print(f"  missing from the SBOM: {missing}, paths of this computer: {local}", file=sys.stderr)
            bad = 1
sys.exit(bad)
