#!/usr/bin/env python3
"""Write the licences of everything built into xxplorer to one file, to go beside the program.

  scripts/third-party-notices.py OUTPUT --target TRIPLE

It follows the normal dependencies of the `xxplorer` package for that target (not what only builds
or tests it) and takes the licence files from each one's source. Give --target more than once for a
universal Mac app. libarchive, which is built into the Mac and Windows apps, comes from
scripts/fetch-libarchive.sh.
"""

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
NAMES = re.compile(r"(licen[cs]e|copying|copyright|notice|unlicense|ofl)([-_. ].*)?$", re.I)
# Source code that happens to have such a name.
CODE = {".rs", ".py", ".c", ".h", ".toml", ".js", ".json", ".sh"}


def packages(target):
    """The packages in the program for `target`, by id."""
    command = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target]
    data = json.loads(subprocess.run(command, cwd=ROOT, check=True, capture_output=True).stdout)
    known = {p["id"]: p for p in data["packages"]}
    nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
    waiting = [i for i in data["workspace_members"] if known[i]["name"] == "xxplorer"]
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


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("output", type=Path)
    parser.add_argument("--target", action="append", required=True)
    args = parser.parse_args()
    found = {}
    for target in args.target:
        found |= packages(target)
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
    parts = ["xxplorer contains the software listed here, each under its own licence."]
    for text, names in sorted(by_text.items(), key=lambda item: item[1]):
        parts.append(f"{line}\n{', '.join(dict.fromkeys(names))}\n{line}\n\n{text}")
    if without:
        parts.append(f"{line}\nTheir source has no licence file, only the name of the licence\n{line}\n\n"
                     + "\n".join(without))
    args.output.write_text("\n\n".join(parts) + "\n", "utf-8")
    print(f"{args.output}: {len(found)} packages, {len(by_text)} licences, "
          f"{len(without)} without a file", file=sys.stderr)


main()
