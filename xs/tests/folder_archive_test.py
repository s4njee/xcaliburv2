"""Verify folder contents and atomic publication for both archive codecs."""
import io
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tarfile
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
XS = Path(os.environ.get("XSYNC_TEST_BINARY", ROOT / "build/xs")).resolve()
XC = XS.with_name("xc")


@unittest.skipUnless(XC.is_file(), "xc companion was not built")
class FolderArchiveTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.folder = self.root / "folder [one]'s"
        self.folder.mkdir()
        (self.folder / "sub").mkdir()
        (self.folder / "sub" / "image.dat").write_bytes(bytes(range(256)) * 2000)
        (self.folder / "short.txt").write_text("image notes")

    def run_xs(self, *args, cwd=None):
        return subprocess.run(
            [str(XS), *map(str, args)], cwd=cwd or self.root,
            capture_output=True, timeout=20,
        )

    def contents(self, archive):
        if archive.suffix == ".zst":
            if not shutil.which("zstd"):
                self.skipTest("zstd is needed as an independent archive verification tool")
            decoded = subprocess.check_output(["zstd", "-qdc", str(archive)], timeout=10)
            stream = tarfile.open(fileobj=io.BytesIO(decoded), mode="r:")
        else:
            stream = tarfile.open(archive, mode="r:xz")
        with stream as tar:
            return {item.name: tar.extractfile(item).read() for item in tar if item.isfile()}

    def expected(self):
        return {f"{self.folder.name}/short.txt": b"image notes",
                f"{self.folder.name}/sub/image.dat": bytes(range(256)) * 2000}

    def test_local_archive_both_codecs(self):
        for suffix, level in (("xz", "-9"), ("zst", "-9"), ("zst", "-19")):
            with self.subTest(codec=suffix, level=level):
                archive = self.root / f"archive.tar.{suffix}"
                result = self.run_xs(level, self.folder, archive)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.contents(archive), self.expected())

    def test_pack_current_directory_excludes_output_and_its_staging_file(self):
        archive = self.folder / "archive[output].tar.xz"
        archive.write_bytes(b"old archive")
        result = self.run_xs("-9", ".", archive.name, cwd=self.folder)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.contents(archive), self.expected())
        self.assertEqual(list(self.folder.glob(".xs-backup.*")), [])

    def test_ssh_push_and_pull_both_codecs(self):
        command = ("-e", ROOT / "tests/fakessh.sh", "--rsync-path", XS)
        for suffix in ("xz", "zst"):
            with self.subTest(codec=suffix):
                uploaded = self.root / f"uploaded archive's.tar.{suffix}"
                downloaded = self.root / f"downloaded archive.tar.{suffix}"
                push = self.run_xs(*command, "-9", self.folder, f"fake:{uploaded}")
                self.assertEqual(push.returncode, 0, push.stderr)
                pull = self.run_xs(*command, "-9", f"fake:{self.folder}", downloaded)
                self.assertEqual(pull.returncode, 0, pull.stderr)
                self.assertEqual(self.contents(uploaded), self.expected())
                self.assertEqual(self.contents(downloaded), self.expected())

    def test_existing_remote_archive_is_still_a_normal_transfer_without_a_level(self):
        source = self.root / "existing.tar.xz"
        dest = self.root / "copied.tar.xz"
        source.write_bytes(b"existing archive bytes")
        result = self.run_xs("-e", ROOT / "tests/fakessh.sh", "--rsync-path", XS,
                             f"fake:{source}", dest)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(dest.read_bytes(), source.read_bytes())

    def test_failed_or_unfinished_archive_keeps_previous_file(self):
        archive = self.root / "backup.tar.xz"
        archive.write_bytes(b"old archive")
        bad_level = self.run_xs("-10", self.folder, archive)
        self.assertNotEqual(bad_level.returncode, 0)
        wire = b"XSARCTX1" + struct.pack("<I", 5) + b"short"
        receiver = subprocess.run(
            [str(XS), "--folder-archive-receive", "tar.xz", str(archive)],
            input=wire, capture_output=True, timeout=10,
        )
        self.assertNotEqual(receiver.returncode, 0)
        self.assertEqual(archive.read_bytes(), b"old archive")
        self.assertEqual(list(self.root.glob(".xs-backup.*")), [])


if __name__ == "__main__":
    unittest.main()
