#!/usr/bin/env python3
"""Write RAR 5 test archives (there's no free RAR writer): stored files, optionally AES-256
encrypted as the RAR 5.0 technote describes, or one file split over volumes. `unrar` and
7-Zip accept them. Needs the `cryptography` module for `enc`.

    make-rar5.py enc OUT.rar PASSWORD NAME=TEXT...
    make-rar5.py split OUT_STEM N NAME SIZE      # OUT_STEM.part1.rar … partN.rar
"""
import struct, zlib, hashlib, os, sys
def vint(v):
    out=b''
    while True:
        b=v&0x7f; v>>=7
        if v: out+=bytes([b|0x80])
        else: return out+bytes([b])
def header(body):
    sized=vint(len(body))+body
    return struct.pack('<I',zlib.crc32(sized))+sized
SIG=b'Rar!\x1a\x07\x01\x00'
def main_hdr(volume=False, number=None):
    flags=(1 if volume else 0)|(2 if number is not None else 0)
    body=vint(1)+vint(0)+vint(flags)
    if number is not None: body+=vint(number)
    return header(body)
def end_hdr(more=False):
    return header(vint(5)+vint(0)+vint(1 if more else 0))
def kdf(pw,salt,lg):
    n=1<<lg
    return (hashlib.pbkdf2_hmac('sha256',pw,salt,n), hashlib.pbkdf2_hmac('sha256',pw,salt,n+16), hashlib.pbkdf2_hmac('sha256',pw,salt,n+32))
def file_hdr(name, data_len, unpacked, crc, hflags_extra=0, extra=b'', is_dir=False):
    hflags=0x0002 if not is_dir else 0
    if extra: hflags|=0x0001
    hflags|=hflags_extra
    body=vint(2)+vint(hflags)
    if extra: body+=vint(len(extra))
    if not is_dir: body+=vint(data_len)
    fflags=1 if is_dir else 4
    body+=vint(fflags)+vint(unpacked)+vint(0o40755 if is_dir else 0o100644)
    if not is_dir: body+=struct.pack('<I',crc)
    body+=vint(0)+vint(1)+vint(len(name))+name+extra
    return header(body)
def encrypted(files, pw, lg=15):
    from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes
    out=SIG+main_hdr()
    for name,data in files:
        salt=os.urandom(16); iv=os.urandom(16)
        key,hk,pc=kdf(pw,salt,lg)
        check=bytearray(8)
        for i in range(32): check[i%8]^=pc[i]
        check=bytes(check)
        rec=vint(0)+vint(1)+bytes([lg])+salt+iv+check+hashlib.sha256(check).digest()[:4]
        extra=vint(len(vint(1)+rec))+vint(1)+rec
        pad=data+b'\0'*((-len(data))%16)
        enc=Cipher(algorithms.AES(key),modes.CBC(iv)).encryptor()
        ct=enc.update(pad)+enc.finalize()
        out+=file_hdr(name.encode(),len(ct),len(data),zlib.crc32(data),extra=extra)+ct
    return out+end_hdr()
def volumes(name, data, n):
    size=-(-len(data)//n); parts=[data[i*size:(i+1)*size] for i in range(n)]
    vols=[]
    for i,p in enumerate(parts):
        f=(0x0008 if i>0 else 0)|(0x0010 if i<n-1 else 0)
        crc=zlib.crc32(data) if i==n-1 else zlib.crc32(p)
        v=SIG+main_hdr(True, i if i>0 else None)+file_hdr(name.encode(),len(p),len(data),crc,hflags_extra=f)+p+end_hdr(i<n-1)
        vols.append(v)
    return vols

mode = sys.argv[1]
if mode == "enc":
    out, pw = sys.argv[2], sys.argv[3].encode()
    files = [(a.split("=", 1)[0], a.split("=", 1)[1].encode()) for a in sys.argv[4:]]
    open(out, "wb").write(encrypted(files, pw))
elif mode == "split":
    stem, n, name, size = sys.argv[2], int(sys.argv[3]), sys.argv[4], int(sys.argv[5])
    data = bytes(i % 251 for i in range(size))
    for i, v in enumerate(volumes(name, data, n)):
        open(f"{stem}.part{i + 1}.rar", "wb").write(v)
