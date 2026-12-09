#!/usr/bin/env python3
"""Write small, real archives and isolated state for the Main artboard check."""

import argparse
import io
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import zipfile


def write_zip(path, entries):
    with zipfile.ZipFile(path, "w") as archive:
        for i, name in enumerate(entries):
            entry = zipfile.ZipInfo(name, date_time=(2026, 8, 14, 7, 12 + i, 0))
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            entry.compress_type = zipfile.ZIP_DEFLATED
            # Deterministic small content with real packed sizes and CRCs.
            archive.writestr(entry, (b"xxtract Main fixture\n" + bytes(range(256))) * (i + 2))


def write_tar_zst(path):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w") as archive:
        text = b"xxtract Main fixture\n"
        entry = tarfile.TarInfo("README")
        entry.size = len(text)
        archive.addfile(entry, io.BytesIO(text))
    subprocess.run(["zstd", "--quiet", "-o", path], input=buffer.getvalue(), check=True)


def path_list(path):
    return ", ".join(str(byte) for byte in os.fsencode(path))


def prepare(workspace):
    archives = workspace / "fixtures"
    config = workspace / "config" / "xxtract"
    state = workspace / "state" / "xxtract"
    for directory in [archives, config, state]:
        directory.mkdir(parents=True, exist_ok=False)
    holiday = archives / "Holiday Photos.zip"
    yosemite = "DCIM/2026-08 Yosemite/"
    write_zip(holiday, [
        yosemite + name for name in [
            "Edited/sample.jpg", "RAW/sample.CR3", "IMG_4466.CR3", "IMG_4467.CR3",
            "IMG_4467.jpg", "IMG_4471.CR3", "IMG_4472.CR3", "panorama_halfdome.tif",
            "VID_0042.mp4", "route.gpx", "notes.txt", "permits.pdf",
        ]
    ] + [
        "DCIM/2026-09 Big Sur/IMG_7780.CR3", "Documents/Itinerary.pdf", "Videos/Day 1.mp4",
    ])
    linux = archives / "linux-6.18.tar.zst"
    write_tar_zst(linux)
    dotfiles = archives / "dotfiles-backup.7z"
    with tempfile.TemporaryDirectory(dir=workspace) as source:
        Path(source, "dotfiles.txt").write_text("xxtract Main fixture\n")
        subprocess.run(["7z", "a", "-bd", "-bso0", dotfiles, "dotfiles.txt"], cwd=source, check=True)
    firmware = archives / "firmware-ax6000.zip"
    write_zip(firmware, ["example.txt"])
    entries = [dotfiles, linux, firmware]
    (state / "recent.toml").write_text("".join(
        f"[[archives]]\npath = [{path_list(path)}]\nsize = {path.stat().st_size}\n\n"
        for path in entries
    ))

    favorites = [workspace / "Downloads", workspace / "archive", workspace / "backups"]
    for directory in favorites:
        directory.mkdir()
    (config / "favorites.toml").write_text("".join(
        f"[[folders]]\npath = [{path_list(path)}]\nswatch = {i}\n\n"
        for i, path in enumerate(favorites)
    ))
    # At 1360 px Firefox gives the design's sidebar 236 px because its
    # populated contents constrain the flex item. Keep xxtract's application
    # default at the plan's 220 px and reproduce the rendered layout here.
    (config / "settings.toml").write_text("folder_width = 236.0\n")
    for path in [holiday, linux, dotfiles]:
        print(path)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("workspace", type=Path)
    prepare(parser.parse_args().workspace.resolve())
