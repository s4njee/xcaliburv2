#!/usr/bin/env python3
"""Write the licences of everything built into xxplorer to one file, to go beside the program.

  scripts/third-party-notices.py OUTPUT --target TRIPLE

It follows the normal dependencies of the `xxplorer` package for that target (not what only builds
or tests it) and takes the licence files from each one's source. Give --target more than once for a
universal Mac app. libarchive, which is built into the Mac and Windows apps, comes from
scripts/fetch-libarchive.sh.
"""

import argparse
import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[2]
NAMES = re.compile(r"(licen[cs]e|copying|copyright|notice|unlicense|ofl)([-_. ].*)?$", re.I)
# Source code that happens to have such a name.
CODE = {".rs", ".py", ".c", ".h", ".toml", ".js", ".json", ".sh"}


def packages(target, app):
    """The packages in the program for `target`, by id."""
    command = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target]
    data = json.loads(subprocess.run(command, cwd=ROOT, check=True, capture_output=True).stdout)
    known = {p["id"]: p for p in data["packages"]}
    nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
    waiting = [i for i in data["workspace_members"] if known[i]["name"] == app]
    if len(waiting) != 1:
        sys.exit(f"Expected one workspace package named {app}.")
    found = {}
    while waiting:
        one = waiting.pop()
        if one in found:
            continue
        found[one] = known[one]
        waiting += [d["pkg"] for d in nodes[one]["deps"]
                    if any(kind["kind"] is None for kind in d["dep_kinds"])]
    return found


def texts(folder, deep):
    """The licence files in a source folder. A `-sys` crate has the C library's further down."""
    files = folder.rglob("*") if deep else folder.iterdir()
    for file in sorted(files):
        if (NAMES.match(file.name) and file.is_file() and file.suffix.lower() not in CODE
                and len(file.relative_to(folder).parts) <= 4):
            text = file.read_text("utf-8", "replace").replace("\r\n", "\n").strip()
            if text:
                yield text


def write_sbom(output, found, archives, fonts, staging, app_name):
    """Inventory the normal Rust dependencies, bundled data and staged binaries."""
    app = next(package for package in found.values() if package["name"] == app_name)
    components = []
    for package in sorted(found.values(), key=lambda p: (p["name"], p["version"], p["source"] or "")):
        if package is app:
            continue
        name, version = package["name"], package["version"]
        component = {"type": "library", "name": name, "version": version}
        if package["source"] == "registry+https://github.com/rust-lang/crates.io-index":
            component["purl"] = f"pkg:cargo/{quote(name, safe='')}@{quote(version, safe='')}"
        components.append(component)

    for archive in archives:
        components.append({"type": "library", "name": "libarchive",
                           "version": archive.parent.name.removeprefix("libarchive-")})
    for file in sorted([*fonts.glob("*.ttf"), *staging.glob("*.exe"), *staging.glob("*.dll")]):
        with file.open("rb") as source:
            digest = hashlib.file_digest(source, "sha256").hexdigest()
        components.append({"type": "file", "name": file.name,
                           "hashes": [{"alg": "SHA-256", "content": digest}]})

    bom = {
        "$schema": "http://cyclonedx.org/schema/bom-1.6.schema.json",
        "bomFormat": "CycloneDX",
        "specVersion": "1.6",
        "version": 1,
        "metadata": {"component": {"type": "application", "name": app["name"],
                                   "version": app["version"]}},
        "components": components,
    }
    output.write_text(json.dumps(bom, indent=2) + "\n", "utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("output", type=Path)
    parser.add_argument("--target", action="append", required=True)
    parser.add_argument("--app", default="xxplorer", help="workspace package to distribute")
    parser.add_argument("--sbom-output", type=Path,
                        help="also inventory dependencies and executables staged beside the notices")
    args = parser.parse_args()
    found = {}
    for target in args.target:
        found |= packages(target, args.app)
    by_text, without = {}, []
    for package in sorted(found.values(), key=lambda p: (p["name"], p["version"])):
        folder = Path(package["manifest_path"]).parent
        if package["source"] is None and "vendor" not in folder.relative_to(ROOT).parts:
            continue  # This project's own.
        name = f"{package['name']} {package['version']}"
        own = list(texts(folder, package["name"].endswith("-sys")))
        if not own and package.get("license_file"):
            own = [(folder / package["license_file"]).read_text("utf-8", "replace").strip()]
        for text in own:
            by_text.setdefault(text, []).append(name)
        if not own:
            without.append(f"{name}: {package['license'] or 'see its repository'}"
                           f" ({package['repository'] or 'crates.io'})")
    archives = []
    if not all("linux" in target for target in args.target):
        archives = sorted((ROOT / "xxplorer/third_party").glob("libarchive-*/COPYING"))
        if len(archives) != 1:
            sys.exit("Run scripts/fetch-libarchive.sh first.")
        by_text[archives[0].read_text("utf-8").strip()] = [archives[0].parent.name.replace("-", " ")]
    fonts = ROOT / "crates/gui/blackbird/assets/fonts"
    for file in fonts.glob("*LICENSE.txt"):
        name = file.name.removesuffix("LICENSE.txt").rstrip("-") or "Geist"
        by_text.setdefault(file.read_text("utf-8").strip(), []).append(f"the {name} fonts")
    line = "=" * 78
    parts = [f"{args.app} contains the software listed here, each under its own licence."]
    for text, names in sorted(by_text.items(), key=lambda item: item[1]):
        parts.append(f"{line}\n{', '.join(dict.fromkeys(names))}\n{line}\n\n{text}")
    if without:
        parts.append(f"{line}\nTheir source has no licence file, only the name of the licence\n{line}\n\n"
                     + "\n".join(without))
    args.output.write_text("\n\n".join(parts) + "\n", "utf-8")
    if args.sbom_output:
        write_sbom(args.sbom_output, found, archives, fonts, args.output.parent, args.app)
    print(f"{args.output}: {len(found)} packages, {len(by_text)} licences, "
          f"{len(without)} without a file", file=sys.stderr)


main()
