"""Run with python3 -m unittest test_czbtoavif_resume (requires libavif and rustc)."""

import os
from pathlib import Path
import signal
import struct
import subprocess
import sys
import tempfile
import time
import unittest
import zipfile
import zlib


def make_book(path, color=b"\x20\x80\xff"):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 16, 16, 8, 2, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress((b"\0" + color * 16) * 16)) + chunk(b"IEND", b"")
    path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(path, "w") as archive:
        archive.writestr("page.png", png)


class ResumeTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        build = tempfile.TemporaryDirectory()
        cls.addClassCleanup(build.cleanup)
        cls.binary = Path(build.name) / "czbtoavif"
        source = Path(__file__).with_name("czbtoavif.rs")
        subprocess.run(["rustc", "--edition=2021", "-D", "warnings", source, "-o", cls.binary], check=True)

    def setUp(self):
        run = tempfile.TemporaryDirectory()
        self.addCleanup(run.cleanup)
        self.root = Path(run.name)
        self.input = self.root / "input"
        self.cache = self.root / "cache"
        self.trace = self.root / "trace"
        self.marker = self.root / "blocked"
        wrapper = self.root / "python3"
        wrapper.write_text(f"#!{sys.executable}\n" + """
import os, signal, sys, time
from pathlib import Path
if len(sys.argv) == 6 and sys.argv[3] == "prepare":
    name = Path(sys.argv[4]).name
    with open(os.environ["TRACE"], "a") as out:
        out.write(name + "\\n")
    if name == os.environ.get("PAUSE_BOOK"):
        Path(os.environ["MARKER"]).touch()
        signal.pause()
    if release := os.environ.get("RELEASE_DIR"):
        while not (Path(release) / name).exists():
            time.sleep(0.02)
os.execv(sys.executable, [sys.executable, *sys.argv[1:]])
""")
        wrapper.chmod(0o755)
        self.env = dict(os.environ, XDG_CACHE_HOME=str(self.cache), TRACE=str(self.trace),
                        MARKER=str(self.marker), PATH=f"{self.root}{os.pathsep}{os.environ['PATH']}")

    def run_converter(self, *args, code=0):
        run = subprocess.run([self.binary, *args, "--jobs", "2"], env=self.env,
                             capture_output=True, text=True, timeout=20)
        self.assertEqual(run.returncode, code, run.stdout + run.stderr)
        return run.stdout

    def assert_opened(self, *names):
        seen = self.trace.read_text().splitlines() if self.trace.exists() else []
        self.assertCountEqual(seen, names)
        self.trace.unlink(missing_ok=True)

    def test_comic_limit_is_separate_from_page_workers(self):
        names = [f"{index}.cbz" for index in range(4)]
        for name in names:
            make_book(self.input / name)
        release = self.root / "release"
        release.mkdir()
        with subprocess.Popen([self.binary, "--in-place", self.input, "--comics", "3", "--jobs", "1"],
                              env=dict(self.env, RELEASE_DIR=str(release)), start_new_session=True,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as run:
            def wait_for_started(count):
                deadline = time.monotonic() + 8
                while time.monotonic() < deadline:
                    started = self.trace.read_text().splitlines() if self.trace.exists() else []
                    if len(started) >= count:
                        return started
                    self.assertIsNone(run.poll())
                    time.sleep(0.02)
                self.fail(f"timed out waiting for {count} comics")

            try:
                self.assertCountEqual(wait_for_started(3), names[:3])
                (release / names[0]).touch()
                self.assertCountEqual(wait_for_started(4), names)
                for name in names[1:]:
                    (release / name).touch()
                stdout, stderr = run.communicate(timeout=8)
                self.assertEqual(run.returncode, 0, stdout + stderr)
                self.assertIn("Comic concurrency: 3. Shared page workers: 1.", stdout)
            finally:
                if run.poll() is None:
                    os.killpg(run.pid, signal.SIGKILL)

    def test_interrupt_resumes_complete_and_partial_directories(self):
        one = self.input / "01-done" / "first.cbz"
        two = self.input / "02-partial" / "second.cbz"
        pending = self.input / "02-partial" / "third.cbz"
        for path in (one, two, pending):
            make_book(path)
        before = pending.read_bytes()
        args = ["--in-place", self.input]
        with subprocess.Popen([self.binary, *args, "--jobs", "2"], start_new_session=True,
                              env=dict(self.env, PAUSE_BOOK=pending.name),
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as run:
            try:
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    logs = [p.read_text() for p in self.cache.rglob("*.log")]
                    if self.marker.exists() and sum(log.count("\na ") for log in logs) == 2:
                        self.assertTrue(any("\nd " in log for log in logs))
                        break
                    self.assertIsNone(run.poll())
                    time.sleep(0.02)
                else:
                    self.fail("timed out waiting for two saved checkpoints")
                os.killpg(run.pid, signal.SIGINT)
                self.assertEqual(run.wait(timeout=5), -signal.SIGINT)
            finally:
                if run.poll() is None:
                    os.killpg(run.pid, signal.SIGKILL)
        self.assertEqual(pending.read_bytes(), before)
        for path in (one, two):
            with zipfile.ZipFile(path) as archive:
                self.assertEqual(archive.namelist(), ["page.avif"])
                self.assertIsNone(archive.testzip())
        self.assert_opened(one.name, two.name, pending.name)
        self.assertIn("skipped 2 unchanged archives (1 completed directory)", self.run_converter(*args))
        self.assert_opened(pending.name)
        self.assertIn("skipped 3 unchanged archives (2 completed directories)", self.run_converter(*args))
        self.assert_opened()
        make_book(two, color=b"\xff\x80\x20")
        self.run_converter(*args)
        self.assert_opened(two.name)
        self.run_converter(*args, "--no-resume")
        self.assert_opened(one.name, two.name, pending.name)

    def test_copy_mode_recreates_deleted_output(self):
        book = self.input / "nested" / "book.zip"
        make_book(book)
        output = self.root / "output"
        args = [self.input, output]
        self.run_converter(*args)
        self.assert_opened(book.name)
        self.assertIn("skipped 1 unchanged archive (1 completed directory)", self.run_converter(*args))
        self.assert_opened()
        result = output / "nested" / "book.cbz"
        result.unlink()
        self.run_converter(*args)
        self.assert_opened(book.name)
        self.assertTrue(result.is_file())

    def test_failures_are_retried_and_smaller_only_has_its_own_cache(self):
        good = self.input / "01-good.cbz"
        bad = self.input / "02-bad.cbz"
        make_book(good)
        bad.write_bytes(b"not a zip")
        args = ["--in-place", self.input]
        self.assertIn("Kept 1 originals", self.run_converter(*args, "--smaller-only", code=1))
        self.assert_opened(good.name, bad.name)
        self.run_converter(*args, "--smaller-only", code=1)
        self.assert_opened(bad.name)
        make_book(bad)
        self.run_converter(*args, "--smaller-only")
        self.assert_opened(bad.name)
        self.run_converter(*args)
        self.assert_opened(good.name, bad.name)


if __name__ == "__main__":
    unittest.main()
