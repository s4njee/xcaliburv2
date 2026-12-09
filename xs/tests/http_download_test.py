"""Exercise URL dispatch, concurrent ranges and atomic publication using loopback HTTP."""
import http.server
import json
import os
from pathlib import Path
import pty
import re
import shutil
import ssl
import subprocess
import tempfile
import threading
import unittest
from urllib.parse import urlsplit


ROOT = Path(__file__).resolve().parents[1]
XS = Path(os.environ.get("XSYNC_TEST_BINARY", ROOT / "build/xs")).resolve()
DATA = bytes(range(256)) * 8192
REPLACEMENT = bytes(reversed(range(256))) * 1024


class Fixture(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def respond(self, status, data=b"", headers=(), length=None):
        self.send_response(status)
        self.send_header("Content-Length", str(len(data) if length is None else length))
        self.send_header("Connection", "close")
        for key, value in headers:
            self.send_header(key, value)
        self.end_headers()
        try:
            self.wfile.write(data)
        except (BrokenPipeError, ConnectionResetError):
            pass
        self.close_connection = True

    def do_GET(self):
        path = urlsplit(self.path).path
        interval = self.headers.get("Range")
        with self.server.guard:
            self.server.requests.append((path, interval, self.headers.get("If-Range"), self.client_address[1]))
        if path == "/missing":
            return self.respond(404)
        if path == "/truncated":
            return self.respond(200, DATA[:100], length=len(DATA))
        if path == "/redirected%20data.bin":
            return self.respond(302, headers=(("Location", "/plain"),))
        if path == "/empty":
            if interval:
                return self.respond(416, headers=(("Content-Range", "bytes */0"),))
            return self.respond(200)
        if path == "/plain":
            return self.respond(200, DATA)
        if path == "/changed" and interval != "bytes=0-0":
            return self.respond(200, REPLACEMENT, (("ETag", '"replacement"'),))
        if not interval:
            return self.respond(200, DATA, (("ETag", '"fixture"'),))
        first, last = map(int, re.fullmatch(r"bytes=(\d+)-(\d+)", interval).groups())
        if first:
            try:
                self.server.parallel.wait(timeout=5)
            except threading.BrokenBarrierError:
                return self.respond(500)
        return self.respond(206, DATA[first:last + 1], (
            ("Content-Range", f"bytes {first}-{last}/{len(DATA)}"),
            ("ETag", '"fixture"'),
        ))


@unittest.skipUnless(shutil.which("curl"), "curl is needed for HTTP downloads")
class HttpDownloadTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
        self.server.requests = []
        self.server.guard = threading.Lock()
        self.server.parallel = threading.Barrier(4)
        worker = threading.Thread(target=self.server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
        worker.start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.base = f"http://127.0.0.1:{self.server.server_port}"

    def download(self, *paths, options=()):
        return subprocess.run(
            [str(XS), *options, *(self.base + path for path in paths)], cwd=self.root,
            capture_output=True, timeout=20,
        )

    def test_four_simultaneous_connections_cover_file_and_report_total(self):
        result = self.download("/range.bin", "/plain", options=("--progress=json",))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "range.bin").read_bytes(), DATA)
        self.assertEqual((self.root / "plain").read_bytes(), DATA)
        ranges = [r for r in self.server.requests if r[0] == "/range.bin"]
        self.assertEqual(len(ranges), 5, ranges)
        self.assertEqual(ranges[0][1], "bytes=0-0")
        chunks = ranges[1:]
        self.assertEqual(len({r[3] for r in chunks}), 4)
        self.assertTrue(all(r[2] == '"fixture"' for r in chunks), chunks)
        self.assertEqual([r[1] for r in self.server.requests if r[0] == "/plain"], ["bytes=0-0"])
        events = [json.loads(line) for line in result.stderr.splitlines()]
        final = events[-1]
        self.assertEqual((final["type"], final["file"], final["files"]), ("complete", 2, 2))
        self.assertEqual(final["bytes_total"], len(DATA))
        self.assertEqual(final["total_bytes"], len(DATA) * 2)
        self.assertEqual(list(self.root.glob(".xs-download.*")), [])

    def test_archive_suffix_in_url_batch_still_downloads(self):
        result = self.download("/plain", "/download.tar.xz")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "plain").read_bytes(), DATA)
        self.assertEqual((self.root / "download.tar.xz").read_bytes(), DATA)

    def test_redirect_filename_collision_and_empty_download(self):
        (self.root / "redirected data.bin").write_bytes(b"existing")
        result = self.download("/redirected%20data.bin?query=1", "/empty")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "redirected data.bin").read_bytes(), b"existing")
        self.assertEqual((self.root / "redirected data.bin.1").read_bytes(), DATA)
        self.assertEqual((self.root / "empty").read_bytes(), b"")
        self.assertEqual([r[1] for r in self.server.requests if r[0] == "/empty"], ["bytes=0-0", None])

    def test_changed_range_restarts_without_mixing_representations(self):
        result = self.download("/changed")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "changed").read_bytes(), REPLACEMENT)
        self.assertTrue(any(r[1] is None for r in self.server.requests))

    def test_incomplete_responses_leave_no_partial_files(self):
        result = self.download("/missing", "/truncated")
        self.assertEqual(result.returncode, 1)
        self.assertIn(b"HTTP 404", result.stderr)
        self.assertEqual(list(self.root.iterdir()), [])

    @unittest.skipUnless(shutil.which("openssl"), "openssl generates a local HTTPS fixture")
    def test_https_uses_certificate_validation_and_parallel_ranges(self):
        cert, key = self.root / "cert.pem", self.root / "key.pem"
        subprocess.run(
            ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
             "-subj", "/CN=127.0.0.1", "-addext", "subjectAltName=IP:127.0.0.1",
             "-days", "1", "-keyout", str(key), "-out", str(cert)],
            check=True, capture_output=True, timeout=10,
        )
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        secure = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
        secure.socket = tls.wrap_socket(secure.socket, server_side=True)
        secure.requests, secure.guard, secure.parallel = [], threading.Lock(), threading.Barrier(4)
        thread = threading.Thread(target=secure.serve_forever, kwargs={"poll_interval": .05}, daemon=True)
        thread.start()
        self.addCleanup(secure.server_close)
        self.addCleanup(secure.shutdown)
        url = f"https://127.0.0.1:{secure.server_port}/tls.bin"
        trusted = {**os.environ, "CURL_CA_BUNDLE": str(cert)}
        untrusted = {**os.environ, "CURL_CA_BUNDLE": str(self.root / "not-a-trust-root")}
        failed = subprocess.run([str(XS), url], cwd=self.root, env=untrusted, capture_output=True, timeout=10)
        self.assertNotEqual(failed.returncode, 0)
        self.assertFalse((self.root / "tls.bin").exists())
        result = subprocess.run([str(XS), url], cwd=self.root, env=trusted, capture_output=True, timeout=20)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "tls.bin").read_bytes(), DATA)
        self.assertEqual(len(secure.requests), 5)

    def test_terminal_shows_current_and_overall_bars(self):
        master, slave = pty.openpty()
        self.addCleanup(os.close, master)
        process = subprocess.Popen(
            [str(XS), self.base + "/plain"], cwd=self.root, stdout=subprocess.DEVNULL,
            stderr=slave, env={**os.environ, "TERM": "xterm-256color"},
        )
        os.close(slave)
        screen = bytearray()
        while True:
            try:
                data = os.read(master, 65536)
                if not data:
                    break
                screen.extend(data)
            except OSError:
                break
        self.assertEqual(process.wait(timeout=10), 0, screen)
        self.assertIn("━".encode(), screen)
        self.assertIn(b"Total", screen)
        self.assertIn(b"100%", screen)


if __name__ == "__main__":
    unittest.main()
