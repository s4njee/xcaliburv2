"""Exercise SFTP v3 staging and no-replace publication against the inbox OpenSSH server."""

import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import threading


INIT, VERSION, OPEN, CLOSE, WRITE, RENAME = 1, 2, 3, 4, 6, 18
STATUS, HANDLE, EXTENDED = 101, 102, 200
WRITE_NEW = 2 | 8 | 32  # SSH_FXF_WRITE | SSH_FXF_CREAT | SSH_FXF_EXCL


def uint(value):
    return struct.pack(">I", value)


def take_uint(data):
    return struct.unpack(">I", data[:4])[0], data[4:]


def string(value):
    if isinstance(value, str):
        value = value.encode("utf-8")
    return uint(len(value)) + value


def take_string(data):
    length, rest = take_uint(data)
    if length > len(rest):
        raise RuntimeError("truncated SFTP string")
    return rest[:length], rest[length:]


class Server:
    def __init__(self, executable, folder):
        self.executable = executable
        self.folder = folder
        self.next_id = 0

    def __enter__(self):
        self.child = subprocess.Popen(
            [self.executable, "-e", "-d", self.folder],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            creationflags=subprocess.CREATE_NO_WINDOW,
        )
        self.deadline = threading.Timer(10, self.child.kill)
        self.deadline.daemon = True
        self.deadline.start()
        try:
            kind, payload = self.exchange(INIT, uint(3))
            version, payload = take_uint(payload)
            if kind != VERSION or version != 3:
                raise RuntimeError(f"expected SFTP v3, got packet {kind} with version {version}")
            self.extensions = {}
            while payload:
                name, payload = take_string(payload)
                value, payload = take_string(payload)
                self.extensions[name] = value
        except BaseException:
            self.__exit__(*sys.exc_info())
            raise
        return self

    def __exit__(self, kind, _error, _traceback):
        try:
            if kind is not None and self.child.poll() is None:
                self.child.kill()
            self.child.stdin.close()
            code = self.child.wait(timeout=10)
            if kind is None and code != 0:
                raise RuntimeError(f"sftp-server exited with {code}")
        finally:
            self.deadline.cancel()
            self.child.stdout.close()

    def exchange(self, kind, payload):
        self.child.stdin.write(uint(len(payload) + 1) + bytes([kind]) + payload)
        self.child.stdin.flush()
        header = self.child.stdout.read(4)
        if len(header) != 4:
            raise RuntimeError("sftp-server ended before replying")
        length, _ = take_uint(header)
        if not 1 <= length <= 65536:
            raise RuntimeError(f"invalid SFTP response length: {length}")
        packet = self.child.stdout.read(length)
        if len(packet) != length:
            raise RuntimeError("incomplete SFTP response")
        return packet[0], packet[1:]

    def request(self, kind, payload, expected):
        self.next_id += 1
        response, body = self.exchange(kind, uint(self.next_id) + payload)
        reply_id, body = take_uint(body)
        if response != expected or reply_id != self.next_id:
            raise RuntimeError(f"unexpected SFTP reply {response} for request {reply_id}")
        return body

    def status(self, kind, payload):
        code, _ = take_uint(self.request(kind, payload, STATUS))
        return code


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def main():
    executable = Path(os.environ["SystemRoot"]) / "System32" / "OpenSSH" / "sftp-server.exe"
    if not executable.is_file():
        raise SystemExit("The inbox OpenSSH SFTP subsystem is unavailable")
    with tempfile.TemporaryDirectory(prefix="xxplorer-sftp-") as temporary:
        root = Path(temporary)
        staged = ".xxpart-probe"
        occupied = "occupied.txt"
        published = "réponse finale.txt"
        content = b"staged SFTP payload\n"
        (root / occupied).write_bytes(b"existing payload\n")

        with Server(executable, root) as server:
            handle, _ = take_string(server.request(OPEN, string(staged) + uint(WRITE_NEW) + uint(0), HANDLE))
            require(server.status(WRITE, string(handle) + struct.pack(">Q", 0) + string(content)) == 0,
                    "the staged write failed")
            if b"fsync@openssh.com" in server.extensions:
                require(server.status(EXTENDED, string("fsync@openssh.com") + string(handle)) == 0,
                        "the advertised fsync failed")
                print("Server acknowledged fsync on the staged file")
            require(server.status(CLOSE, string(handle)) == 0, "the staged file could not be closed")

        require((root / staged).read_bytes() == content, "the first session lost the staged bytes")
        require(not (root / published).exists(), "the final name appeared before publication")
        with Server(executable, root) as server:
            refused = server.status(RENAME, string(staged) + string(occupied))
            require(refused != 0, "ordinary SFTP rename accepted an occupied destination")
            require((root / occupied).read_bytes() == b"existing payload\n", "the occupied file changed")
            require((root / staged).read_bytes() == content, "the refused rename changed the staged file")
            require(server.status(RENAME, string(staged) + string(published)) == 0,
                    "ordinary SFTP rename could not publish to a new name")

        require((root / published).read_bytes() == content, "the published bytes changed")
        require(not (root / staged).exists(), "the old staged name is still present")
        print(f"SFTP v3 preserved the occupied name (status {refused}) and published the staged bytes in a new session")


if __name__ == "__main__":
    main()
