# Cryptography in xs-rs

This document covers what protects an xs-rs transfer today, what each layer does and does not guarantee, and where post-quantum cryptography stands for each layer. Written 2026-12-08.

The ideas for changing any of this are in [backlog-crypto.md](../backlog-crypto.md).

## 1. The short version

- **On rs/p2, xs-rs implements no cryptography of its own.** ssh provides confidentiality, integrity on the wire and authentication. xs-rs starts `ssh` (or whatever `-e` names) and speaks its protocol through the pipe.
- **The key exchange is already post-quantum on every lab host measured.** freya, neo and orion all negotiate `mlkem768x25519-sha256`, a hybrid of ML-KEM-768 and X25519. That is OpenSSH's default since 10.0. A recorded session cannot be decrypted later by a quantum computer unless both halves of the hybrid break.
- **Authentication is still classical.** Host and user keys are Ed25519. A future quantum computer could forge them, but only during a live connection. That is a smaller and later risk than recorded traffic.
- **ssh picks ChaCha20-Poly1305 everywhere, even where AES-GCM is 3× cheaper.** OpenSSH lists ChaCha20 first, so the client's preference wins on hosts with AES hardware too: freya, and the Pi 5 (neo). At 1 GbE that costs CPU, not time: E3f measured AES-128-GCM at the same wall time within 2%, with 10–15% less CPU.
- **The iroh transport on `features/f1-zfs-journal` is not post-quantum yet.** Its TLS 1.3 comes from rustls with the `ring` provider, which offers only X25519, P-256 and P-384. Switching iroh to `aws-lc-rs`, which offers X25519MLKEM768 first, is assigned to the session working on that branch. `--direct` (F9, in progress there) sends its key inside ssh, so it inherits ssh's post-quantum exchange.
- **The checksums inside the protocol are XXH3, which is not a cryptographic hash.** They catch bugs, bad memory and a bad decompressor, not an attacker. ssh's MAC covers the wire. Nothing stops a person who can write files into the source tree from building a collision on purpose.
- **`--install` checks downloads against SHA-256 sums over HTTPS. There is no signature.** The sums come from the same place as the binary, so they prove the file arrived intact, not that the release is genuine.

## 2. Where cryptography and checksums sit

| Layer | What | Algorithm | Code | Protects against |
|---|---|---|---|---|
| Transport | Key exchange, encryption, MAC | Whatever ssh negotiates. Measured: `mlkem768x25519-sha256`, `chacha20-poly1305@openssh.com` | `remote.rs` starts `-e`, else `$XSYNC_RSH`, else `$RSYNC_RSH`, else `ssh` | Eavesdropping and tampering on the network |
| Transport | Server identity | ssh host keys, `known_hosts`. Measured: `ssh-ed25519` | ssh | Connecting to the wrong machine |
| Transport | User identity | ssh keys, agent, password | ssh | Someone else using the remote account |
| Frames | Each DATA frame | XXH3-64 of the records, checked after decompression | `transfer/sender.rs` `flush_data`, `transfer/receiver/data.rs` `decode_data` | Engine bugs, a bad decompressor, bad RAM. Fails with "data corruption detected in transfer stream" |
| Delta | Block matching | 32-bit rolling weak sum (rsync's), then XXH3-64 per block | `delta.rs` `weak_sum`, `roll` | Accidental block mismatches |
| Delta | Basis block reread | XXH3-64 of the block against its signature | `delta.rs` | The basis changing under the receiver |
| Delta | Reconstructed file | XXH3-128 of the whole source, sent in DELTA_END | `delta.rs`, `delta_verify_fd` | A delta that built the wrong file |
| Resume | Kept prefix | XXH3-128 on both ends | `resume.rs` | Resuming onto a prefix that differs |
| `-c` | Whole file | XXH3-128 | `scan.rs` `file_sum` | Changes that keep size and mtime |
| xattrs | Large values sent ahead | XXH3-64 | `xattr.rs` | A stream id pointing at the wrong value |
| App protocol | Fingerprints and guards | `xxh3-128` | `docs/app-protocol.md` (C++ engine contract) | Acting on a file that changed since it was shown |
| Install | Downloaded binary | HTTPS (`curl --proto =https`), then SHA-256 against the release's `SHA256SUMS` | `remote.rs` `download`, `hex_sha256` | Corrupt or truncated downloads |
| Build | Vendored zstd and xxHash archives | SHA-256 | release build (R-03) | Swapped source archives |
| Lab | Staged binaries | SHA-256, checked on each host | `benchmarks/lab/stage.py` | Measuring a different build |

On rs/p2 the build links only zstd and xxHash, through FFI. There are no crates.io dependencies and no crypto library.

Branch `features/f1-zfs-journal` adds the following. It is described at 5d201228; F9 is in commits b28d8070 and 4cfdadc5, not pushed yet.

| Layer | What | Algorithm | Code | Protects against |
|---|---|---|---|---|
| iroh/QUIC (F8) | Key exchange, encryption | TLS 1.3 from rustls 0.23.46 with the `ring` provider: X25519, P-256 or P-384 (**classical**), then AES-GCM or ChaCha20-Poly1305 | `rs/xs-helper`, iroh 1.4.1 | Eavesdropping, tampering, the relay reading traffic |
| iroh/QUIC | Machine identity | Ed25519 key (`~/.config/xs-helper/secret.key`). The 64-hex ID is the public key. `listen --allow ID` is the allowlist. | `rs/xs-helper` | Anyone not on the allowlist connecting |
| `XS_HELPER_TCP=aes` | Data streams on TCP beside iroh | AES-256-GCM, keyed per transfer over the iroh connection | `rs/xs-helper` | As iroh, for the data. `XS_HELPER_TCP=plain` has **no encryption** |
| `xs-blast` | UDP bulk prototype, rate-based with RaptorQ repair | AES-256-GCM via ring over 64 KiB units, with a pre-shared `XS_BLAST_KEY`; nonce = sequence number, AAD = session id | `rs/xs-blast` | Tampering and reading, given a secret key |
| `--direct` (F9) | Data on TCP beside ssh: one connection per sending worker (`-j`, 8 by default, at most 16) | AES-256-GCM via ring. The server makes a fresh 256-bit key per transfer (ring `SystemRandom`) and sends it inside ssh (DIRECT_OFFER, frame 67). Each connection sends its index in clear, then a sealed hello, and gets a sealed ack. The nonce is direction, stream index, two zero bytes and a 64-bit counter starting at 1. Records are at most 256 KiB, and a sealed end record stops truncation. Feature bit `DIRECT_TCP` (1<<49), offered only when `SSH_CONNECTION` gives the server an address. Any failure keeps the data on ssh. | `rs/xs-rs/src/direct.rs` | Eavesdropping, injection, truncation, a stranger on the port |

## 3. The transport: ssh

xs-rs runs the remote end as `ssh HOST xs-rs --server …`, or with rsync's `-e` and `--rsync-path`. Everything ssh offers comes with it:

- the key exchange, ciphers and MACs ssh negotiates;
- host-key checking, `known_hosts`, certificates;
- agents, FIDO2 (`sk-ssh-ed25519`) keys, `ProxyJump`, `ControlMaster`.

The C++ app protocol's askpass broker (G-06) brings host-key prompts and password prompts to the GUI without xs-rs ever seeing a secret.

To choose a cipher today, pass it through `-e`:

```bash
xs-rs -a -e 'ssh -c aes128-gcm@openssh.com' src/ host:dst/
```

or set it per host in `~/.ssh/config`. The lab forces `chacha20-poly1305@openssh.com` on the A53 runs (`benchmarks/lab/README.md`).

### What the lab negotiates

Measured 2026-12-08 from freya with `ssh -v`:

| Host | Machine | OpenSSH | Key exchange | Cipher | Host key |
|---|---|---|---|---|---|
| freya | Ryzen 9 7900X | 10.6p2 | `mlkem768x25519-sha256` (to itself) | `chacha20-poly1305` | `ssh-ed25519` |
| neo | Raspberry Pi 5 (A76, ARMv8 crypto) | 10.0p2, Debian 13 | `mlkem768x25519-sha256` | `chacha20-poly1305` | `ssh-ed25519` |
| orion | Raspberry Pi 4 (A72, no crypto extensions) | 10.0p2, Debian 13 | `mlkem768x25519-sha256` | `chacha20-poly1305` | `ssh-ed25519` |
| Mac (mbp-3) | | not reached | | | |
| mars | | not reached (no host key accepted) | | | |

freya's OpenSSH 10.6 also offers:

- `mlkem768nistp256-sha256`;
- the hybrid key types `ssh-mldsa44-ed25519` and `ssh-mldsa44-ed25519-cert`.

Debian 13's 10.0 offers neither of the key types, so a PQ host key cannot be used between freya and the Pis yet.

### Cipher cost

Measured 2026-12-08: `openssl speed -evp` on one core, 16 KiB buffers. XXH3 is from `xxhsum -b` on 100 KB buffers. All figures are GB/s.

| Host | AES-128-GCM | ChaCha20-Poly1305 | SHA-256 | BLAKE2s | XXH3-64 |
|---|---|---|---|---|---|
| freya (AVX-512, VAES, SHA-NI) | 16.2 | 5.6 | 2.46 | 0.55 | 68.8 |
| neo (Pi 5) | 2.22 | 0.71 | 1.51 | 0.35 | |
| orion (Pi 4) | 0.058 | 0.27 | 0.14 | 0.16 | |

What that means at line rate:

- **neo at 1 GbE (118 MB/s).** ChaCha20 costs about 17% of a core, and AES-GCM would cost about 5%. That only matters when the four cores are busy, which is the case PI-4 and PI-9 describe.
- **freya at 10 GbE (1.25 GB/s).** ChaCha20 costs about 22% of a core, against 8% for AES-GCM. The C++ lab found AES-GCM 1.4–1.7× faster end to end at 10 GbE, with ssh's single stream as the ceiling (HANDOFF.md).
- **A Pi 4 or a Pi Zero 2 W (no AES instructions).** ChaCha20 is the right choice, 4.6× cheaper than AES-GCM.
- **E3f-ciphers.** It ran with the C++ xs, freya↔neo over 1 GbE, on `mixed-bimodal` and `mixed-threshold`, with 40 valid blocks. Its results are in the main checkout's working tree, not yet committed; the copy on rs/p2 has none.
  - With AES-128-GCM or AES-256-GCM in place of ChaCha20, wall time was within 2% (equivalent at the 3% margin).
  - Total CPU was 10–15% lower.
  - rsync's CPU fell further with AES-128 (0.29–0.44 of xs's against 0.41–0.50 with ChaCha20).

  At 1 GbE the cipher costs CPU, not time, which confirms H12 for this pair. xs-rs has not been measured.
- **Transports on the features branch.**
  - `--direct` from freya to neo at 1 GbE (512 MiB, 2026-12-08) ran at 113 MB/s on both push and pull, against 107–113 MB/s for ssh. Both are at line rate, so this shows the sealing costs nothing visible at 1 GbE, not how much faster it is. There is no 10 GbE figure yet.
  - Between the Mac and mars on the direct cable (8 × 256 MiB, from the iroh branch's notes):

    | Transport | Push | Pull |
    |---|---|---|
    | ssh | 365–374 MB/s | 396–693 MB/s |
    | iroh QUIC | 32–97 MB/s | 52–91 MB/s |
    | iroh control, data on TCP (`XS_HELPER_TCP=aes` or `plain`) | 380–383 MB/s | 710–718 MB/s |

    QUIC is CPU-bound there, at about 33 µs per packet in iroh's UDP path on macOS. `aes` and `plain` ran at the same speed, because each stream seals on its own core: on hosts with AES hardware, the per-stream AEAD is not what limits these transports.
- **QUIC on a Pi 4.** The lab3 writeup measured one iroh/QUIC connection from a Pi 4 at 24–28 MB/s, against 72–89 MB/s for ssh with ChaCha20. Without AES hardware, the per-packet cipher and the UDP path are the limit. A QUIC or TLS transport there must choose ChaCha20.

The one-time cost of the post-quantum key exchange does not matter at these scales:

- ML-KEM-768 takes microseconds;
- it adds about 2.3 KB to the handshake;
- that is lost in ssh's own round trips.

## 4. The checksums inside the protocol

Every hash xs-rs computes itself is XXH3, from the C xxHash library: XXH3-64 for frames and blocks, XXH3-128 for whole files.

The choice is fixed by the wire. XXH3 with seed 0 is part of protocol v4 (xs-wire, rs/HANDOFF.md), so changing a hash is a protocol change. Byte-exact interop with the C++ xs was the original constraint. Only xs-rs is developed now, so a new HELLO feature bit, or a protocol version, is enough.

XXH3 fits the job it has:

- it runs at memory speed (68 GB/s in cache on freya, 28× SHA-256);
- it catches random corruption with overwhelming probability.

What it does not do:

- **Resist deliberate collisions.** XXH3 with a known seed is not designed to. Someone who can write into the source tree can build two different files with the same XXH3-128.
- **Make `-c` safe against tampering.** `-c` could then leave a changed file alone. A delta could also rebuild a file that still passes the DELTA_END check while differing from the source.
- **Protect confidentiality.** A collision can make a copy wrong. It cannot leak data.
- **Make a security boundary.** For a copy between machines the user owns, this does not matter. It does matter for anything that trusts a hash as an identity: a deduplicating store (F6), a verify that should detect tampering rather than rot (F5), or a destination on an untrusted host (F7).

rsync is in the same class. Since 3.2 it negotiates xxh128, xxh3, xxh64 or MD5 for these checksums, and MD5 is broken for collisions too.

The DATA frame check is a second pass over every byte, and backlog-optimize C3 asks whether it can be cheaper.

- **What ssh covers.** ssh's MAC covers the bytes in transit.
- **What the frame check adds.** It is the only check that runs after decompression, on the bytes that are about to be written.
- **What happens next.** C3 measures before anything changes.

## 5. Installing and building

`xs-rs --install HOST` (and the remote lookup that offers it) finds a binary in this order:

1. a release directory;
2. this binary, when it is static and the platform matches;
3. the GitHub release of this version;
4. this binary on the same platform.

A download:

1. is fetched with `curl -fsSL --proto =https`;
2. is checked against the `SHA256SUMS` of the same release, using `sha256sum`, else `shasum -a 256`;
3. is refused on a mismatch, which is never worked around;
4. runs on the remote before it is renamed into place.

The gaps:

- **No signature.** `SHA256SUMS` comes from the same release as the binary. Whoever can replace one can replace both. The sums prove the download is intact, not that the release is genuine.
- **The URL override drops HTTPS.** `$XSYNC_RELEASE_URL` exists for mirrors and tests, and with it set `--proto =https` is not passed.
- **It needs a tool on the PATH.** The hash comes from `sha256sum` or `shasum`. If neither runs, the install fails.

The release build pins the zstd and xxHash archives by SHA-256 (rs/backlog.md, R-03).

## 6. What is not protected today

| Risk | Today | Where it would be addressed |
|---|---|---|
| A destination host that should not read the data | The receiver writes plain files. ssh protects only the wire. | F7, encryption at rest |
| A source file built to collide with XXH3 | `-c`, delta and resume trust XXH3 | backlog-crypto K6, K7 |
| A malicious peer sending crafted frames | Decoders check lengths and ids, and payloads are capped at 1 GiB. No fuzzing yet. | backlog-crypto K27–K29 |
| A tampered release | HTTPS plus same-origin sums | backlog-crypto K20–K23 |
| A quantum adversary recording traffic now | Hybrid ML-KEM on every measured ssh pair. OpenSSH before 9.0 would fall back to X25519. | Covered for ssh on these hosts. backlog-crypto K3 shows it per run. |
| The same, over iroh (branch) | X25519 only: rustls with `ring` | backlog-crypto K12, assigned to the session working on `features/f1-zfs-journal` |
| File data in clear (branch) | `XS_HELPER_TCP=plain` sends data unencrypted by design, for trusted networks | backlog-crypto K39 |
| A quantum adversary forging host keys later | Ed25519 host and user keys | backlog-crypto K31 |
| The cipher costing the Pi CPU it needs elsewhere | ChaCha20 on all pairs | backlog-crypto K1, K2; backlog-optimize C8 |

## 7. Post-quantum

### 7.1 What a quantum computer would break

A cryptographically relevant quantum computer (CRQC) running Shor's algorithm would break:

- RSA;
- finite-field Diffie-Hellman;
- every elliptic-curve scheme: X25519, ECDH, ECDSA, Ed25519.

Grover's algorithm roughly halves the security of symmetric keys and hashes against brute force, and parallelises badly. AES-128 is still in NIST's lowest PQ category, and 256-bit keys such as ChaCha20's and AES-256's leave plenty of margin. SHA-256 holds up for the uses here.

Two threats follow, with different urgency:

- **Harvest now, decrypt later.** Traffic recorded today is decrypted once a CRQC exists. Only the key exchange matters here, and it matters now for anything that must stay secret for years.
- **Forgery.** A CRQC forges a signature or a host key, but only for a connection made after it exists. Authentication can migrate later, as long as it migrates before then.

### 7.2 The standards

| Standard | What | Status |
|---|---|---|
| FIPS 203 ML-KEM (Kyber) | Key encapsulation | Final, August 2024 |
| FIPS 204 ML-DSA (Dilithium) | Signatures | Final, August 2024 |
| FIPS 205 SLH-DSA (SPHINCS+) | Hash-based signatures, stateless | Final, August 2024 |
| FN-DSA (Falcon) | Compact signatures | FIPS 206 in draft |
| HQC | A second KEM on different maths, as a backup to ML-KEM | Selected March 2025 |
| LMS, XMSS (SP 800-208) | Hash-based signatures, stateful | Final. Suited to firmware and release signing |
| NIST IR 8547 | Transition timeline: RSA and ECC deprecated after 2030, disallowed after 2035 | Draft |

In deployed protocols the pattern is **hybrid**: a classical exchange and a PQ one, both fed into the key. A break of either alone does not break the session. Deployments:

| Deployment | Hybrid | Since |
|---|---|---|
| OpenSSH | `sntrup761x25519-sha512` default | 9.0 (2022) |
| OpenSSH | `mlkem768x25519-sha256` default | 10.0 (2025) |
| OpenSSH | warns when a session is not PQ | 10.1 |
| TLS 1.3 | `X25519MLKEM768` | Browsers, Cloudflare, OpenSSL 3.5 and rustls by default |

### 7.3 Sizes

| Scheme | Public key (bytes) | Ciphertext or signature (bytes) | Notes |
|---|---|---|---|
| X25519 | 32 | 32 | Classical |
| ML-KEM-768 | 1,184 | 1,088 | The default PQ KEM everywhere |
| sntrup761 | 1,158 | 1,039 | OpenSSH's first PQ hybrid |
| Classic McEliece 348864 | 261,120 | 96 | Conservative maths, huge keys |
| Ed25519 | 32 | 64 | Classical |
| ML-DSA-44 | 1,312 | 2,420 | Paired with Ed25519 in OpenSSH 10.6's `ssh-mldsa44-ed25519` |
| ML-DSA-65 | 1,952 | 3,309 | |
| FN-DSA-512 | 897 | about 666 | Small. Signing needs careful floating point |
| SLH-DSA-128s | 32 | 7,856 | Hash-based only; slow to sign. A good fit for releases. |

### 7.4 The options, job by job

xs-rs needs post-quantum cryptography for four jobs. Each has a few realistic options.

#### Agreeing a session key (transports)

| Option | How | For | Against | Verdict |
|---|---|---|---|---|
| **Hybrid ML-KEM-768 + X25519** | `mlkem768x25519-sha256` in ssh, `X25519MLKEM768` in TLS 1.3 | The default in OpenSSH 10, browsers, OpenSSL 3.5 and rustls. Safe if either half holds. About 2.3 KB extra per handshake. | Not supported before OpenSSH 9.9 or OpenSSL 3.5 | **Use this.** |
| Hybrid sntrup761 + X25519 | `sntrup761x25519-sha512` in ssh | OpenSSH's default from 9.0 to 9.9, so it reaches older hosts | Not a NIST standard. OpenSSH-only. | Accept as a fallback for older hosts |
| Hybrid ML-KEM-768 + NIST P-256 | `mlkem768nistp256-sha256`, `SecP256r1MLKEM768` | For FIPS-only environments | No benefit here | Don't choose it; accept it if offered |
| ML-KEM alone (768 or 1024) | Pure PQ | Smaller and simpler | If ML-KEM is broken, nothing is left. No mainstream protocol defaults to it. | No |
| Classic McEliece, HQC | Different maths from ML-KEM | Diversity, if lattices fall | McEliece keys are 261 KB. HQC isn't standardised yet. | Watch (K33) |
| A pre-shared key delivered over a PQ channel | ssh (already hybrid) carries a fresh symmetric key; data uses only an AEAD | No PQ code in xs-rs at all. Quantum-safe as long as the delivering channel is. | Needs a channel first | **Use this for F9** (K9) |

#### Proving identity (hosts, servers, peers)

| Option | For | Against | Verdict |
|---|---|---|---|
| Ed25519 (today) | Small, fast, everywhere | Forgeable once a CRQC exists | Keep until hybrids ship everywhere |
| **Hybrid ML-DSA-44 + Ed25519** (`ssh-mldsa44-ed25519`) | Safe if either half holds. Offered by OpenSSH 10.6. | 1.3 KB keys and 2.4 KB signatures. Not in Debian 13's OpenSSH 10.0. | **Move to this** as hosts gain it (K31) |
| ML-DSA alone | Smaller than a hybrid | Single point of failure | No |
| FN-DSA (Falcon) | Smallest PQ signatures | Not final. Hard to implement safely (floating point, side channels). | Watch |
| SLH-DSA | Rests only on hash functions | 8–17 KB signatures. Slow to sign. | Wrong for handshakes |

#### Signing releases

| Option | For | Against | Verdict |
|---|---|---|---|
| **SLH-DSA-128s** | Rests only on SHA-256, the most conservative choice. Size and signing speed don't matter for a release. | Few tools yet | **First choice** (K20) |
| Ed25519 + ML-DSA-65, two signatures | Works with minisign or Sigstore now; PQ half added beside it | Two keys to guard | Good fallback |
| LMS or XMSS | Standard (SP 800-208), tiny verify code | Stateful: reusing a state breaks the key. Dangerous in CI. | No |

#### Encrypting data at rest

| Option | For | Against | Verdict |
|---|---|---|---|
| **A 256-bit symmetric key per file, wrapped with hybrid ML-KEM-768 + X25519** | Contents need only an AEAD, which Grover barely touches. The wrap is the only public-key part, and it's hybrid. age supports this kind of recipient. | About 1 KB per header | **Use this** (K15, K16) |
| A passphrase and a memory-hard KDF (Argon2id or scrypt) | No public-key cryptography, so nothing for Shor to break | Only as strong as the passphrase. Hard to share with a second recipient. | Offer it as a second recipient type |
| Classical wrap (X25519 or RSA) | Simple | Harvest now, decrypt later applies to every backup ever written | No |

### 7.5 Where xs-rs stands, layer by layer

| Layer | Quantum exposure | Status on the lab | What to do |
|---|---|---|---|
| ssh key exchange | Harvest now, decrypt later | **Hybrid PQ** (`mlkem768x25519-sha256`) on freya, neo, orion | Show the negotiated exchange and offer `--require-pq` (K3, K4). Check the Mac. |
| ssh ciphers | Grover only | ChaCha20, 256-bit key | Nothing for PQ. AES-128-GCM is also acceptable. |
| ssh host and user keys | Forgery after a CRQC exists | Ed25519 | Move to `ssh-mldsa44-ed25519` once every host runs OpenSSH 10.6 or later (K31). xs-rs needs no change. |
| XXH3 checksums | None: they were never cryptographic | | Use a cryptographic hash where a hash must resist an attacker (K6, K7) |
| SHA-256 install checks | Grover only; fine | | Add signatures, PQ or hybrid from the start (K20) |
| F8 iroh/QUIC | Harvest now, decrypt later (key exchange); forgery (Ed25519 IDs) | On branch `features/f1-zfs-journal`: **classical** X25519 (rustls with `ring`) | Build iroh with `tls-aws-lc-rs` so X25519MLKEM768 is offered first, and offer a way to require it. Assigned to the session working on that branch (K12). Plan hybrid identities (K13). |
| `XS_HELPER_TCP=aes` | Inherits iroh's key exchange | Classical, until K12 | Nothing more: fixed by K12 |
| F9 `--direct` | Inherits ssh's key exchange, since the key travels inside ssh | In progress on that branch: AES-256-GCM, key sent over ssh | Nothing for PQ. Keep the key inside ssh (K9). |
| `xs-blast` | None from Shor: pre-shared symmetric key | ring AES-256-GCM | Move to the chosen library (K8) |
| F10 server | Key exchange and identities as F8 or TLS | Planned | As F8 |
| F7 encryption at rest | The longest-lived ciphertext there is | Planned | Symmetric content encryption with 256-bit keys. Wrap keys with hybrid ML-KEM-768 + X25519 from day one (K15, K16). |

### 7.6 How xs-rs does post-quantum

**The principle: xs-rs delegates.** The project writes no post-quantum code and no cryptography of its own. It gets post-quantum security from the layer that carries its bytes, and it chooses that layer so the security is there. Then the parts that need the most care, a correct ML-KEM and a constant-time X25519, come from OpenSSH and, later, one reviewed library (K8), not from this repository.

**Today, a transfer over ssh is post-quantum like this:**

1. xs-rs starts `ssh HOST xs-rs --server …`, or the command `-e` names.
2. ssh's key exchange runs `mlkem768x25519-sha256`. The session key comes from both an ML-KEM-768 encapsulation and an X25519 exchange, hashed together with SHA-256. Recovering it needs both broken.
3. Every byte of the xs-wire protocol then travels under ChaCha20-Poly1305 (or AES-GCM with K1), keyed from that session key. Both ciphers are symmetric, so Grover's algorithm only halves their key strength. A 256-bit key keeps 128 bits of security, and even AES-128 is still in NIST's lowest post-quantum category.
4. The XXH3 checksums inside the protocol play no part in confidentiality, so they need no post-quantum replacement.

So a recording of today's traffic between freya, neo and orion stays secret even against a future quantum computer.

The guarantee holds only as far as two conditions:

- **Both ends run OpenSSH 9.0 or later.** Older peers fall back to classical X25519 without saying so. K3 reports the exchange that was used, and K4 (`--require-pq`) turns that fallback into an error.
- **Authentication stays classical.** The connection is proved with Ed25519 host and user keys. That cannot be attacked after the fact, only during a live connection once a CRQC exists, and moving to `ssh-mldsa44-ed25519` keys (K31) needs no change in xs-rs.

**The branches and planned work keep the same shape:**

| Path | How it gets post-quantum security | State | Items |
|---|---|---|---|
| F9 `--direct` | The data key is sent inside the hybrid-PQ ssh session. The data connections then use only an AEAD. No PQ handshake of its own. | In progress on `features/f1-zfs-journal` | K9, K10 |
| F8 iroh/QUIC, `XS_HELPER_TCP=aes`, F10 server | TLS 1.3 with `X25519MLKEM768`, from rustls with `aws-lc-rs` in place of `ring`, and a way to require it. Ed25519 identities until hybrid identities exist. | Assigned to the session working on `features/f1-zfs-journal`. Classical until it lands. | K12, K13 |
| F7 encryption at rest | Per-file 256-bit symmetric keys. Key headers wrapped to recipients with hybrid ML-KEM-768 + X25519 from the first version, since this ciphertext lives the longest. | Planned | K15, K16 |
| Releases | SLH-DSA, or Ed25519 + ML-DSA, on `SHA256SUMS`. The public key is compiled into xs-rs. | Planned | K20 |
| Integrity checks | XXH3 for corruption. Where a hash must resist an attacker, BLAKE3 or SHA-256, whose 256-bit output keeps a comfortable margin against quantum search. | XXH3 only today | K6 |

**The rules that follow from it:**

1. **Hybrid, never PQ-only, never classical-only** for any new key exchange or long-lived key.
2. **Algorithms are named in xs-wire's HELLO feature bits** (K32), so replacing one is a new bit, not a new protocol.
3. **The inventory in §7.5 is kept current** by every PR that adds a key, signature or stored ciphertext (K30).
4. **What to do first:** make today's PQ visible and enforceable (K3, K4). Then build F7 and the new transports the hybrid way from the start. Move authentication (K31, K20) as the operating systems ship hybrid keys.

## 8. Rules for new cryptographic code

- **No home-made primitives or protocols.** Use TLS 1.3, ssh, age, or a reviewed library's AEAD and KEM. Write the framing, not the cryptography.
- **One crypto library, chosen once** (backlog-crypto K8).
  - rs/p2 has no crates.io dependencies.
  - `features/f1-zfs-journal` uses `ring` (xs-blast, xs-helper, and `--direct` in progress) and rustls through iroh.
  - The user prefers a larger, well-reviewed library to `ring`, and the recommendation is rustls with `aws-lc-rs`: FIPS-validated, with ML-KEM, and rustls's own default. `ring` has no ML-KEM.
- **Hybrid key exchange for anything new.**
- **Algorithms are negotiated, not hardwired.** In xs-wire that means HELLO feature bits that name the suite. That way the next change is a new bit, not a new protocol version, and the C++ peer simply never sets it.
- **Never clear text by default, never unauthenticated.** A new transport refuses to run without a proven key. Plain TCP is not an option.
- **Keep XXH3 for corruption checks.** A cryptographic hash goes only where a hash stands in for trust.
- **Secrets never reach argv, the environment or a log** (as G-06 already does for passwords). Wipe them when done.

## 9. Checking a host

Which key exchange and cipher a connection uses:

```bash
ssh -v HOST true 2>&1 | grep -E 'kex: algorithm|cipher:'
```

What the local client supports:

```bash
ssh -Q kex; ssh -Q cipher; ssh -Q key
```

What it would offer to a host, after `~/.ssh/config`:

```bash
ssh -G HOST | grep -E '^(kexalgorithms|ciphers|hostkeyalgorithms) '
```

Whether a Linux host has AES and SHA instructions:

```bash
grep -m1 -owE 'aes|vaes|sha_ni|pmull|sha2' /proc/cpuinfo | sort -u
```

Cipher and hash speed on one core:

```bash
openssl speed -seconds 1 -bytes 16384 -evp aes-128-gcm; openssl speed -seconds 1 -bytes 16384 -evp chacha20-poly1305
```
