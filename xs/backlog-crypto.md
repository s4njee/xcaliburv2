# xs-rs cryptography backlog

This is the list of cryptography and security ideas to explore for xs-rs: transport choices, hashes, keys, encryption at rest, release signing, hardening against a hostile peer, and the post-quantum migration. Written 2026-12-08.

It is a list of candidates to choose from, not a plan. What exists today, the measurements and the post-quantum background are in [docs/crypto.md](docs/crypto.md). Read that first.

| Document | What it covers |
|---|---|
| [docs/crypto.md](docs/crypto.md) | The crypto stack today, what each layer guarantees, and the post-quantum state |
| [backlog-features.md](backlog-features.md) | The large features several of these items serve: F5 verify, F6 store, F7 encryption at rest, F8 iroh, F9 direct TCP, F10 server, F11 remote to remote, F12 object storage |
| [backlog-optimize.md](backlog-optimize.md) | C3 (the XXH3 frame check) and C8 (the ssh cipher) overlap with K5 and K1 here |
| [rs/backlog.md](rs/backlog.md) | rsync parity, including `--checksum-choice` |
| `backlog-mount.md` (branch `mount/serve-fs`) | NET-4, direct TCP for the mount, which K9 generalises |
| `mc.md` (branch `iroh`) | Media source over iroh/QUIC, with Ed25519 identities and an allowlist |

Each item says:

- what it is;
- why it is worth doing;
- what it links to;
- a size: S (days), M (a few weeks), L (a month or more), XL (several months).

Rust only: every item is for `rs/xs-rs`, `rs/xs-wire`, and on `features/f1-zfs-journal` `rs/xs-helper` and `rs/xs-blast`. C++ interop is historical. A new algorithm is a new HELLO feature bit, and the old behaviour stays the fallback where it is still safe.

State as of 2026-12-08:

- **rs/p2.** ssh only, no cryptography of its own.
- **`features/f1-zfs-journal`.** It has iroh (F8), whose key exchange is classical until K12 lands. `--direct` (F9) is in progress there.
- **Assigned.** The post-quantum work for that branch (K12, and K4 for both transports) is assigned to the session working on it.

---

## 1. The ssh transport

ssh carries every remote transfer today, and the key exchange is already post-quantum on the lab (docs/crypto.md §3). These items make that visible, enforceable and cheaper.

### K1. Choose the ssh cipher by hardware

- **What.**
  - Put `aes128-gcm@openssh.com` ahead of ChaCha20 when this machine has AES instructions.
  - Keep ChaCha20 first when it doesn't: Pi 4, Pi Zero 2 W, A53.
  - Pass the order with `-c` only when the user's `-e` and `~/.ssh/config` name no cipher.
  - Learn the remote's hardware from the remote lookup's `uname` probe, or from a cached result per host, and use both ends' answer from the second run on.
- **Why.**
  - OpenSSH lists ChaCha20 first, so freya and neo use it even though AES-GCM is 2.9× (freya) and 3.1× (neo) cheaper per byte on them.
  - The C++ lab found AES-GCM 1.4–1.7× faster end to end at 10 GbE.
  - On a Pi 4, AES-GCM is 4.6× slower, so a blanket switch would be wrong.
- **Links.** backlog-optimize C8, PI-4, F-03.
- **Size.** S to document; M to choose automatically.

### K2. Measure the cipher's cost in xs-rs

- **What.**
  - Commit E3f's results, which sit uncommitted in the main checkout.
  - Repeat E3f with xs-rs: chacha20-poly1305, aes128-gcm and aes256-gcm, on `mixed-bimodal`, both directions.
  - Add orion (Pi 4, no AES), where the answer should flip.
  - Record sshd's CPU per GB on neo and orion, and wall time on freya↔Mac at 2.5 GbE, and at 10 GbE when it exists.
- **Why.**
  - E3f with the C++ xs, freya↔neo at 1 GbE (40 blocks): AES-GCM matched ChaCha20's wall time within 2%, with 10–15% less CPU. That confirms H12. Older lab notes also had four ciphers within 4% from freya to orion; the "23% SSH tax" in another document was confounded by a USB network dongle.
  - K1 should rest on xs-rs numbers, and on a host without AES as well.
- **Size.** S.

### K3. Report the negotiated key exchange and cipher

- **What.**
  - Show the transport in `-v`, in the end-of-run stats and in `--progress=json`, for example `ssh mlkem768x25519-sha256 chacha20-poly1305`. Also add it to the app protocol's connection events.
  - Get it from ssh itself: run it with `-o LogLevel=VERBOSE` (or `-v`) and filter the `kex: algorithm` and `cipher:` lines from its stderr, passing everything else through as today.
- **Why.** Nobody can see today whether a transfer was post-quantum, or which cipher bounded it. The lab needs it in every sample too, so a run on an older host is not compared with one on a newer host by accident.
- **Size.** S to M: stderr is already relayed, and the filter must not hide prompts.

### K4. `--require-pq`

- **What.**
  - Pass `-o KexAlgorithms=mlkem768x25519-sha256,sntrup761x25519-sha512` so ssh refuses a classical exchange.
  - Turn the failure into a clear "HOST does not offer a post-quantum key exchange (OpenSSH 9.0 or later needed)".
  - Make it configurable per host in the personal defaults (P1-15).
  - Optionally warn without it, as OpenSSH 10.1 does, when the exchange in K3 is classical.
- **Why.** Hosts with OpenSSH before 9.0 (old NAS firmware, old distributions) silently fall back to X25519. Recorded traffic from those sessions is exposed to harvest now, decrypt later.
- **Size.** S.

### K5. The XXH3 frame check next to ssh's MAC

- **What.** Measure the per-frame XXH3-64's share of receiver CPU (C3). If it is material:
  - keep it where it protects what ssh doesn't (after decompression, local copies, future transports);
  - consider folding it into decompression rather than a second pass.
- **Why.** On the wire it duplicates ssh's MAC. After decompression it is the only check. Removing it is a correctness decision dressed as an optimisation, so it needs numbers and care.
- **Links.** backlog-optimize C3.
- **Size.** S to measure.

---

## 2. Hashes that an attacker cannot steer

XXH3 is right for corruption and wrong for trust (docs/crypto.md §4). These items add a cryptographic hash where a hash stands in for trust, and make XXH3 harder to steer where it stays.

### K6. A cryptographic checksum choice

- **What.**
  - `--checksum-choice=blake3` (rsync's option name) for `-c`, the DELTA_END whole-file digest, resume prefixes, and F5's verify and manifests.
  - Negotiate it with a HELLO feature bit. Against the C++ xs, or without the option, keep XXH3-128.
  - Measure BLAKE3 against XXH3-128 and SHA-256 on freya, neo and orion first (K37). BLAKE3 should be close to memory speed with SIMD and threads, and SHA-256 with SHA-NI or ARMv8 SHA2 is a fallback.
- **Why.**
  - Anyone who can write into a source tree, such as a shared directory, a download folder or a build output, can build an XXH3 collision.
  - `-c` would then leave a changed file alone.
  - F5 "verify" would then report a tampered backup as intact.
- **Links.** F5, rs/backlog.md (`--checksum-choice` parity).
- **Size.** M.

### K7. A per-transfer seed for XXH3

- **What.** Both ends agree a random 64-bit seed (or a 192-byte XXH3 secret) in HELLO, and use it for the delta block hashes and the DELTA_END digest. A feature bit keeps seed 0 for the C++ peer.
- **Why.** rsync has a checksum seed for the same reason. A collision built in advance against seed 0 no longer works, at no cost in speed. It is not a cryptographic guarantee (K6 is), but it closes the cheap attack on the default path.
- **Size.** S.

---

## 3. New transports

F8, F9 and F10 each take xs-rs off ssh for some or all of the bytes, so each one brings cryptography into the project for the first time. One decision underlies all of them (K8).

### K8. Choose one crypto library, once

- **What.** Write a short decision record (an ADR) and pick one of these:

  | Option | For | Against |
  |---|---|---|
  | `rustls` with `aws-lc-rs` | TLS 1.3, `X25519MLKEM768`, ML-DSA. FIPS-validated core. iroh uses rustls. | The first crates.io dependency. aws-lc is a large C and assembly build. |
  | RustCrypto crates (`chacha20poly1305`, `aes-gcm`, `ml-kem`, `blake3`) | Pure Rust, small, easy to cross-compile | Less audited. The ML-KEM crate is young. |
  | OpenSSL 3.5+ over FFI | Has ML-KEM, ML-DSA and SLH-DSA. Matches how zstd and xxHash are linked. Fast AES and ChaCha everywhere. | A large C attack surface. Static musl builds get heavier. macOS has no system OpenSSL. |
  | libsodium over FFI | Small, hard to misuse | No PQ KEM |

- **Why.** Without it, F7, F8, F9 and K6 would each pull in their own.
- **State.**
  - `features/f1-zfs-journal` already uses `ring` 0.17.14 (xs-blast, xs-helper, and `--direct` in progress), and rustls through iroh.
  - The user prefers a larger, well-reviewed library to `ring`. The recommendation is rustls with `aws-lc-rs`: FIPS-validated, with ML-KEM, and rustls's own default. `ring` has no ML-KEM.
  - The post-quantum task on that branch moves iroh and xs-blast to `aws-lc-rs`. Moving `--direct` with them leaves one library.
  - aws-lc-sys needs cmake and a C compiler, so check the aarch64 zigbuild and the Mac build.
- **Size.** S to decide; the cost lands in the first feature that uses it.

### K9. Direct TCP keyed over ssh (F9)

**In progress on `features/f1-zfs-journal`** (`rs/xs-rs/src/direct.rs`, `--direct`, `--direct-port`):

- the server sends a fresh 256-bit key inside ssh;
- each TCP stream proves the key with a sealed hello and ack;
- AES-256-GCM via ring;
- the nonce is direction, stream index and a counter;
- a sealed end record stops truncation;
- if the streams fail, the data falls back to ssh.

That is this item's design. What remains:

- ChaCha20-Poly1305 on hosts without AES (an AES-GCM-only `--direct` on a Pi 4 would be slower than ssh, K38);
- the library choice (K8);
- K10's per-stream keys, if the counter scheme is ever shared across sessions;
- rekey limits.

The original sketch:

- **What.**
  - ssh starts the server as today. The client sends a fresh 256-bit key over the ssh channel.
  - The data then flows over direct TCP connections, each framed with an AEAD:
    - AES-256-GCM where both ends have AES, ChaCha20-Poly1305 otherwise;
    - per-connection keys from HKDF of the session key and a connection id;
    - the frame sequence number as the nonce;
    - a connection that fails to authenticate its first frame is dropped.
  - Alternatively, TLS 1.3 in external-PSK mode with the same key.
- **Why.**
  - It takes sshd off the per-byte path, which is the point of F9.
  - It keeps ssh as the only authentication.
  - It inherits post-quantum security from ssh's key exchange without a PQ handshake of its own: the key travels inside the ML-KEM session.
- **Hard parts.**
  - Nonce reuse must be impossible, including across reconnects and F19 restarts.
  - Rekey limits for AES-GCM.
  - A firewall that drops the connection must fall back to ssh, not to clear text.
- **Links.** F9, NET-4 on `mount/serve-fs` (which waits on a LAN measurement of ssh first).
- **Size.** M for one stream.

### K10. Several streams, one session

- **What.**
  - A key per stream and per direction.
  - Sequence numbers per stream.
  - Reordering across streams allowed by the protocol, replay within a stream refused.
  - A transcript hash, so a stream cannot be moved into another session.
- **Why.** F9's point at 10 GbE is several streams. The usual failure in multi-stream designs is a shared nonce space.
- **Size.** M on top of K9.

### K11. Kernel TLS for direct TCP

- **What.** On Linux, after the handshake, hand the AEAD keys to the kernel (`setsockopt(TCP_ULP, "tls")`) so `sendfile` and `splice` encrypt without a user-space copy. NICs that offload TLS then do it in hardware.
- **Why.** At 10 GbE and above, the copies cost as much as the cipher. kTLS supports AES-GCM and ChaCha20-Poly1305, and works with a TLS 1.3 PSK session (K9's alternative).
- **Size.** M. It needs K9 built as TLS, not as custom framing.

### K12. iroh/QUIC with a post-quantum key exchange (F8)

- **Found.**
  - iroh 1.4.1 on `features/f1-zfs-journal` uses its default `tls-ring` feature, so rustls's `ring` provider offers only X25519, P-256 and P-384. **The iroh transport's key exchange is classical today.**
  - `XS_HELPER_TCP=aes` gets its key over that connection, so it inherits the gap.
- **What.** Assigned to the session working on that branch:
  - build iroh with `default-features = false` and `tls-aws-lc-rs`, plus the other default features it needs, so rustls's `prefer-post-quantum` offers X25519MLKEM768 first;
  - check with `cargo tree -i ring` that ring is gone from iroh's path;
  - add a way to *require* it: a provider whose groups are only X25519MLKEM768;
  - add a test that the agreed group is X25519MLKEM768;
  - note it in docs/transports.md's Security section.
  - Then add the group to K3's report.
- **Why.** iroh dials by public key and relays through n0's servers, which see the encrypted traffic. That is exactly the traffic someone could record, so a classical exchange gives up what ssh already gives.
- **Links.** F8, docs/transports.md, `mc.md` §3.5.
- **Size.** S to M: the build on aarch64 and the Mac is the work.

### K13. Identities, pairing and revocation

- **What.**
  - **Pairing.** A short code or QR code shown on both screens, confirming the key fingerprint (a short authentication string).
  - **An allowlist** per export, as `mc.md`'s `[clients]` table sketches.
  - **Removing a key** takes effect on live sessions.
  - **Keys rotate**, with a grace period.
  - **Later, hybrid identities** (Ed25519 + ML-DSA-44) once iroh or rustls supports them.
- **Why.** The identity is the only thing that authenticates an iroh peer. A phone that is lost must be removable in one step, and a pairing that can be intercepted defeats everything else.
- **Size.** M.

### K14. Server keys, exports and delegation (F10, F11)

- **What.**
  - **For `xs-rs serve`:**
    - an `authorized_keys`-like file mapping keys to exports, with read-only or read-write access and a path prefix;
    - no passwords;
    - an append-only audit log of who read or wrote what.
  - **For F11 remote to remote:**
    - the client mints a short-lived token signed with its key, valid for one transfer, one pair of hosts and one path, so host A can prove to host B that the client sent it;
    - the client's own key never leaves the laptop.
- **Why.** F10 serves phones and Windows machines that cannot use ssh, so its authorisation is xs-rs's own and has to be as strict as sshd's. F11 without delegation means either relaying every byte or copying keys onto servers.
- **Size.** L.

---

## 4. Data at rest

The ciphertext of an encrypted backup lives for years on someone else's disk, so this is where post-quantum key wrapping matters most (docs/crypto.md §7.5).

### K15. Encrypting file contents (F7)

- **What.**
  - **A random 256-bit content key per file.**
  - **Contents in chunks** with a streaming AEAD in the STREAM construction (each chunk authenticated, the last one marked): XChaCha20-Poly1305 or AES-256-GCM. Truncation and reordering are detected, and a file can be read from the middle (for F14 mounts).
  - **No new format, if possible.** Prefer the age format, or a documented subset of it, so a user can decrypt with the `age` tool and no xs-rs at all.
- **Why.** The receiver must never see plain text or keys. A format of its own would make xs-rs the only way back to the data.
- **Size.** L on top of F6's store; XL for plain trees.

### K16. Wrapping keys with a hybrid KEM

- **What.**
  - Wrap each content key (or one key per run) to one or more recipients with ML-KEM-768 + X25519. age's hybrid post-quantum recipients do exactly this, so reuse them if K15 uses age.
  - Several recipients: the user's key and an offline recovery key.
  - Key rotation rewraps headers only, not contents.
- **Why.** A classical wrap would leave years of backups open to harvest now, decrypt later. Hybrid costs about 1 KB per header.
- **Size.** M within K15.

### K17. Names, sizes and delta under encryption

- **What.** Decide what the destination may learn, per option:
  - **Names.** Encrypted deterministically (AES-SIV or a keyed hash plus an encrypted name), so the same name maps to the same opaque name and a no-op stays a no-op. The cost is that equal names are visible as equal.
  - **Sizes.** Padded, for example with Padmé, at a cost of up to about 12%.
  - **Changes.** Delta against ciphertext does not work. Either re-encrypt whole files, or chunk by content before encrypting (F6) and accept that chunk boundaries leak a little.
  - **Times and modes.** Encrypted metadata, or plain.
- **Why.** Every one of these trades privacy for the speed that is xs-rs's point. They should be explicit options with documented leaks, not accidents.
- **Size.** M of design; it shapes K15.

### K18. A deduplicating store that keeps content private (F6)

- **What.**
  - Chunk ids are a keyed hash (BLAKE3 in keyed mode, or HMAC) of the plain text, never a plain hash.
  - Chunks are encrypted under keys derived from the repository key.
  - The store cannot confirm that a known file is present.
- **Why.** Plain convergent encryption (key = hash of content) allows "confirmation of a file" attacks: whoever has a copy of a file can tell whether the backup has it. Restic, borg and kopia all use keyed ids for this reason.
- **Size.** Part of F6.

### K19. Checking that a remote still holds the data

- **What.**
  - `xs-rs verify --remote-audit host:store` sends random challenges: a nonce plus a list of chunk ids. The remote answers with a keyed hash of those chunks under the nonce.
  - The client checks the answers against hashes it computed from the source (or a local manifest), without downloading the data.
- **Why.**
  - It catches a friend's NAS that lost or never wrote the data, while the copy is still encrypted and the bytes stay put.
  - It is F5's scrub, for the case where the destination cannot be trusted to hash honestly.
- **Size.** M on top of F5 and F6.

---

## 5. Releases and supply chain

### K20. Signed releases

- **What.**
  - Sign `SHA256SUMS` for every release.
  - Compile the public key into xs-rs. `--install` and any future self-update verify the signature before the hash.
  - Choose the scheme with PQ in mind:
    - SLH-DSA-128s, which is hash-based, with a 7.9 KB signature and slow signing, both irrelevant for releases;
    - or Ed25519 + ML-DSA-65 together, with minisign or Sigstore for the classical half now.
  - Keep the signing key offline, or in CI with an HSM-backed secret.
- **Why.** Today the sums come from the same place as the binaries. Whoever can replace a release, through a compromised account, token or mirror, can replace both, and `--install` would put that binary on every host it reaches.
- **Size.** M.

### K21. HTTPS and signatures even with a mirror

- **What.** With `$XSYNC_RELEASE_URL` set, keep requiring the signature from K20. Allow `http:` or `file:` only with an explicit `--insecure-mirror`, which the tests pass.
- **Why.** The override currently drops `--proto =https`. Once K20 lands, a mirror can be anything, because the signature, not the channel, proves the file.
- **Size.** S.

### K22. SHA-256 in process

- **What.** Hash the download inside xs-rs (or with the library chosen in K8) instead of running `sha256sum` or `shasum`.
- **Why.**
  - It removes a dependency on the PATH, so an install on a minimal host doesn't fail.
  - It removes one more program whose output is trusted.
- **Size.** S.

### K23. Reproducible builds and provenance

- **What.**
  - The static release builds bit for bit the same from the same commit. Two builders, freya and CI, compare their hashes.
  - CI attaches build provenance (GitHub artifact attestations, SLSA level 2 or 3) and a list of vendored components with their SHA-256 sums (zstd, xxHash, and the crypto library from K8).
- **Why.** A signature proves who released a binary. Reproducibility proves the binary is the source. The vendored-archive checks in R-03 are half of this already.
- **Size.** M.

### K24. Self-update

- **What.** `xs-rs --upgrade` (and `--install` for an existing older copy):
  - fetches the newest release;
  - verifies it with K20;
  - refuses a downgrade unless forced;
  - replaces the binary atomically.
- **Why.** Remote hosts drift behind. An update path that verifies is safer than users running `curl | sh`.
- **Size.** S once K20 exists.

---

## 6. Hostile peers and local secrets

xs-rs trusts the remote end with the data, which is fine. It should not trust it with the local machine. A compromised or malicious server must not be able to write outside the destination, exhaust memory or run code.

### K25. Secrets hygiene

- **What.**
  - Keys from K9, K15 and K16 live in memory that is wiped on drop, and locked (`mlock`) where permitted.
  - They never reach argv, the environment, logs, `--progress=json`, core dumps (`prctl(PR_SET_DUMPABLE, 0)` while keys are held) or the app protocol.
  - Extend G-06's rule, "no secret argv or event logs", to every new secret.
- **Size.** S per feature.

### K26. Keys held in hardware

- **What.**
  - F10 server identities and F7 recovery keys can live in a TPM, the Secure Enclave or a YubiKey (PIV, or FIDO2 `hmac-secret` for unwrapping keys).
  - ssh's FIDO2 keys (`sk-ssh-ed25519`) already work through `-e`. Document and test them.
- **Why.** A server key on disk is copied with the disk.
- **Size.** M.

### K27. Fuzz the wire decoders

- **What.**
  - `cargo fuzz` targets for:
    - every `xs-wire` frame decoder;
    - `decode_data`;
    - delta signature parsing;
    - xattr and ACL decoding;
    - listing entries;
    - filter and files-from configs.
  - Seed the corpora from real transfers. Run in CI for minutes per PR and for hours weekly.
- **Why.** These decoders read bytes from another machine. Today they check lengths and ids by hand, which is exactly the code fuzzers find bugs in. Fuzzing tools would be the first dev-only dependencies.
- **Size.** M.

### K28. Limits a peer cannot push past

- **What.**
  - Audit what one frame or one listing can make the other side allocate:
    - `MAX_PAYLOAD` is 1 GiB per frame;
    - zstd's window, which backlog-optimize M7 caps;
    - entry counts;
    - path lengths;
    - hard-link tables.
  - Give each a bound with a protocol error, and test each bound with a hostile-peer test.
- **Why.** A malicious or buggy peer should get "protocol error", not an out-of-memory kill of the user's machine.
- **Size.** M.

### K29. A sandboxed receiver

- **What.**
  - On Linux, after setup, the receiver restricts itself with Landlock to the destination tree, plus the temp and log paths. A seccomp filter keeps only the syscalls it uses.
  - On macOS, a `sandbox_init` profile does the same.
  - It is opt-in at first, then the default for `--server` once the tests pass.
- **Why.** Path checks in the code are one line of defence. A kernel-enforced boundary still holds if one of them has a bug.
- **Size.** M on Linux, M on macOS.

---

## 7. The post-quantum track

### K30. Keep the inventory current

- **What.**
  - docs/crypto.md §7.5's table is the inventory.
  - Every feature that adds a key exchange, signature or long-lived ciphertext updates it in the same PR, saying where it uses hybrid PQ, or why not.
  - Rerun the lab measurement in docs/crypto.md §3 when a host's OS changes.
- **Size.** S, ongoing.

### K31. Hybrid ssh keys on the lab

- **What.**
  - When neo, orion, the Mac and mars run an OpenSSH that offers `ssh-mldsa44-ed25519` (freya's 10.6 does; Debian 13's 10.0 doesn't), give every host a hybrid host key, and give freya a hybrid user key.
  - Run the real-ssh test set (R-01, Q-06) and one lab block with them.
- **Why.**
  - It moves authentication off pure Ed25519.
  - It confirms xs-rs is indifferent to the key type, as it should be.
  - It catches problems with larger keys, such as 2.4 KB signatures in the handshake and `known_hosts` sizes, before anyone else hits them.
- **Size.** S per host.

### K32. Algorithm agility in xs-wire

- **What.**
  - Every algorithm xs-wire uses gets a name in one table, and HELLO feature bits select a suite:
    - the frame check;
    - the delta hashes;
    - the whole-file digest;
    - future AEADs and KEMs.
  - Nothing outside that table names an algorithm.
- **Why.** K6, K7, K9 and K15 each change an algorithm. With a table the next change, such as HQC, a new hash or retiring one, is a bit and a row, not a protocol version.
- **Size.** M, best done with K6.

### K33. A watch list

Check these about twice a year, and adjust the docs:

- NIST: FN-DSA (FIPS 206) final; HQC's standard; IR 8547's final dates.
- OpenSSH: which hybrid key exchanges and key types are the defaults; when Debian and macOS ship `ssh-mldsa44-ed25519`.
- rustls and iroh: PQ groups on by default; hybrid identities.
- age: the format and status of hybrid recipients.
- Any cryptanalysis of ML-KEM or ML-DSA. That is why everything here is hybrid.

**Size.** S, ongoing.

---

## 8. Research and measurement

### K34. BLAKE3 trees for verified reads

- **What.** Use BLAKE3's tree mode (Bao-style verified streaming) so that a piece of a file can be checked against the whole file's hash without reading the rest:
  - a mount's block cache (F14) checks blocks as they arrive;
  - resume checks only the tail it reuses;
  - F19 restarts mid-file without rehashing the prefix.
- **Why.** Today resume rehashes the whole kept prefix on both ends with XXH3-128. A tree gives a cryptographic check and less I/O for large files.
- **Size.** L, research first.

### K35. What delta reveals

- **What.**
  - Write down what each side learns from a delta exchange:
    - the receiver sends block hashes of its basis file;
    - the sender learns which blocks match.
  - Decide whether that matters for F7's untrusted destinations, and for F10's read-only clients pulling from a server.
- **Why.** In ordinary use both sides are trusted. In F7 and F10 they are not, and rsync-style delta was not designed with that in mind.
- **Size.** S to analyse.

### K36. Splitting the recovery key

- **What.** Split F7's recovery key with Shamir's secret sharing (for example 2 of 3 shares: a paper copy, a family member, a safe) so that no single place holds it.
- **Why.** Encryption at rest moves the risk from "someone reads the backup" to "nobody can read the backup". Recovery is the hard part, not the cipher.
- **Size.** S on top of K16.

### K37. Hash and cipher throughput on every host

- **What.**
  - Measure on freya, neo, orion and the Mac: XXH3-64, XXH3-128, BLAKE3 (single thread and multithreaded), SHA-256, AES-GCM and ChaCha20-Poly1305.
  - Use the real buffer sizes: 256 KiB file reads and 1 MiB DATA blocks.
  - Record the numbers in docs/crypto.md §3.
- **Why.** docs/crypto.md has openssl and xxhsum numbers. K1, K6 and K9 need the same numbers measured at xs-rs's own buffer sizes and thread counts.
- **Size.** S.

---

### K38. ChaCha20 for QUIC and `--direct` without AES hardware

- **What.**
  - Make every transport xs-rs encrypts itself choose ChaCha20-Poly1305 on a host without AES instructions:
    - rustls's cipher-suite order in iroh;
    - `--direct`;
    - `XS_HELPER_TCP=aes`.
  - Check what rustls with `aws-lc-rs` orders by default on a Pi 4.
- **Why.**
  - The lab3 writeup measured iroh/QUIC from a Pi 4 at 24–28 MB/s, against 72–89 MB/s for ssh with ChaCha20.
  - On that host AES-GCM runs at 58 MB/s per core and ChaCha20 at 268 MB/s (docs/crypto.md §3).
- **Size.** S.

### K39. Guard the plain-text mode

- **What.**
  - Keep `XS_HELPER_TCP=plain` behind a name that says what it does, such as `XS_HELPER_TCP=plain-insecure`.
  - Print a warning on every run that uses it.
  - Refuse it when the peer's address is not on a private network.
  - Remove it once `aes` (or K38's ChaCha20) is within noise of it.
- **Why.** docs/crypto.md §8: never clear text by default. An environment variable left set in a shell profile turns every later transfer into plain text without anyone noticing.
- **Size.** S.

## 9. Benchmarking post-quantum against classical cryptography

Post-quantum cryptography changes the handshake, not the bulk cipher. After the key exchange, ssh, TLS and `--direct` encrypt the data with the same AES-GCM or ChaCha20 as before. So the expected cost is in three places:

- connection setup;
- handshake bytes;
- per-file key wrapping for data at rest.

There should be nothing in throughput. These items check that claim on every host and make it a number.

All of them use the lab's paired-block design (experiments.md §5): both arms in every block, in random order, with an A/A run first for the noise floor. Each one also has a cell on orion (Pi 4, no crypto extensions), where any cost will show first.

**Hypothesis.** A post-quantum hybrid adds under 5 ms to a connection on the slowest host, and costs nothing measurable in wall time or CPU per GB for a transfer.

### K40. Primitive speed on every host

- **What.**
  - Time key generation, encapsulation and decapsulation for X25519, ML-KEM-768 and the X25519MLKEM768 hybrid. Use `openssl speed -kem-algorithms`, available in OpenSSL 3.5 and later, which is on freya, neo and orion.
  - Time signing and verifying for Ed25519, ML-DSA-44, ML-DSA-65 and SLH-DSA-128s (`openssl speed -signature-algorithms`).
  - Repeat with `aws-lc-rs` in a small Rust benchmark, since that is the library K8 points to.
  - Record operations per second and the bytes of each key, ciphertext and signature.
- **Why.** Every later item is these numbers multiplied by how often each operation happens. The A72 and A53 numbers decide whether any of it matters.
- **Size.** S.

### K41. ssh connection setup: post-quantum against classical

- **What.**
  - Time `ssh HOST true` and a `tiny-one` xs-rs transfer from E3e with `-o KexAlgorithms=` set to each of:
    - `mlkem768x25519-sha256`;
    - `sntrup761x25519-sha512`;
    - `curve25519-sha256`.
  - Run each with and without `ControlMaster`.
  - Measure on freya→neo, freya→orion, the Mac→mars, and one high-RTT path, such as the Wi-Fi link or a delayed link from `delayssh.py`.
  - Record:
    - wall time to the first byte;
    - client and server CPU per connection;
    - handshake bytes, from `ssh -v`'s `Transferred:` line.
- **Why.**
  - Each connection pays the handshake once. That matters for L3 (startup and tiny transfers), for `--watch` children and remote lookups that open many connections, and for the app's short jobs.
  - Reconnects pay it again (NET-2).
- **Size.** S.

### K42. Throughput unchanged

- **What.** Run a new lab experiment alongside E3f (the next free id is E3j):
  - **Arms:** ssh with its default post-quantum key exchange, and ssh forced to `curve25519-sha256`. The cipher is the same in both.
  - **Corpora:** `mixed-bimodal` and a large-file corpus, in both directions.
  - **Hosts:** freya↔neo and freya↔orion.
  - **Metrics:** wall time, CPU and sshd CPU per GB.

  The expected verdict is "equivalent" at the 3% margin.
- **Why.** "Post-quantum is slower" is the first objection anyone raises. A lab verdict answers it with data. It also guards against a regression, such as an OpenSSH build that rekeys more often with a hybrid exchange.
- **Size.** S.

### K43. TLS and QUIC handshakes (iroh, after K12)

- **What.** Compare iroh connections that negotiate X25519 with ones that negotiate X25519MLKEM768:
  - time to connect, on the direct path and through n0's relay;
  - time to the first data byte;
  - the number of UDP packets in the handshake.

  The hybrid key share is 1,216 bytes, which pushes the ClientHello over one QUIC Initial packet. Count the packets, and check that it costs no extra round trip.
- **Why.** QUIC's handshake is where a larger key share is most likely to cost a round trip. Connection migration on a phone re-handshakes, and the media source (`mc.md`) opens many short connections.
- **Size.** S once K12 lands.

### K44. Hybrid identities and signatures

- **What.**
  - Time ssh login with an `ssh-mldsa44-ed25519` host key and user key against `ssh-ed25519`, between hosts that both have OpenSSH 10.6 or later (K31).
  - Record the growth of `known_hosts` and `authorized_keys`.
  - For releases (K20), time the verification in `--install` for Ed25519, ML-DSA-65 and SLH-DSA-128s, and record the signature file's size.
- **Why.** Signatures are larger and, for SLH-DSA, slower to make. The question is whether anyone would notice at login or at install, before choosing them.
- **Size.** S.

### K45. Key wrapping per file for data at rest

- **What.**
  - Before F7's format is fixed, measure an encrypted copy of the 400k-file W6 sample and of `mixed-bimodal`, with the content key wrapped in three ways:
    - per file with X25519;
    - per file with hybrid ML-KEM-768 + X25519;
    - once per run, with per-file keys derived from the run key.
  - Record wall time, CPU, and bytes added per file. The bytes are about 1.1 KB per recipient per file for the hybrid, against 32 bytes for X25519.
- **Why.**
  - For small files the per-file header can be larger than the file.
  - 400k encapsulations is real CPU on a Pi.
  - This measurement decides K15 and K16's design, not just their speed.
- **Size.** M, with a prototype of K15.

### K46. Report it, and keep it measured

- **What.**
  - Put K40–K45's results in docs/crypto.md §7 beside the sizes table, as cost per operation and cost per transfer for each host.
  - Add the K41 and K42 cells to the lab's continuous sentinel set, so a change in OpenSSH, rustls or aws-lc that slows the hybrid shows up as a regression.
  - Record the negotiated key exchange in every lab sample (K3), so results are never compared across exchanges by accident.
- **Why.** These numbers are what turn "post-quantum by default" from an opinion into a decision. They stay true only while they're re-measured.
- **Size.** S.

## Suggested order

1. **Now, small, and visible:**
   - K12, iroh's post-quantum exchange, already assigned on `features/f1-zfs-journal`;
   - K3, report the key exchange and cipher;
   - K4, `--require-pq`;
   - K39, guard the plain-text mode;
   - K2, measure the cipher;
   - K37, hash and cipher throughput.
2. **Cheap, real gains:**
   - K1, the cipher by hardware, once K2 confirms it;
   - K7, a seeded XXH3;
   - K22, SHA-256 in process;
   - K21, HTTPS and signatures with a mirror.
3. **Before anything new ships:**
   - K8, the crypto library decision;
   - K32, algorithm agility;
   - K27, fuzzing;
   - K28, limits.
   These keep the later items safe.
4. **With their features:**
   - K9 and K10 with F9;
   - K12 and K13 with F8;
   - K14 with F10 and F11;
   - K15 to K18 with F6 and F7;
   - K6 with F5.
5. **Releases:** K20, signatures, then K23 provenance and K24 self-update.
6. **Ongoing:** K30, the inventory; K31, hybrid keys as the distributions ship them; K33, the watch list.
7. **Benchmarking post-quantum against classical:**
   - K40, K41 and K42 now, since they need nothing new and answer the cost question for ssh;
   - K43 after K12;
   - K44 with K31 and K20;
   - K45 before F7's format is fixed;
   - K46 throughout.
