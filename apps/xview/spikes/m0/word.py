"""Run only the synthetic Word fixtures through an isolated Writer instance on Linux."""

import argparse
import hashlib
import os
import shutil
import signal
import subprocess
import time
from contextlib import contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory

import pypdfium2 as pdf
from PIL import Image, ImageChops, ImageStat

from check_fixtures import ROOT

CONFIG = """<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry">
 <item oor:path="/org.openoffice.Office.Common/Security/Scripting">
  <prop oor:name="DisableMacrosExecution" oor:op="fuse"><value>true</value></prop>
  <prop oor:name="DisableActiveContent" oor:op="fuse"><value>true</value></prop>
  <prop oor:name="BlockUntrustedRefererLinks" oor:op="fuse"><value>true</value></prop>
 </item>
 <item oor:path="/org.openoffice.Office.Writer/Content/Update">
  <prop oor:name="Link" oor:op="fuse"><value>2</value></prop>
 </item>
</oor:items>
"""

# Execute the assertions and Writer inside the same mount and network namespaces.
GUARD = """
set -eu
test ! -e "$1"
test ! -e "$2"
test "$(readlink /proc/self/ns/net)" != "$3"
test "$(wc -l < /proc/net/route)" -le 1
test ! -w "$4"
test -r "$4"
test ! -e /run/user
test -z "${DBUS_SESSION_BUS_ADDRESS:-}"
exec /office/program/soffice -env:UserInstallation=file:///work/profile \
 --headless --norestore --convert-to pdf:writer_pdf_Export --outdir /work "$4"
"""


def digest(path):
    return hashlib.sha256(path.read_bytes()).digest()


def snapshot(profile):
    return {
        p.relative_to(profile): digest(p) for p in profile.rglob("*") if p.is_file()
    }


@contextmanager
def running_session(office, profile):
    """Start a disposable control session. Never attach to the user's real Office."""
    proc = subprocess.Popen(
        [
            office / "program/soffice",
            "-env:UserInstallation=" + profile.as_uri(),
            "--headless",
            "--nodefault",
            "--norestore",
        ],
        start_new_session=True,
        env={
            "PATH": "/usr/bin",
            "HOME": str(profile.parent),
            "SAL_DISABLE_OPENCL": "1",
            "SAL_USE_VCLPLUGIN": "svp",
            "LANG": "C.UTF-8",
        },
    )
    try:
        deadline = time.monotonic() + 30
        while not (profile / ".lock").exists():
            if proc.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError("Control office did not start")
            time.sleep(0.1)
        # Writer flushes first-run settings several seconds after acquiring the lock.
        before = snapshot(profile)
        while True:
            time.sleep(6)
            current = snapshot(profile)
            if current == before:
                break
            if proc.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError("Control office profile did not settle")
            before = current
        yield
        assert proc.poll() is None, "Control session exited"
        after = snapshot(profile)
        assert before == after, [
            p for p in before.keys() | after.keys() if before.get(p) != after.get(p)
        ]
        print("Running control session and profile contents unchanged")
    finally:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGTERM)
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()


def convert(office, source, work, control, fallback):
    private = work / "input"
    private.mkdir()
    local = private / source.name
    shutil.copyfile(source, local)
    out = work / "output"
    settings = out / "profile/user"
    settings.mkdir(parents=True)
    (settings / "registrymodifications.xcu").write_text(CONFIG)
    fontconf = work / "fonts.conf"
    fontconf.write_text(
        "<fontconfig><dir>/fonts</dir><cachedir>/tmp/fontcache</cachedir></fontconfig>"
    )
    fonts = work / "fonts"
    fonts.mkdir()
    face_names = ("DejaVu Sans",) if fallback else ("Liberation Sans", "Carlito")
    for family in face_names:
        for bold in (False, True):
            pattern = family + (":style=Bold" if bold else ":style=Regular")
            path = Path(
                subprocess.check_output(
                    ["fc-match", "-f", "%{file}", pattern], text=True
                )
            )
            stem = family.replace(" ", "")
            if not path.name.startswith(stem):
                filename = f"{stem}-{'Bold' if bold else 'Regular'}.ttf"
                path = office / "share/fonts/truetype" / filename
            shutil.copyfile(path, fonts / path.name)
    command = [
        "bwrap",
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/bin",
        "/bin",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib",
        "/lib64",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
        "--ro-bind",
        office,
        "/office",
        "--tmpfs",
        "/office/share/fonts",
        "--tmpfs",
        "/usr/share/fonts",
        "--ro-bind",
        fonts,
        "/fonts",
        "--ro-bind",
        fontconf,
        "/etc/fonts/fonts.conf",
        "--ro-bind",
        private,
        "/input",
        "--bind",
        out,
        "/work",
        "--chdir",
        "/work",
        "--setenv",
        "HOME",
        "/work",
        "--setenv",
        "PATH",
        "/usr/bin",
        "--setenv",
        "LANG",
        "C.UTF-8",
        "--setenv",
        "SAL_DISABLE_OPENCL",
        "1",
        "--setenv",
        "SAL_USE_VCLPLUGIN",
        "svp",
        "/bin/sh",
        "-c",
        GUARD,
        "xview",
        control / ".lock",
        source,
        os.readlink("/proc/self/ns/net"),
        f"/input/{source.name}",
    ]
    start = time.monotonic()
    subprocess.run(command, check=True, timeout=30, stdout=subprocess.DEVNULL)
    elapsed = time.monotonic() - start
    result = out / "survey.pdf"
    assert result.is_file() and digest(local) == digest(source)
    print(f"{source.name} fallback={fallback} {elapsed:.2f}s")
    return result


def inspect(result, fallback):
    fonts = subprocess.check_output(["pdffonts", result], text=True)
    print("Fonts", [row.split()[0] for row in fonts.splitlines()[2:]])
    assert ("LiberationSans" in fonts) != fallback
    if fallback:
        assert "DejaVuSans" in fonts and "Carlito" not in fonts
    with pdf.PdfDocument(result) as doc:
        assert len(doc) == 2
        for n, items in enumerate(
            [["Station 17", "Heron", "12", "Egret", "30"], ["Карта", "striped band"]]
        ):
            page = doc[n]
            text = " ".join(page.get_textpage().get_text_bounded().split())
            assert all(
                item in text for item in ["MARSH SURVEY", "FIELD NOTES", *items]
            ), text
            assert page.get_size() == (432, 360)
            if n == 1:
                assert any(
                    obj.type == pdf.raw.FPDF_PAGEOBJ_IMAGE for obj in page.get_objects()
                )
    subprocess.run(
        ["pdftoppm", "-r", "72", "-png", result, result.parent / "render"], check=True
    )
    for n in (1, 2):
        view = Image.open(result.parent / f"render-{n}.png").convert("RGB")
        ref = Image.open(ROOT / f"reference/survey-{n}.png").convert("RGB")
        assert view.size == ref.size
        diff = ImageChops.difference(view, ref)
        error = max(ImageStat.Stat(diff).mean)
        print(f"Page {n}: max channel mean absolute error {error:.3f}/255")
        assert error < 8, (result, n, error)
        if n == 2:
            assert (
                view.getpixel((70, 110))[0] > 180 and view.getpixel((200, 170))[2] < 120
            )


def run(office):
    inputs = [ROOT / "survey.doc", ROOT / "survey.docx"]
    original = [digest(path) for path in inputs]
    with TemporaryDirectory() as tmp:
        control = Path(tmp) / "control"
        control.mkdir()
        with running_session(office, control):
            for fallback in (False, True):
                for source in inputs:
                    with TemporaryDirectory(dir=tmp) as job:
                        result = convert(office, source, Path(job), control, fallback)
                        inspect(result, fallback)
                    assert not Path(job).exists()
    assert original == [digest(path) for path in inputs]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--office", type=Path, default=Path("/usr/lib/libreoffice"))
    args = parser.parse_args()
    run(args.office.resolve())
