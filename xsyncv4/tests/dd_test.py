"""Safe file-backed checks for the xs dd raw-copy command."""

import bz2
import gzip
import io
import json
import lzma
import os
from pathlib import Path
import pty
import random
import shutil
import shlex
import sys
import struct
import subprocess
import tarfile
import tempfile
import unittest
import zipfile


ROOT = Path(__file__).resolve().parents[1]
BINARY = Path(os.environ.get("XS_BINARY", ROOT / "build" / "xs")).resolve()
XC = BINARY.with_name("xc")


class DdTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.source = self.root / "image.iso"
        self.target = self.root / "target"
        self.data = bytes(range(256)) * 4096
        self.source.write_bytes(self.data)

    def run_dd(self, *args, input=None):
        return subprocess.run(
            [str(BINARY), "dd", *args], input=input, capture_output=True, timeout=20
        )

    def test_full_image_and_json_summary(self):
        result = self.run_dd(f"if={self.source}", f"of={self.target}", "bs=64K", "--progress=json")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.target.read_bytes(), self.data)
        summary = json.loads(result.stderr.splitlines()[-1])
        self.assertEqual(summary["type"], "complete")
        self.assertEqual(summary["bytes"], len(self.data))
        self.assertEqual(summary["bytes_total"], len(self.data))
        self.assertTrue(summary["success"])

    def test_count_skip_seek_and_notrunc(self):
        self.target.write_bytes(b"A" * 20)
        result = self.run_dd(f"if={self.source}", f"of={self.target}", "bs=4", "skip=1", "seek=2", "count=2", "conv=notrunc")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.target.read_bytes(), b"A" * 8 + self.data[4:12] + b"A" * 4)

    def test_stdin_and_stdout(self):
        result = self.run_dd("if=-", "of=-", input=b"test")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, b"test")
        result = self.run_dd("if=-", f"of={self.target}", "bs=4", input=b"test123")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.target.read_bytes(), b"test123")
        result = self.run_dd(f"if={self.source}", "of=-", "bs=1K", "count=1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, self.data[:1024])

    def test_self_copy_and_bad_operands_do_not_modify_image(self):
        alias = self.root / "alias"
        os.link(self.source, alias)
        for target in (self.source, alias):
            result = self.run_dd(f"if={self.source}", f"of={target}")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"same file", result.stderr)
            self.assertEqual(self.source.read_bytes(), self.data)
        result = self.run_dd(f"if={self.source}", f"of={self.target}", "bs=0")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.target.exists())

    def test_status_none_suppresses_summary(self):
        result = self.run_dd(f"if={self.source}", f"of={self.target}", "status=none")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, b"")
        self.assertEqual(self.target.read_bytes(), self.data)

    def run_unpack(self, archive, *args):
        if not XC.is_file():
            self.skipTest("xc companion was not built")
        scratch = self.root / "scratch"
        scratch.mkdir(exist_ok=True)
        result = subprocess.run(
            [str(BINARY), "dd", f"if={archive}", f"of={self.target}", "bs=4M",
             "--unpack", *args],
            env=dict(os.environ, TMPDIR=str(scratch)), capture_output=True, timeout=20,
        )
        self.assertEqual(list(scratch.iterdir()), [], "xc staging directory was not cleaned up")
        return result

    def test_raw_compression_with_progress_uses_unpacked_size(self):
        for suffix, compress in (("gz", gzip.compress), ("xz", lzma.compress), ("bz2", bz2.compress)):
            with self.subTest(suffix=suffix):
                archive = self.root / f"flash disk.img.{suffix}"
                archive.write_bytes(compress(self.data))
                result = self.run_unpack(archive, "--progress=json")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.target.read_bytes(), self.data)
                events = [json.loads(line) for line in result.stderr.splitlines()]
                self.assertEqual(events[0]["phase"], "unpacking")
                self.assertEqual(events[-1]["phase"], "complete")
                self.assertEqual(events[-1]["bytes_total"], len(self.data))
                self.assertEqual(events[-1]["bytes"], len(self.data))

    def test_magic_detection_does_not_need_compressed_suffix(self):
        archive = self.root / "download"
        archive.write_bytes(lzma.compress(self.data))
        result = self.run_unpack(archive)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.target.read_bytes(), self.data)

    def test_tar_and_zip_select_the_one_image(self):
        archives = [self.root / "disk.tar.gz", self.root / "disk.zip"]
        with tarfile.open(archives[0], "w:gz") as tar:
            for name, data in [("notes.txt", b"notes"), ("nested/disk.img", self.data)]:
                member = tarfile.TarInfo(name)
                member.size = len(data)
                tar.addfile(member, io.BytesIO(data))
        with zipfile.ZipFile(archives[1], "w", compression=zipfile.ZIP_DEFLATED) as zip:
            zip.writestr("notes.txt", b"notes")
            zip.writestr("nested/disk.ISO", self.data)
        for archive in archives:
            with self.subTest(archive=archive):
                result = self.run_unpack(archive)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.target.read_bytes(), self.data)

    def test_zstd_and_sevenz_from_xc(self):
        if not XC.is_file():
            self.skipTest("xc companion was not built")
        for fmt, suffix in (("zstd", "zst"), ("7z", "7z")):
            with self.subTest(format=fmt):
                archive = self.root / f"disk.img.{suffix}"
                pack = subprocess.run(
                    [str(XC), "pack", "--format", fmt, "--output", str(archive),
                     "--quiet", self.source.name], cwd=self.root, capture_output=True, timeout=20
                )
                self.assertEqual(pack.returncode, 0, pack.stderr)
                result = self.run_unpack(archive)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.target.read_bytes(), self.data)

    @unittest.skipUnless(shutil.which("lz4"), "lz4 tool for generating a test fixture")
    def test_reads_lz4_frame(self):
        archive = self.root / "disk.img.lz4"
        pack = subprocess.run(["lz4", "-q", str(self.source), str(archive)], capture_output=True, timeout=20)
        self.assertEqual(pack.returncode, 0, pack.stderr)
        result = self.run_unpack(archive)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.target.read_bytes(), self.data)

    def test_rejects_ambiguous_or_missing_image_without_touching_output(self):
        self.target.write_bytes(b"keep me")
        for members, message in [(["readme"], b"does not contain a regular"),
                                 (["a.img", "dir/b.iso"], b"more than one")]:
            with self.subTest(members=members):
                archive = self.root / "bundle.zip"
                with zipfile.ZipFile(archive, "w") as zip:
                    for name in members:
                        zip.writestr(name, b"data")
                result = self.run_unpack(archive)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
                self.assertEqual(self.target.read_bytes(), b"keep me")

    def test_corrupt_compressed_image_does_not_touch_output(self):
        archive = self.root / "broken.img.gz"
        archive.write_bytes(gzip.compress(self.data)[:-8])
        self.target.write_bytes(b"original")
        result = self.run_unpack(archive)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.target.read_bytes(), b"original")

    def test_ordinary_file_transfer_does_not_unpack(self):
        archive = self.root / "disk.img.gz"
        archive.write_bytes(gzip.compress(self.data))
        for command in ([str(BINARY), str(archive), str(self.target)],
                        [str(BINARY), "dd", f"if={archive}", f"of={self.target}"]):
            with self.subTest(command=command):
                result = subprocess.run(command, capture_output=True, timeout=20)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.target.read_bytes(), archive.read_bytes())

    def make_zstd_backup(self, archive, level=19):
        return self.run_dd(f"if={self.source}", f"of={archive}", "bs=4M",
                           f"--zstd={level}", "--progress=json")

    def test_zstd_level_reaches_encoder(self):
        rng = random.Random(19)
        chunks = [rng.randbytes(8192) for _ in range(22)]
        data = b"".join(rng.choice(chunks) + rng.randbytes(64) for _ in range(200))
        self.source.write_bytes(data)
        high = self.root / "high.img.zst"
        fast = self.root / "fast.img.zst"
        for level, archive in ((19, high), (3, fast)):
            result = self.make_zstd_backup(archive, level)
            self.assertEqual(result.returncode, 0, result.stderr)
            summary = json.loads(result.stderr.splitlines()[-1])
            self.assertTrue(summary["success"])
            self.assertEqual(summary["bytes_total"], len(data))
        self.assertNotEqual(high.read_bytes(), fast.read_bytes())
        result = self.run_unpack(high)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.target.read_bytes(), data)

    def test_backup_receiver_only_publishes_verified_frame(self):
        archive = self.root / "source.img.zst"
        result = self.make_zstd_backup(archive)
        self.assertEqual(result.returncode, 0, result.stderr)
        frame = archive.read_bytes()
        self.target.write_bytes(b"old backup")

        def receive(payload, size=len(self.data)):
            return subprocess.run(
                [str(BINARY), "--disk-backup-receive", str(self.target)],
                input=b"XSIMGZ01" + struct.pack("<Q", size) + payload,
                capture_output=True, timeout=20,
            )

        for payload, size in ((frame[:-1], len(self.data)),
                              (frame[:-1] + bytes([frame[-1] ^ 1]), len(self.data)),
                              (frame + b"trailing", len(self.data)),
                              (frame, len(self.data) + 1)):
            with self.subTest(payload_size=len(payload), declared=size):
                result = receive(payload, size)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, b"")
                self.assertEqual(self.target.read_bytes(), b"old backup")
                self.assertEqual(list(self.root.glob(".xs-backup.*")), [])
        result = receive(frame)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, b"XSIMGOK1")
        self.assertEqual(self.target.read_bytes(), frame)

    def test_ssh_failure_after_a_valid_frame_does_not_publish_backup(self):
        archive = self.root / "outgoing.img.zst"
        result = self.make_zstd_backup(archive)
        self.assertEqual(result.returncode, 0, result.stderr)
        stream = self.root / "wire"
        stream.write_bytes(b"XSIMGZ01" + struct.pack("<Q", len(self.data)) + archive.read_bytes())
        shell = self.root / "peer.py"
        shell.write_text(
            "import sys\nfrom pathlib import Path\n"
            f"sys.stdout.buffer.write(Path({str(stream)!r}).read_bytes())\n"
            "sys.exit(32)\n"
        )
        dest = self.root / "existing.img.zst"
        dest.write_bytes(b"preserve the last good backup")
        result = subprocess.run(
            [str(BINARY), "-19", "-e", shlex.join([sys.executable, str(shell)]),
             "fake:/dev/disk", str(dest)],
            capture_output=True, timeout=20,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"remote disk backup failed", result.stderr)
        self.assertEqual(dest.read_bytes(), b"preserve the last good backup")
        self.assertEqual(list(self.root.glob(".xs-backup.*")), [])

    def test_zstd_refuses_a_symlink_destination_and_invalid_level(self):
        self.target.symlink_to(self.source)
        result = self.make_zstd_backup(self.target)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.source.read_bytes(), self.data)
        self.assertTrue(self.target.is_symlink())
        bad = self.root / "invalid.img.zst"
        result = self.make_zstd_backup(bad, 23)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(bad.exists())

    @unittest.skipUnless(shutil.which("xz"), "xz is needed for XZ disk backups")
    def test_xz_backup_matches_level_nine_and_accepts_level_zero(self):
        archive = self.root / "backup.img.xz"
        env = {k: v for k, v in os.environ.items() if k not in ("XZ_DEFAULTS", "XZ_OPT")}
        expected = subprocess.check_output(
            ["xz", "--stdout", "--threads=1", "--check=crc64", "-9"], input=self.data, env=env,
        )
        result = self.run_dd(f"if={self.source}", f"of={archive}", "bs=4M", "--xz=9")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(archive.read_bytes(), expected)
        result = self.run_dd(f"if={self.source}", f"of={archive}", "--xz=0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(lzma.decompress(archive.read_bytes()), self.data)
        self.assertNotEqual(self.run_dd(f"if={self.source}", f"of={archive}", "--xz=10").returncode, 0)

    @unittest.skipUnless(shutil.which("xz"), "xz is needed for XZ disk backups")
    def test_xz_receiver_rejects_bad_checksums_and_wrong_decoded_length(self):
        frame = lzma.compress(self.data, preset=9)
        self.target.write_bytes(b"keep existing")

        def receive(data, size):
            return subprocess.run(
                [str(BINARY), "--disk-backup-receive", str(self.target)],
                input=b"XSIMGX01" + struct.pack("<Q", size) + data,
                capture_output=True, timeout=20,
            )

        for data, size in ((frame[:-3], len(self.data)),
                           (frame, len(self.data) - 1),
                           (frame, len(self.data) + 1)):
            result = receive(data, size)
            self.assertNotEqual(result.returncode, 0, result.stderr)
            self.assertEqual(self.target.read_bytes(), b"keep existing")
        result = receive(frame, len(self.data))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, b"XSIMGOK1")
        self.assertEqual(self.target.read_bytes(), frame)

    def test_terminal_screen_has_bar_and_completion(self):
        master, slave = pty.openpty()
        try:
            process = subprocess.Popen(
                [str(BINARY), "dd", f"if={self.source}", f"of={self.target}", "bs=64K"],
                stdout=subprocess.DEVNULL, stderr=slave,
                env=dict(os.environ, TERM="xterm-256color"),
            )
            os.close(slave)
            slave = -1
            output = bytearray()
            while True:
                try:
                    chunk = os.read(master, 65536)
                except OSError:
                    break
                if not chunk:
                    break
                output.extend(chunk)
            self.assertEqual(process.wait(timeout=20), 0, output)
            self.assertIn("━".encode(), output)
            self.assertIn(b"100%", output)
            self.assertIn(b"complete", output)
        finally:
            os.close(master)
            if slave >= 0:
                os.close(slave)


if __name__ == "__main__":
    unittest.main()
