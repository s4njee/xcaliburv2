#!/usr/bin/env python3
"""Announce a made-up computer on this network, as another machine would, for tests (WIN-N06).

announce-computer.py NAME

It offers SFTP at port 2022 and SMB, at an address that nothing has. It answers searches until its
standard input ends, then takes everything back.
"""

import socket
import struct
import sys
import threading
import time

GROUP = ("224.0.0.251", 5353)
HOST = ["xx-made-up", "local"]
ADDRESS = "10.9.8.7"
SERVICES = [(["_sftp-ssh", "_tcp", "local"], 2022), (["_smb", "_tcp", "local"], 445)]


def name(parts):
    encoded = [part.encode() for part in parts]
    return b"".join(bytes([len(part)]) + part for part in encoded) + b"\0"


def record(owner, kind, data, seconds, shared=False):
    # The top bit says that this replaces what was known.
    return name(owner) + struct.pack(">HHIH", kind, 1 if shared else 0x8001, seconds, len(data)) + data


def announcement(who, seconds):
    records = [record(HOST, 1, socket.inet_aton(ADDRESS), seconds)]
    for service, port in SERVICES:
        mine = [who, *service]
        records += [
            record(service, 12, name(mine), seconds, shared=True),
            record(mine, 33, struct.pack(">HHH", 0, 0, port) + name(HOST), seconds),
            record(mine, 16, b"\0", seconds),
        ]
    return struct.pack(">HHHHHH", 0, 0x8400, 0, len(records), 0, 0) + b"".join(records)


who = sys.argv[1]
here = socket.gethostbyname(socket.gethostname())
line = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
line.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
line.bind(("", GROUP[1]))
line.setsockopt(
    socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, socket.inet_aton(GROUP[0]) + socket.inet_aton(here)
)
line.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(here))
line.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_LOOP, 1)
line.settimeout(0.2)

ended = threading.Event()
threading.Thread(target=lambda: (sys.stdin.read(), ended.set()), daemon=True).start()
asked = [name(service) for service, _ in SERVICES] + [name(HOST)]
line.sendto(announcement(who, 4500), GROUP)
print(f"{who} is announced from {here}", flush=True)
while not ended.is_set():
    try:
        packet = line.recv(9000)
    except socket.timeout:
        continue
    question = not packet[2] & 0x80
    if question and any(wanted in packet.lower() for wanted in asked):
        line.sendto(announcement(who, 4500), GROUP)
for _ in range(2):
    line.sendto(announcement(who, 0), GROUP)
    time.sleep(0.1)
print(f"{who} is gone", flush=True)
