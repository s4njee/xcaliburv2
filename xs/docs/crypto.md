# Cryptography in xs-rs

This document covers what protects an xs-rs transfer today, what each layer does and does not guarantee, and where post-quantum cryptography stands for each layer. Written 2026-12-08.

The ideas for changing any of this are in [backlog.md](../backlog.md), under `K`.

## 1. The short version

- **SSH protects the default transfer.** xs-rs starts `ssh`, or the program named by `-e`, and speaks xs-wire through its pipes. `--direct` adds encrypted TCP data connections keyed over SSH.
- **Measured SSH sessions use hybrid key exchange and classical host authentication.** The lab observations below record the negotiated exchange and host key separately. Use `--require-pq` to require a hybrid exchange.
- **SSH cipher selection can use hardware AES.** xs-rs learns AES support from HELLO and can put AES-128-GCM first on later connections. An explicit cipher choice takes precedence. E3f measured AES-128-GCM at the same wall time within 2% at 1 GbE, with 10–15% less CPU.
- **Current xs-helper builds prefer the hybrid X25519MLKEM768 exchange.** The helper uses rustls with `aws-lc-rs`. With `--require-pq`, its TLS provider offers only X25519MLKEM768. `--direct` sends its data key inside ssh and inherits ssh's key exchange.
- **The checksums inside the protocol are XXH3, which is not a cryptographic hash.** They catch bugs, bad memory and a bad decompressor, not an attacker. ssh's MAC covers the wire. Nothing stops a person who can write files into the source tree from building a collision on purpose.
- **`--install` verifies both release signatures before downloading an asset.** The build embeds Ed25519 and ML-DSA-65 public keys. The SHA-256 digest comes from the authenticated manifest for that version.

## 2. Where cryptography and checksums sit

| Layer | What | Algorithm | Code | Protects against |
|---|---|---|---|---|
| Transport | Key exchange, encryption, MAC | Whatever ssh negotiates. Measured: `mlkem768x25519-sha256`, `chacha20-poly1305@openssh.com` | `remote.rs` starts `-e`, else `$XSYNC_RSH`, else `$RSYNC_RSH`, else `ssh` | Eavesdropping and tampering on the network |
| Transport | Server identity | ssh host keys, `known_hosts`. Measured: `ssh-ed25519` | ssh | Connecting to the wrong machine |
| Transport | User identity | ssh keys, agent, password | ssh | Someone else using the remote account |
| Frames | Each DATA frame | XXH3-64 of the records, checked after decompression | `transfer/sender.rs` `flush_data`, `transfer/receiver/data.rs` `decode_data` | Engine bugs, a bad decompressor, bad RAM. Fails with "data corruption detected in transfer stream" |
| Delta | Block matching | 32-bit rolling weak sum (rsync's), then XXH3-64 per block | `delta.rs` `weak_sum`, `roll` | Accidental block mismatches |
| Delta | Basis block reread | XXH3-64 of the block against its signature | `delta.rs` | The basis changing under the receiver |
| Delta | Reconstructed file | XXH3-128, or BLAKE3 when chosen, of the whole source, sent in DELTA_END | `delta.rs`, `delta_verify_fd` | A delta that built the wrong file |
| Resume | Kept prefix | XXH3-128, or BLAKE3 when chosen, on both ends | `resume.rs` | Resuming onto a prefix that differs |
| `-c` | Whole file | XXH3-128, or BLAKE3 when chosen | `scan.rs` `file_sum` | Changes that keep size and mtime |
| xattrs | Large values sent ahead | XXH3-64 | `xattr.rs` | A stream id pointing at the wrong value |
| App protocol | Fingerprints and guards | `xxh3-128` | `docs/app-protocol.md` (C++ engine contract) | Acting on a file that changed since it was shown |
| Install | Downloaded binary | Ed25519 and ML-DSA-65 over `SHA256SUMS`, then in-process SHA-256 | `release.rs` | Modified release assets and manifests |
| Build | Vendored zstd and xxHash archives | SHA-256 | release build (R-03) | Swapped source archives |
| Lab | Staged binaries | SHA-256, checked on each host | `benchmarks/lab/stage.py` | Measuring a different build |

See [transport security](transports.md#security) for the helper's strict mode and relay behavior and [the xsh transport decision](../../tools/xsh/adr/0001-transport.md) for the paired service.

| Layer | What | Algorithm | Code | Protects against |
|---|---|---|---|---|
| iroh/QUIC (F8) | Key exchange, encryption | TLS 1.3 from rustls with `aws-lc-rs`. Prefers X25519MLKEM768 by default. With `--require-pq`, offers only X25519MLKEM768. | `rs/xs-helper`, iroh 1.4.1 | Eavesdropping, tampering, the relay reading traffic |
| iroh/QUIC | Machine identity | Ed25519 key (`~/.config/xs-helper/secret.key`). The 64-hex ID is the public key. `listen --allow ID` is the allowlist. | `rs/xs-helper` | Anyone not on the allowlist connecting |
| `XS_HELPER_TCP=aes` | Data streams on TCP beside iroh | AES-256-GCM or ChaCha20-Poly1305 via `aws-lc-rs`, keyed per transfer over the iroh connection | `rs/xs-helper` | As iroh, for the data |
| `xs-blast` | UDP bulk prototype, rate-based with RaptorQ repair | AES-256-GCM via `aws-lc-rs` over 64 KiB units, with a pre-shared `XS_BLAST_KEY`; nonce = sequence number, AAD = session id | `rs/xs-blast` | Tampering and reading, given a secret key |
| `--direct` (F9) | Data on TCP beside ssh: three connections, or as many as `-j` says (at most 16) | AES-256-GCM or ChaCha20-Poly1305 via `aws-lc-rs`. SSH carries a fresh 256-bit root key. Each connection proves its key before use, and a sealed end record stops truncation. | `rs/xs-engine/src/direct.rs` | Eavesdropping, injection, truncation |
| `xsh:` | Paired QUIC control and TLS 1.3 TCP lanes | X25519MLKEM768 on both paths, pinned Ed25519 identities, and a proof derived from both channels' TLS exporters for each TCP lane | `xsh`, `crates/common/x-link` | Eavesdropping, connecting to an unpaired peer, and attaching a lane to the wrong transfer |
| S3 and HTTP downloads | HTTPS and S3 request authentication | rustls with `aws-lc-rs` and Web PKI trust roots. S3 signatures use HMAC-SHA-256. | `rs/xs-engine/src/s3.rs`, `download.rs` | Eavesdropping, endpoint impersonation, and changes to authenticated S3 requests |

## 3. The transport: ssh

xs-rs runs the remote end as `ssh HOST xs-rs --server …`, or with rsync's `-e` and `--rsync-path`. Everything ssh offers comes with it:

- the key exchange, ciphers and MACs ssh negotiates;
- host-key checking, `known_hosts`, certificates;
- agents, FIDO2 (`sk-ssh-ed25519`) keys, `ProxyJump`, `ControlMaster`.

The C++ app protocol's askpass broker (G-06) brings host-key prompts and password prompts to the GUI without xs-rs ever seeing a secret.

### SSH cipher selection

The first Rust transfer uses OpenSSH's cipher order. It learns AES capability from the xs-wire HELLO and caches it under the SSH host name in `$XDG_CACHE_HOME/xs-rs/ssh-aes`, or `~/.cache/xs-rs/ssh-aes` by default. Later transfers put `aes128-gcm@openssh.com` first when both hosts have AES acceleration and the effective OpenSSH cipher list matches its default. A cipher specified through `-e` or in the OpenSSH configuration takes precedence.

To choose a cipher today, pass it through `-e`:

```bash
xs-rs -a -e 'ssh -c aes128-gcm@openssh.com' src/ host:dst/
```

or set it per host in `~/.ssh/config`. The lab forces `chacha20-poly1305@openssh.com` on the A53 runs (`benchmarks/lab/README.md`).

### Reporting the negotiated transport

`xs-rs -v` and `--stats` show the observed transport in the summary. `--progress=json` includes the same details in a `connection` event and in the `transport` field of `done`. For SSH, `kex` names the exchange and `cipher` names the client-to-server cipher. A reused OpenSSH control connection is marked `shared` when observed. The negotiation fields are null if the algorithms are unavailable.

With iroh, the local helper reports the QUIC key exchange group over a dedicated Unix socket before the xs-wire handshake. `kind` is `iroh` and `kex` contains the group, such as `X25519MLKEM768`. The pinned QUIC handshake API exposes the group and leaves `cipher` null. Old helpers without a report produce a null `transport` in `done`.

Rust applications can use `Transfer::run_with_connection` to receive a typed `TransportInfo` after the peer's HELLO. `Report::transport` also contains the observation at the end of the run.

### Requiring a post-quantum exchange

Use `--require-pq` or `XSYNC_REQUIRE_PQ=1` to enforce the exchange. `--no-require-pq` overrides the environment default. On SSH, xs-rs selects the available hybrid exchanges from `ssh -Q kex` and disables ControlMaster reuse with `-S none`. Transfers and the SSH commands used by `--install` therefore perform a fresh exchange. On iroh, xs-rs checks that the local helper supports strict mode before connecting, then requires the `X25519MLKEM768` TLS group. S3 transfers reject this option.

For personal defaults, put these settings in `~/.config/xsync/config`. `$XDG_CONFIG_HOME/xsync/config` takes precedence over that path. `$XSYNC_CONFIG` can select another file, and an empty value disables the file. The same file holds [defaults for other options](features.md).

```text
--require-pq-for neo.local orion.local
--no-require-pq-for test@neo.local
```

Use the SSH name from the command, including a config alias, or use the iroh endpoint ID. A bare SSH name also matches `user@name`. The last matching line wins. `--require-pq` and `--no-require-pq` without host names set the default for every host. An explicit command-line flag takes precedence over `XSYNC_REQUIRE_PQ`, which takes precedence over the file. The policy is evaluated separately for both ends of a remote-to-remote copy and applies to `--install`.

### Direct TCP security

Peers with `DIRECT_KEYS_V2` choose AES-256-GCM if both data endpoints report hardware AES, and ChaCha20-Poly1305 otherwise. A remote-to-remote copy uses the two servers' reported capabilities. Older direct-capable peers use the original AES-256-GCM suite. If a direct connection fails during setup, file data follows the existing SSH path.

The listener sends a fresh 256-bit root key in the authenticated SSH offer. The new suite uses HKDF-SHA-256 with a salt derived from the setup transcript. That transcript includes the suite ID, stream count, listening address and port. The expansion includes the direction, stream index and epoch. Each direction and stream gets a separate key every 16,384 records, which bounds user data under a key to 4 GiB. Each nonce includes the direction, stream and 64-bit record sequence, starting at zero for the sealed hello or acknowledgement. Sequences advance independently on each stream. A sealed end record confirms completion. [HKDF specification](https://www.rfc-editor.org/rfc/rfc5869.html)

#### Direct TCP key handling (K25)

xs-rs keeps the offer key, HKDF secret, and AWS-LC record contexts in separate memory mappings. It locks the mappings when the OS permits and wipes them before unmapping. Key-bearing offer and relay frames bypass ordinary buffered I/O. The server drops its offer key after writing it to SSH. The peer releases its offer key after deriving the session state. The key travels through the authenticated control channel. Progress events and app-facing reports expose connection metadata such as the cipher name.

On Linux, xs-rs disables process dumps with `PR_SET_DUMPABLE` while any direct key or offer buffer is live. On macOS the guard sets the soft `RLIMIT_CORE` to zero. Concurrent direct transfers share the guard, and the last release restores the previous setting. These protections cover the xs-rs process, including applications that embed the engine. SSH handles its own process memory.

### xs-helper cipher negotiation

`XS_HELPER_TCP=aes` enables encrypted TCP. The authenticated QUIC connection negotiates the TCP cipher through ALPN and carries a fresh key for the transfer. Two current helpers use AES-256-GCM if both report hardware AES, and ChaCha20-Poly1305 otherwise. A legacy helper uses AES-256-GCM. Set `XS_HELPER_VERBOSE=1` to see the TCP cipher in the helper diagnostics.

On CPUs without AES instructions, both helper TLS providers put ChaCha20-Poly1305 first and retain AES-128-GCM for QUIC Initial packets. On Orion, the upstream AWS-LC provider offered AES-256-GCM and AES-128-GCM ahead of ChaCha20-Poly1305. With iroh 1.4.1 the QUIC handshake follows the dialer's cipher order, so an AES-capable dialer can still select AES when the listener lacks AES acceleration.

### Peer pairing and revocation (K13)

xsh pins full public keys. `xsh pair --ssh` uses already trusted OpenSSH host keys to read and install the peer pins. A manual pairing exchanges the full public keys over a trusted channel. The raw xs service authorizes owner peers. Removing a peer reloads the policy and closes its active connection, including the transfer's data lanes. [xsh pairing and configuration](../../tools/xsh/README.md#pair-two-machines)

In the isolated fixture, removing the pin stopped an active write in 0.315 s on the QUIC control stream, 0.293 s on TCP lanes and 0.333 s on QUIC lanes. No partial file was published. A fresh build of the current xsh source passed the full phase1 suite, including owner access, stale-address selection, and refusal of guest, unpaired and removed identities. Short-code or QR pairing, per-export authorization, key rotation with a grace period and hybrid endpoint identities remain open. [Live failure fixture](../../tools/xsh/tests/failures.py)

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

The Debian 13 OpenSSH builds in that measurement lacked those hybrid host-key types.

The refresh on 2026-12-11 (local time) used Freya's OpenSSH 10.6p2 and a fresh authenticated connection per host. Apollo is the renamed and reinstalled Mars in the lab configuration.

| Host | OS and kernel | SSH server | Key exchange | Cipher in both directions | Host key |
|---|---|---|---|---|---|
| Orion | Debian 13, `6.18.50+rpt-rpi-v8` | OpenSSH 10.0p2 (`deb13u4`) | `mlkem768x25519-sha256` | `chacha20-poly1305@openssh.com` | `ssh-ed25519` |
| Apollo | Arch Linux, `7.2.11-arch1-1` | OpenSSH 10.6 | `mlkem768x25519-sha256` | `chacha20-poly1305@openssh.com` | `ssh-ed25519` |

Freya's self-connection was refused at user authentication in the initial refresh. The K31 trial below subsequently authenticated. Neo's name failed to resolve, and the Mac returned `No route to host`.

### Hybrid SSH transfer trial (K31)

Freya used OpenSSH 10.6p2 and an isolated Apollo sshd 10.6p1 to push and pull a tree containing a 4 MiB file, 40 small files and a symlink. The block repeated both directions with Ed25519 and with ML-DSA-44 + Ed25519 host and user keys. All eight invocations used the same xs-rs binary, `mlkem768x25519-sha256` key exchange and ChaCha20-Poly1305. Each trace confirmed the expected host and user signatures. The transferred files matched SHA-256, permissions and modification times, and the symlink target matched.

The standing Freya and Apollo servers both offered their existing hybrid host keys. The dedicated Freya user key is `~/.ssh/id_mldsa44_ed25519_xs_lab`, with the public key enrolled on both hosts using OpenSSH's `restrict` option. The lab host keys are pinned in `~/.ssh/known_hosts_xs_lab` as `freya-xs-lab` and `apollo-xs-lab`. Fresh logins verified both hybrid signatures. A 1 MiB push and pull to each host used `--require-pq`, negotiated ML-KEM hybrid key exchange and matched the original file. [SSH identity fixture](../benchmarks/lab/ssh_identity.py) · [Container SSH rig](../../legacy/xs-cpp/tests/ssh-rig.sh)

Run the container authentication and interruption cases with hybrid SSH identities using the opt-in rig mode.

```sh
XSYNC_RIG_HYBRID_SSH=1 legacy/xs-cpp/tests/ssh-rig.sh ssh_reach_test.py ssh_test.py
```

The hybrid image uses OpenSSH 10.6p2 from Debian trixie backports. Its seven C++ tests passed. The Rust binary passed the multiplexing and transfer/rerun tests with hybrid and Ed25519 identities on the same image. Four terminal or shell-diagnostic assertions and the two draining-push shutdown subcases failed with both identity types.

### Hardware-backed SSH and backup keys (K26)

Use an authorized OpenSSH FIDO2 identity by passing its handle with `-e`. OpenSSH asks for touch or verification according to the key and server policy. `--require-pq` still checks the session's key exchange when the user authenticates with a security key. Freya's OpenSSH lists Ed25519 and P-256 security-key types, and Linux exposes the attached YubiKey's FIDO interface. Completing the transfer test requires enrollment and physical touch. [OpenSSH security-key options](https://man.openbsd.org/ssh-keygen#FIDO_AUTHENTICATOR)

```sh
xs-rs --require-pq --no-fallback \
  -e "ssh -o IdentitiesOnly=yes -i '$HOME/.ssh/id_ed25519_sk'" \
  SOURCE HOST:DEST
```

The current xsh/iroh server loads an Ed25519 seed into process memory. A hardware-backed server identity needs a signer interface the protocol can use and a device that implements its signing algorithm. Freya exposes a TPM device and the current account lacks access to its resource manager. Apple's documented Secure Enclave interface supplies P-256 signing and ECDH. For F7 recovery, age supports tagged P-256 and hybrid ML-KEM-768 + P-256 recipients. Validate the exact plugin, hardware custody of the private components and user prompts before choosing a recovery path. [xsh identity loading](../../tools/xsh/src/identity.rs) · [Apple Secure Enclave keys](https://developer.apple.com/documentation/cryptokit/secureenclave/p256/keyagreement) · [age tagged recipients](https://github.com/FiloSottile/age/blob/main/doc/age.1.ronn#tagged-recipients)

### Refreshing the lab measurements

After an OS upgrade or reinstall, use the [lab crypto probe](../benchmarks/lab/crypto_refresh.py) from the repository root. It opens a fresh SSH connection using the lab's declared host and the controller's existing host keys. It records the peer OS, kernel, SSH server version, key exchange, host-key algorithm, and cipher in both directions. If the controller changed OS, run it against every lab peer because negotiation also depends on the client.

```sh
python3 xs/benchmarks/lab/crypto_refresh.py freya neo orion mac apollo > ssh-crypto-current.json
python3 xs/benchmarks/lab/crypto_refresh.py --previous ssh-crypto-current.json orion > ssh-crypto-after-upgrade.json
```

The probe writes observations for every selected host and exits nonzero when any host fails. Compare a new report with the prior report using `--previous`. Update the dated negotiation results above and keep unreachable or untrusted hosts marked as pending. On each changed host, repeat the [primitive throughput run](#primitive-throughput-at-xs-rs-buffer-sizes-k37) at 256 KiB and 1 MiB. Record the new OS, build, sample range, and any load or routing change beside the result.

The lab agent records the observed SSH exchanges and both cipher directions with each network sample. An SSH transfer without an observed exchange is invalid. Analysis keeps different exchange combinations in separate groups, including historical samples with no exchange record. A direct comparison of different SSH exchanges requires the experiment to declare the expected exchange for each arm.

The [setup sentinel](../benchmarks/experiments/S4a-ssh-setup.toml) tracks time to exit for `ssh true` and time to the first application byte for a marker and a `tiny-one` push. It measures X25519, ML-KEM and sntrup761 with fresh and reused connections, on the usual Freya–Orion route and with 50 ms of added RTT. A reused sample records the exchange and both ciphers from its ControlMaster and identifies the timed channel as reused. The runner checks the marker and verifies each copied file with SHA-256. A live run in temporary Freya–Apollo roots passed 12 samples across four standing-queue blocks using all three exchanges.

The [throughput sentinel](../benchmarks/experiments/S4b-ssh-throughput.toml) compares the default ML-KEM exchange with X25519 on the full `mixed-bimodal` and pinned 1 GiB `large-text:test` corpora. Freya initiates both the push and pull on its Wi-Fi route to Orion. Four runs of each spec supply eight paired blocks per cell. The standing queue consumes the runs listed in `standing.txt`. Queue additional runs for later checks.

Before queueing on Freya, verify the route and helpers through preflight, stage the pinned xs-rs revision for both architectures, and prepare both source corpora on each endpoint. The 2026-12-11 preflight confirmed the route and reported Freya's ext4 initialization and unavailable privileged helper, plus Orion's helper mismatch and a 2.1 s clock discrepancy. The pinned aarch64 build and `large-text-test` in both standard lab roots are also pending. Run the sentinels after the active K42 and queued K2 measurements have released the Freya–Orion path.

```sh
export XSBENCH_CONTROLLER=freya
python3 xs/benchmarks/lab/preflight.py --link freya-orion
python3 xs/benchmarks/lab/plan.py standing xs/benchmarks/experiments/S4a-ssh-setup.toml --count 4
python3 xs/benchmarks/lab/plan.py standing xs/benchmarks/experiments/S4b-ssh-throughput.toml --count 4
python3 xs/benchmarks/lab/plan.py runner start --driver freya
python3 xs/benchmarks/lab/plan.py collect --driver freya
```

After an iroh, rustls or AWS-LC update, rerun the [direct and relayed handshake comparison](#tls-and-quic-handshakes-with-iroh-k43) with the updated helper build. S4a and S4b exercise OpenSSH.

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
- **E3f-ciphers.** It ran with the C++ xs, freya↔neo over 1 GbE, on `mixed-bimodal` and `mixed-threshold`, with 40 valid blocks. The archived results are on `bench-data` at `5643986` under `xs/benchmarks/results/lab/E3f-ciphers`.
  - With AES-128-GCM or AES-256-GCM in place of ChaCha20, wall time was within 2% (equivalent at the 3% margin).
  - Total CPU was 10–15% lower.
  - rsync's CPU fell further with AES-128 (0.29–0.44 of xs's against 0.41–0.50 with ChaCha20).

  At 1 GbE, AES-GCM reduced CPU use with comparable transfer times, which confirms H12 for this pair.

- **Rust cipher study (K2).** The throughput runner's `--cipher-study` mode randomizes ChaCha20-Poly1305, AES-128-GCM and AES-256-GCM within each block. Every sample verifies the full corpus and confirms a fresh `mlkem768x25519-sha256` exchange with the selected cipher. The summary compares each AES arm with ChaCha20 using complete three-arm blocks. It records wall time, both xs-rs processes' CPU and the estimated sshd CPU per GB from peer cgroup counters. The cgroup estimate includes other work in the measured slices. Freya loopback verified ten copies across controls and both directions. That single block establishes runner behavior. The Orion link study follows K42. [SSH throughput runner](../benchmarks/lab/ssh_throughput.py)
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

### Primitive throughput at xs-rs buffer sizes (K37)

Measured on 2026-12-11 with [xs-crypto-primitives](../benchmarks/crypto-primitives/src/main.rs). The tool reuses an in-memory buffer of 256 KiB or 1 MiB and reports the median and observed range of five 250 ms samples. The hash tests cover one-shot XXH3, BLAKE3, and SHA-256. The cipher tests seal records in place with `aws-lc-rs`. Run it with `cargo run --release --locked -p xs-crypto-primitives`.

Rates are decimal GB/s. Freya reported a Ryzen 9 7950X and ran under concurrent load with the benchmark pinned to four distinct cores. Its figures are provisional. Orion is a Raspberry Pi 4 Model B and ran the static Linux arm64 musl build with the pinned xxHash archive.

| Algorithm | Workers | Freya, 256 KiB | Freya, 1 MiB | Orion, 256 KiB | Orion, 1 MiB |
|---|---:|---:|---:|---:|---:|
| XXH3-64 | 1 | 15.888 [10.327–16.832] | 16.867 [15.969–19.069] | 4.494 [4.421–4.508] | 4.131 [4.075–4.178] |
| XXH3-128 | 1 | 17.881 [15.260–19.874] | 14.101 [12.330–15.471] | 4.453 [4.315–4.497] | 4.123 [3.796–4.162] |
| BLAKE3 | 1 | 6.597 [5.230–7.250] | 6.581 [5.343–7.916] | 0.380 [0.375–0.381] | 0.358 [0.351–0.359] |
| BLAKE3 | 4 | 6.929 [5.089–8.695] | 5.334 [2.359–7.400] | 1.403 [1.353–1.405] | 1.401 [1.354–1.405] |
| SHA-256 | 1 | 1.236 [1.132–2.058] | 2.338 [1.898–2.492] | 0.126 [0.125–0.126] | 0.126 [0.124–0.126] |
| AES-128-GCM | 1 | 13.974 [11.647–14.632] | 15.302 [14.553–16.003] | 0.049 [0.049–0.049] | 0.049 [0.048–0.049] |
| AES-256-GCM | 1 | 12.907 [12.512–14.245] | 13.315 [10.072–14.505] | 0.039 [0.038–0.039] | 0.039 [0.038–0.039] |
| ChaCha20-Poly1305 | 1 | 2.496 [2.407–3.006] | 3.025 [2.612–3.183] | 0.215 [0.214–0.216] | 0.214 [0.213–0.215] |

On Orion, ChaCha20-Poly1305 sealed 1 MiB records about 5.5 times as fast as AES-256-GCM. Four-worker BLAKE3 reached about 1.4 GB/s at both sizes. Neo and Mac measurements are pending. End-to-end cipher results remain tracked under K2.

#### Apollo after reinstall (K30)

Apollo ran the same release benchmark with pinned xxHash 0.8.3 on Arch Linux `7.2.11-arch1-1`. The process ran at lower scheduling priority on four physical cores. The host's one-minute load was 30.37 before the run and 30.16 after it, so the values are provisional. Rates are decimal GB/s with the observed sample range in brackets.

| Algorithm | Workers | 256 KiB | 1 MiB |
|---|---:|---:|---:|
| XXH3-64 | 1 | 23.765 [21.636–25.583] | 24.479 [22.607–25.569] |
| XXH3-128 | 1 | 24.685 [23.581–27.563] | 22.177 [20.740–26.459] |
| BLAKE3 | 1 | 7.325 [6.916–7.618] | 7.110 [6.982–7.371] |
| BLAKE3 | 4 | 13.262 [10.721–16.286] | 13.468 [13.090–20.313] |
| SHA-256 | 1 | 2.416 [2.361–2.420] | 2.375 [2.306–2.413] |
| AES-128-GCM | 1 | 13.419 [12.833–14.036] | 12.925 [11.814–14.178] |
| AES-256-GCM | 1 | 11.699 [10.848–12.009] | 12.094 [11.668–12.449] |
| ChaCha20-Poly1305 | 1 | 2.601 [2.437–2.655] | 2.701 [2.500–2.804] |

## 4. The checksums inside the protocol

The default xs-wire checks use the C xxHash library. Frames and blocks use XXH3-64, and whole files use XXH3-128.

The protocol-v4 defaults use XXH3 with seed zero. Peers can negotiate a different checksum or seed through HELLO feature bits.

### Algorithm suites (K32)

[The xs-wire algorithm registry](../rs/xs-wire/src/algorithms.rs) defines the transfer's algorithm names, whole-file digest encoding, and suite selection from the agreed HELLO features. Rust senders and receivers use the same registry when hashing or interpreting these wire fields.

| Use | Selection |
|---|---|
| DATA and streamed xattrs | XXH3-64 |
| Whole-file comparison (`-c`) and resume prefix | XXH3-128, or BLAKE3 with the `BLAKE3` feature |
| Delta | The rsync rolling checksum, strong XXH3-64 block checks, and an XXH3-128 completion digest, or a BLAKE3 one with the `BLAKE3` feature. `DELTA_SEED` selects a fresh seed for the strong checks and the XXH3 completion digest. |
| Direct TCP with `DIRECT_KEYS_V2` | AES-256-GCM when both data endpoints report `AES_HARDWARE`, or ChaCha20-Poly1305 otherwise. HKDF-SHA-256 derives record keys. |
| Legacy direct TCP | AES-256-GCM with the SSH offer key. |

The current direct handshake receives its root key over SSH. SSH and iroh negotiate their key exchanges through their own handshake formats.

### BLAKE3 for whole files (K6)

With `--checksum-choice=blake3`, `-c`, the check of a kept part (`--partial`) and the check of a rebuilt file use all 32 bytes of BLAKE3. Two files cannot be made to collide, so `-c` finds a change that somebody tried to hide, and a delta that built the wrong file is noticed whoever wrote the source. The blocks of a delta are still found with XXH3-64: a wrong block changes the file's BLAKE3, and the file is then sent whole.

The client offers the `BLAKE3` feature only when asked to. A peer that lacks it is refused with code 4, because a weaker check would go unnoticed, and there is no fallback to rsync. `s3://` addresses are refused too: the checksums kept there are XXH3-128. DATA frames keep XXH3-64, which only guards against accidents; ssh and `--direct` authenticate them.

It costs time: on an M-series Mac a local `-c` of 2 GB in the cache took 3.2 s, against 0.7 s with XXH3-128 (2026-12-25, medians of five).

XXH3 fits the job it has:

- it runs at memory speed (68 GB/s in cache on freya, 28× SHA-256);
- it catches random corruption with overwhelming probability.

What it does not do:

- **Resist deliberate collisions.** XXH3 with a known seed is not designed to; choose BLAKE3 for that. Someone who can write into the source tree can build two different files with the same XXH3-128.
- **Make `-c` safe against tampering.** `-c` could then leave a changed file alone. A delta could also rebuild a file that still passes the DELTA_END check while differing from the source.
- **Protect confidentiality.** A collision can make a copy wrong. It cannot leak data.
- **Make a security boundary.** For a copy between machines the user owns, this does not matter. It does matter for anything that trusts a hash as an identity: a deduplicating store (F6), a verify that should detect tampering rather than rot (F5), or a destination on an untrusted host (F7).

rsync is in the same class. Since 3.2 it negotiates xxh128, xxh3, xxh64 or MD5 for these checksums, and MD5 is broken for collisions too.

### Session seeds for delta (K7)

When both peers negotiate `DELTA_SEED` in HELLO, the client draws a fresh nonzero 64-bit seed from the OS random source. It confirms the seed in an eight-byte little-endian frame before the other transfer settings. A remote-to-remote copy uses the same seed on both control connections. Older peers use seed zero.

The seed applies to the strong XXH3-64 checksum used to match and reread delta basis blocks and to the XXH3-128 digest checked before publishing a reconstructed file. The rolling checksum, DATA frame checksums, `-c`, and resume prefix checks continue to use their existing algorithms and seeds. Session seeding reduces the value of collisions prepared before the transfer. XXH3 remains a noncryptographic checksum.

A Freya microbenchmark measured 48.6 ns per 1 KiB strong block hash with seed zero and 55.8 ns with a nonzero seed. At 4 KiB, the medians were 179.8 ns and 185.4 ns. These are per-hash CPU times over repeated in-memory blocks.

### Receiver DATA checksum CPU (K5)

SSH authenticates the bytes in transit. The receiver checks the XXH3-64 digest over the decoded DATA records before writing them. The same check runs on uncompressed DATA and on local copies.

Measured 2026-12-11 with optimized Rust sender and receiver processes. The test copied a 192 MiB file from tmpfs to tmpfs, alternating 512 KiB of pseudorandom bytes with 512 KiB of repeated text. The `fakessh.sh` pipe isolated receiver work from SSH and network timing. The benchmark summed thread CPU time inside `XXH3_64bits` and divided by receiver process CPU time. Each row reports the median and range over five timed transfers. Five untimed runs per case checked instrumentation overhead. SHA-256 matched on every copy.

| Host | Transfer workers | Raw DATA share | zstd level 3 DATA share |
|---|---:|---:|---:|
| Freya (Ryzen 9 7950X) | 1 | 11.7% [9.1–13.5] | 4.0% [3.8–4.6] |
| Freya | 4 | 13.0% [12.0–14.4] | 5.4% [4.4–6.3] |
| Orion (Raspberry Pi 4) | 1 | 11.0% [10.1–11.4] | 8.1% [8.1–8.6] |
| Orion | 4 | 11.2% [10.8–11.4] | 7.7% [7.2–8.0] |

A microbenchmark compared the existing one-shot decompression and checksum with streaming decompression that updates XXH3 as each 64 or 256 KiB of output arrives. Both read the same level 3 compressed frames and verified the same digest. The table compares median CPU over five 128 MiB batches per variant. The ranges cover the two output chunk sizes.

| Host | Extra CPU at 1 MiB per frame | Extra CPU at 4 MiB per frame |
|---|---:|---:|
| Freya | 8–11% | 45–54% |
| Orion | 115% | 79–80% |

Keep one-shot decompression and the existing check on all DATA records. The optional Zstandard content checksum stores 32 bits. [Zstandard frame specification](https://www.rfc-editor.org/rfc/rfc8878.html#section-3.1.1)

### What delta reveals (K35)

| Observer | Information revealed by the delta exchange |
|---|---|
| Sender | The receiver exposes whether it has a usable basis, its byte length and block layout, and the ordered rolling checksums and XXH3-64 digests of its blocks. The sender can compare guesses against the signatures and learn which basis blocks match parts of the source, including shifted matches. |
| Receiver | `COPY` gives the mapping from basis blocks to offsets in the source. `LITERAL` carries the unmatched source bytes. `DELTA_END` gives the reconstructed size, status and XXH3-128 digest. A receiver that can read the source learns this mapping in addition to the plaintext it requested. |
| Network observer | An encrypted transport hides the signatures and records. The volume and timing of ciphertext can still reveal that much of a file was reused. |

Replacing XXH3 with a cryptographic hash addresses deliberate collisions. A peer that sees an unkeyed digest or knows the transfer's seed can still test candidate blocks. See the [basis signature encoding](../rs/xs-engine/src/delta.rs) and [sender's delta records](../rs/xs-engine/src/transfer/sender.rs).

For [F7 encryption at rest](../../docs/legacy/xs/backlog-features.md#f7-encryption-at-rest-for-an-untrusted-destination), keep the existing plaintext delta protocol off for encrypted destinations. The client should perform any plaintext comparison locally. If the encrypted store reuses chunks, expose equality only as part of the documented repository policy and use repository-keyed IDs as proposed by K18. Ciphertext sizes and transfer timing are separate disclosures for K17 to address.

For [F10 read-only exports](../../docs/legacy/xs/backlog-features.md#f10-a-long-running-xs-server-with-keys-and-exports), delta can serve a file after the server has applied the same path and read authorization as a whole-file transfer. The client is entitled to those source bytes and supplies its own basis signatures. Limit signatures and matching work per request, and use the same denial behavior for a missing or unauthorized target regardless of the supplied signatures.

### Metadata exposed by encrypted backups (K17)

F7's first encrypted destination should use the F6 object store. Keep path names, directory structure, exact file sizes, times, modes, symlink targets and file-to-chunk order in authenticated encrypted manifests. Give encrypted objects opaque IDs. Count and timing of requests and the lengths of stored objects remain visible to the store. Manifest encryption also needs a client-trusted snapshot reference so a previously valid manifest cannot stand in for the requested snapshot after a rollback.

| Policy | Default | Visible to the destination |
|---|---|---|
| Names and file metadata | Encrypted manifests | The number and timing of manifest updates and each manifest's stored length. Object names carry no source path components. |
| Object lengths | Versioned Padmé length buckets | The bucket and aggregate traffic. An explicit no-padding policy exposes encoded lengths and may make original sizes easy to infer. The true length and the padding are authenticated before restore. |
| Changes and chunk reuse | Local chunking and comparison with repository-keyed IDs | Repeated chunk IDs within one repository and which chunks are sent or reused. Use independent identifier keys across repositories. A client allowed to insert chosen content into the same repository can still observe equality. |
| Optional plain-tree projection | Deferred | If implemented, require an explicit metadata policy. Stable opaque names derived from a repository key, parent identity and raw name bytes expose repeated names in that directory, tree shape and path changes. Opting into plaintext metadata further exposes the selected name, time or mode fields. |

Name hiding in the object store needs no deterministic ciphertext for the full path. For a future directory projection, a keyed ID plus an authenticated encrypted name record gives the client stable lookup and lossless restore of raw name bytes. Keep the identifier and encryption keys separate and bind the name record to its parent. Keep the existing plaintext rsync delta disabled for every encrypted destination. [Delta disclosures](#what-delta-reveals-k35) · [Deterministic authenticated encryption reference](https://www.rfc-editor.org/rfc/rfc5297.html)

Applied in isolation to the raw lengths of the 20,000-file mixed corpus, Padmé added 14,294,652 B (1.025%) and reduced 8,388 distinct lengths to 268 buckets. For W6's 400,000 files of 100 B it added 1,600,000 B (4%). This comparison excludes envelopes, chunk tags, encrypted metadata and deduplication. The paper's roughly 12% upper bound applies to the padding step. Measure the final encrypted object lengths when K15 selects the payload format and K16 fixes header overhead. [Padmé paper](https://petsymposium.org/popets/2019/popets-2019-0056.pdf)

### Repository-scoped chunk identities (K18)

Derive independent identifier and encryption keys from each repository's secret. The client computes opaque chunk IDs with HMAC-SHA-256 over the plaintext. It encrypts each object before upload and binds the repository's encoding version and chunk ID to the authenticated object. On restore, open the object and recompute the ID to check that its contents belong at that reference. Use an immutable object slot with conditional creation so concurrent writers can reuse the same ID.

A local fixture used HKDF-SHA-256 for independent keys, HMAC-SHA-256 for IDs and AES-256-GCM with a fresh nonce for each encoding. Identical chunks got the same ID in one repository and different IDs in another. It rejected swapped IDs, a different repository key, changed ciphertext and a correctly authenticated object whose plaintext had the wrong ID. The observed ID reveals equality within a repository. A store that can arrange chosen plaintext uploads in the same repository can use those equalities as a membership signal. Lengths and traffic can also reveal patterns. [Metadata policy](#metadata-exposed-by-encrypted-backups-k17)

F6 still needs the object namespace, a chunking and encoding version, conditional publication and garbage collection that preserves every object referenced by an encrypted manifest. F7 owns the envelope for distributing repository keys.

### Auditing stored ciphertext (K19)

Choose random object IDs from the client's trusted snapshot inventory. For each selected object, the destination reads its ciphertext and returns an HMAC-SHA-256 using a fresh 32-byte challenge as the HMAC key. Bind the repository, snapshot, object ID and encoded length into each response. The challenge is public once sent, and the server needs no decryption key. Authenticate the connection, cap challenge size and require the response to cover every requested object.

The verifier needs the exact stored ciphertext or a private table of expected responses for challenges prepared at backup time. A stored file digest or a plaintext manifest alone cannot supply the tag for a fresh nonce. If using a precomputed table, retire the challenge when it is sent and refill the table from verified data. A local fixture accepted a valid response and rejected replay under a fresh challenge, a response for another snapshot, missing or swapped objects, changed ciphertext and a response computed over a cached digest. A successful sample establishes access to the sampled bytes at challenge time. It gives neither a guarantee about unsampled objects nor evidence of a specific storage device or location.

For uniformly sampled objects, 299 distinct requests detect a missing fraction of at least 1% with at least 95% probability. That count is an object sample. Results over bytes need a size-weighted policy. F5 and F6 still need to provide the trusted snapshot inventory, verifier-side state and bounded audit messaging. [Verify and store features](../../docs/legacy/xs/backlog-features.md#f5-verify-and-scrub)

### Encrypted file framing (K15)

The K45 prototype encrypts fixed 64 KiB chunks with AES-256-GCM, a 256-bit content key, and a nonce that encodes the chunk index and final-chunk bit. It authenticates the file's relative path with every chunk. Local framing tests covered empty files, one byte, either side of a chunk boundary, exact multiples and a short final chunk. They rejected reordered chunks, a nonfinal record presented as the end of a file, altered tags, trailing bytes and a wrong path. A middle chunk could be read and authenticated by offset with its file key and authenticated file metadata.

F7 still needs the production object format and restore entry point. Bind the object's identity, encoding version and exact logical length in the authenticated manifest. Derive offsets only from accepted metadata and publish a restored file after its end is verified. A retry or crash restart that re-encrypts a changed object must use a fresh per-file key or a new per-object generation in the key derivation. Reusing a run key with only a path for derivation would reuse AES-GCM nonces if the same path were encrypted twice under that run key. [Framing used for the experiment](../benchmarks/crypto-wrap/main.go)

### Hybrid key envelopes and rotation (K16)

The age format uses a 16-byte file key of its own. For the F7 experiment, a detached age envelope carries a 32-byte content key as its payload. This gives a user with an age identity a standard way to unwrap the content key. The separate content stream still needs a documented F7 format and restore tool. The 256-bit content key does not increase the symmetric strength of the age envelope itself. [age file format](https://c2sp.org/age@v1.1.0#file-key)

A local age 1.4.0 fixture wrapped a 32-byte AES-GCM key to a daily hybrid recipient and an offline hybrid recovery recipient. Replacing the daily recipient produced a fresh 3,248 B envelope and left the 360,476 B ciphertext byte-identical. The new recipient and the recovery recipient both opened the new envelope. The old identity could still open a saved copy of the old envelope. A single hybrid-recipient envelope for the same key was 1,691 B.

Publish a new envelope before updating the authenticated manifest's reference so that an interrupted rotation can still open the previous snapshot. Bind the selected envelope to its object or run and verify the binding during restore. Header rotation changes access through the new manifest. Protecting the content from a former recipient who saved an old envelope or key requires encrypting the content with a new key. K45 measures the cost tradeoff between a per-file envelope and an envelope shared by a run. [Key wrapping measurements](#per-file-key-wrapping-k45)

### Offline recovery shares (K36)

Use a separate offline recovery recipient alongside the everyday recipient. Split the recovery identity's 32-byte secret into three SLIP-0039 mnemonic shares, any two of which reconstruct it. The backup writer needs only the recovery recipient's public key. Keep the shares in independent locations, and include the share format, set generation and verified recovery recipient fingerprint with the restore instructions. During a drill, reconstruct on an offline machine, compare the derived recipient with the recorded fingerprint, and verify the opening of an actual backup envelope before treating the shares as ready. [SLIP-0039 specification](https://github.com/satoshilabs/slips/blob/master/slip-0039.md) · [age hybrid identity format](https://c2sp.org/age@v1.1.0)

A disposable prototype used age 1.4.0 and `shamir-mnemonic` 0.3.0. All three possible pairs of 33-word shares recovered the identity and opened an age envelope containing a 32-byte file key. A single share, a duplicate, shares from different sets and a changed checksum word were rejected. A different recovery identity and tampered ciphertext both failed envelope verification. The fixture used the age library's internal Bech32 codec to exchange raw seeds. F7 needs a supported seed codec and an offline operator workflow once K16 defines the recovery recipient and envelope. [SLIP-0039 reference implementation](https://github.com/trezor/python-shamir-mnemonic)

### BLAKE3 range proofs for reads and restart (K34)

A Bao range proof carries the requested bytes and the hashes needed to verify them against a BLAKE3 file root. The verifier needs the expected root, file length, block size and requested range before it accepts data. For mounts, bind the root to the authorized export's file version. A root received alongside a proof from the same untrusted service cannot establish file provenance. Build the outboard index from a stable file version and invalidate cached ranges and proofs on a version change. [Bao verified streaming](https://github.com/oconnor663/bao) · [bao-tree API](https://docs.rs/bao-tree/0.17.0/bao_tree/)

A local `bao-tree` 0.17.0 trial used a 128 MiB minus 111 B fixture and verified that all three block sizes produced the ordinary BLAKE3 root. Server input counts measure logical bytes read by validated encoding from an in-memory source. The encoded response includes the data and proof, before protocol framing.

| Outboard block size | Outboard bytes | Unaligned 4 KiB read / response | Aligned 64 KiB read / response | Unaligned 64 KiB read / response |
|---|---:|---:|---:|---:|
| 1 KiB | 8,388,544 | 5,120 / 6,400 | 65,536 / 70,272 | 66,560 / 71,680 |
| 16 KiB | 524,224 | 16,384 / 6,208 | 65,536 / 66,432 | 81,920 / 67,840 |
| 64 KiB | 131,008 | 65,536 / 6,208 | 65,536 / 66,240 | 131,072 / 67,648 |

The trial also verified the last 5,000 bytes at an unaligned EOF and rejected a truncated response, an altered proof hash, altered response data and a same-size mutation inside the range. A mutation before the requested range left its proof valid while changing the whole-file root. Use 16 KiB as the starting block size for a mount prototype and compare it against smaller groups using the mount's real read sizes. Limit range counts and proof bytes at the transport boundary, and publish cache entries only after verification.

For resume, a tail proof establishes the bytes in that tail. Earlier retained blocks need a trusted record of verification tied to the expected root, staging file identity and range. F19's journal can publish a checkpoint after the staging data is durable, then reverify the unfinished tail. A restart must rehash or discard a prefix if its staging file or journal can no longer be trusted, including when an earlier block might have changed. Reusing a prefix in a new temporary file also still requires copying its bytes. The current NEED/DATA records carry an XXH3-128 prefix digest. A future negotiated proof mode needs compatible wire framing, version-bound mount metadata and an F19 journal before it can reduce resume I/O. [Current resume checks](../rs/xs-engine/src/resume.rs) · [Feature backlog](../backlog.md)

## 5. Installing and building

`xs-rs --install HOST` downloads from `XSYNC_RELEASE_URL` when a mirror is specified. The ordinary install without a mirror finds a binary in this order:

1. a release directory;
2. this binary, when it is static and the platform matches;
3. the GitHub release of this version;
4. this binary on the same platform.

### Signed release downloads (K20 and K21)

The installer fetches `SHA256SUMS`, `SHA256SUMS.ed25519.sig`, and `SHA256SUMS.ml-dsa-65.sig` first. It verifies both signatures with the public keys supplied at build time through `XS_RS_RELEASE_KEY_DIR`. The signed manifest identifies the release version. After authentication, the installer downloads the requested asset, hashes its contents in process, and uploads from the same verified descriptor. The remote runs the upload before renaming it into place. A development build without embedded keys can install a local artifact or its own same-platform binary.

The default URL and HTTPS mirrors keep HTTPS across redirects. An HTTP or `file:` mirror requires `--insecure-mirror` and passes the same signature and digest checks. An explicit mirror fails the install if any check fails, including with `--force`. `-v` reports the time spent verifying each signature.

The offline release script signs the manifest and verifies both signatures against the public keys used for the build. The release owner supplies those public keys to the build and keeps the private signing keys on the signing machine. The release build also pins the zstd and xxHash archives by SHA-256. [Rust release build and signing procedure](../rs/README.md#releases)

### Signed upgrades (K24)

`xs-rs --upgrade` checks the latest signed manifest and compares its version with the running executable. It keeps an equal version and refuses an older version unless `--force` is supplied. When it selects a replacement, it authenticates the downloaded asset, confirms it runs as the signed version, and renames the staged binary into place in the same directory. A concurrent child can briefly hold the staging file open for writing. The version check retries that OS error for up to one second. A directory lock and a final metadata check protect concurrent local upgrades. The owner needs write access to the executable's directory.

`--install` uses the same latest signed release check when it finds an existing remote executable and a release mirror or embedded trust keys are available. A fresh remote install continues to use the caller's release version. `XSYNC_RELEASE_DIR` selects a trusted local artifact for remote install, and a configured mirror selects the signed download path. `--insecure-mirror` permits HTTP or `file:` for either command while keeping all verifications active.

### Reproducible builds and attestation (K23)

The release build sets the source timestamp from the commit, normalizes build paths in C and Rust, omits debug information and uses a pinned Zig toolchain for Linux. Each slice comes with a record of its input revision, build tools, trusted keys, and the zstd, xxHash and AWS-LC package digests. The GitHub Actions workflow builds and smoke-tests candidates and attaches SLSA v1 Build Level 2 provenance to the binaries and records. A matching independent Freya build is required to establish reproducibility. [Rebuild and verify a release candidate](../rs/README.md#rebuild-and-verify-a-release-candidate) · [GitHub attestation levels](https://docs.github.com/en/actions/concepts/security/artifact-attestations#slsa-levels-for-artifact-attestations)

Two local amd64 builds from independent paths produced byte-identical static binaries and build records. Their SHA-256 was `99fde63b1abb3e52f59762c9049a374fb45062409579be23b516f254f4863edd`. The build inputs were identical dirty snapshots, including an isolated lockfile refresh. A clean Freya–CI comparison remains open.

## 6. What is not protected today

| Risk | Today | Where it would be addressed |
|---|---|---|
| A destination host that should not read the data | The receiver writes plain files. ssh protects only the wire. | F7, encryption at rest |
| A source file built to collide with XXH3 | `-c`, delta and resume trust XXH3 unless `--checksum-choice=blake3` is given | K6, done; K7 |
| A malicious peer sending crafted frames | Transfer readers check frame lengths before allocation and bound decompressed bodies, directory entries, paths, and retained hard-link state. | backlog-crypto K27–K29 |
| A tampered release | Download verification requires both detached signatures and the signed SHA-256 digest | Production signing key provisioning and release provenance remain open |
| A quantum adversary recording traffic now | Hybrid ML-KEM on every measured ssh pair. OpenSSH before 9.0 would fall back to X25519. | Covered for ssh on these hosts. backlog-crypto K3 shows it per run. |
| The same, over iroh | rustls with `aws-lc-rs` prefers X25519MLKEM768 | `--require-pq` refuses classical fallback (K12) |
| File data in clear | `XS_HELPER_TCP=plain-insecure` is a lab mode. Both ends check the TCP peer address and warn when using the mode. | Recheck when encrypted TCP matches its throughput (K39) |
| A quantum adversary forging host keys later | Ed25519 host and user keys | backlog-crypto K31 |
| The cipher costing the Pi CPU it needs elsewhere | ChaCha20 on all pairs | backlog-crypto K1, K2; backlog-optimize C8 |

### Linux receiver sandbox (K29)

An operator can confine a standalone receiving server to an existing directory with `--receiver-sandbox=ROOT`. A direct invocation can select that server command over SSH.

```sh
xs-rs -a --no-fallback --rsync-path='xs-rs --receiver-sandbox=/srv/incoming' \
  SOURCE/ HOST:/srv/incoming/
```

Set the flag in a server-controlled command when the sandbox is mandatory for a peer. The receiver validates the destination against the configured root. After setup it enters the new root in a private user namespace, drops namespace capabilities and applies a Landlock filesystem policy and seccomp syscall allowlist. Receiver workers inherit the restrictions. Staging files stay within the destination, and the server can write diagnostics to its existing stderr. The source guard retains the host path and identity so a same-host backup still excludes its own destination.

The Linux mode requires user namespaces, Landlock ABI 3 or later and seccomp on x86-64 or aarch64. A setup failure stops the copy before file writes. This mode takes filesystem pushes and uses numeric IDs within the namespace. The host journal and destination index, device writes and inherited data lanes are unavailable. SSH-negotiated direct TCP works through already-established sockets. Choose a dedicated root whose existing mounts and files all belong to that export.

Linux testing covered directory creation, fsync, hard links, symlinks, xattrs, same-host destination exclusion and rejection of out-of-root paths and symlink aliases. A live Freya copy used four AES-256-GCM direct TCP connections, required ML-KEM SSH key exchange and matched SHA-256. The aarch64 sandbox module passed a cross-target compile check. Native aarch64 execution, macOS sandboxing and default rollout remain open. [Linux Landlock](https://docs.kernel.org/userspace-api/landlock.html)

### Receiver allocation limits (K28)

The Rust and C++ transfer readers accept up to 8 MiB of DATA, 64 MiB of directory listings, and about 48 MiB of delta signatures per frame, plus framing overhead. They apply the same body limit to the declared decompressed size and zstd window before allocating the output buffer. Each directory can describe up to 262,144 entries and must carry enough bytes for its declared count. Directory IDs range from 0 through 1,048,575. Incoming path fields are limited to 4,096 bytes, with up to 1,024 bytes per entry name to accommodate multibyte filesystem names. [Zstandard frame format](https://www.rfc-editor.org/rfc/rfc8878.html#section-3.1.1.4.1) · [Apple HFS Plus volume format](https://developer.apple.com/library/archive/technotes/tn/tn1150.html)

Listings held for verification have a 64 MiB accounting budget. Each receiver also has a 256 MiB budget shared by queued listings, directory state held while files arrive, and records saved for directory finalization and deletion. A directory continues to count against the budget until its last owner releases it. Separate budgets cover hard-link records and deferred events (128 MiB), and streamed xattrs awaiting their references (128 MiB). The receiver reports a protocol error when a budget fills. These figures describe the accounted metadata. File data buffers, other operation-specific state, and process overhead contribute separately to total memory use.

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
| FN-DSA (Falcon) | Compact signatures | FIPS 206 in development |
| HQC | A second KEM on different maths, as a backup to ML-KEM | Selected March 2025, standardization underway |
| LMS, XMSS (SP 800-208) | Hash-based signatures, stateful | Final. Suited to firmware and release signing |
| NIST IR 8547 | Deprecates quantum-vulnerable public-key schemes after 2030 and disallows them under NIST standards after 2035 | Final, October 2026 |

In deployed protocols the pattern is **hybrid**: a classical exchange and a PQ one, both fed into the key. A break of either alone does not break the session. Deployments:

| Deployment | Hybrid | Since |
|---|---|---|
| OpenSSH | `sntrup761x25519-sha512` default | 9.0 (2022) |
| OpenSSH | `mlkem768x25519-sha256` default | 10.0 (2025) |
| OpenSSH | warns when a session is not PQ | 10.1 |
| TLS 1.3 with rustls and AWS-LC | `X25519MLKEM768` | Preferred with default features since 0.23.27 and with any AWS-LC feature selection since 0.23.48 |

#### Standards and deployment watch list (K33)

Reviewed 2026-12-11. Review again in June 2027.

- NIST still lists FN-DSA and HQC as undergoing standardization. The final IR 8547 applies the 2030 deprecation and 2035 disallowance dates to the listed strengths of classical signatures and key establishment. [NIST PQC project](https://csrc.nist.gov/projects/post-quantum-cryptography) · [Final IR 8547](https://csrc.nist.gov/pubs/ir/8547/final)
- Freya's OpenSSH 10.6p2 puts `mlkem768x25519-sha256` and both names for the sntrup761 hybrid first. The client offers the `ssh-mldsa44-ed25519` host key and certificate by default, with ordinary Ed25519 ahead of the bare hybrid key. Debian 13 stable uses 10.0p1. Trixie backports and sid publish 10.6p2. Apple's public OpenSSH source reports 10.0p2. Verify the installed client and server on the lab Mac when its route returns. [OpenSSH release notes](https://www.openssh.org/releasenotes.html) · [Client algorithm defaults](https://man.openbsd.org/ssh_config#HostKeyAlgorithms) · [Debian stable](https://packages.debian.org/trixie/openssh-client) · [Debian backports](https://packages.debian.org/trixie-backports/openssh-client) · [Debian unstable](https://packages.debian.org/sid/openssh-client) · [Apple OpenSSH source](https://github.com/apple-oss-distributions/OpenSSH/blob/main/openssh/version.h)
- iroh describes upstream hybrid TLS key exchange as available and the default rollout as pending. Its endpoint identities use Ed25519, and post-quantum identities are planned. The pinned xs helper explicitly uses the AWS-LC provider and selects the hybrid group for strict connections. [iroh migration plan](https://www.iroh.computer/blog/iroh-the-nsa-and-pqc) · [rustls 0.23.48](https://github.com/rustls/rustls/releases/tag/v/0.23.48) · [xs-helper provider](../rs/xs-helper/src/lib.rs)
- age 1.4.0 generates hybrid keys by default and warns on the legacy X25519 keys. The native hybrid combines ML-KEM-768 and X25519 using X-Wing, with `age1pq` recipients and `mlkem768x25519` stanzas. [age release notes](https://github.com/FiloSottile/age/releases/tag/v1.4.0) · [C2SP age format](https://c2sp.org/age@v1.1.0)
- The UK NCSC assessed the November 2026 lattice research as a theoretical advance with no practical attack on deployed ML-KEM or ML-DSA. Track the research alongside NIST's published errata for both standards. The review supports keeping the existing hybrid suites. [NCSC assessment](https://www.ncsc.gov.uk/sites/default/files/2026-12/NCSC-statement-on-recent-post-quantum-cryptography-research_0.pdf) · [FIPS 203](https://csrc.nist.gov/pubs/fips/203/final) · [FIPS 204](https://csrc.nist.gov/pubs/fips/204/final)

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

#### Key exchange and signature throughput (K40)

The [K40 runner](../benchmarks/crypto-primitives/pq_bench.py) uses one worker and an OpenSSL A/A control, followed by balanced, shuffled OpenSSL and AWS-LC arms. Each operation is timed for at least one second of wall time. The JSON report keeps each count and duration, the CPU affinity, and the load at the start and end of the run. [OpenSSL speed options](https://docs.openssl.org/4.0/man1/openssl-speed/)

```sh
cargo build --release --locked -p xs-crypto-primitives --bin xs-crypto-pq
python3 xs/benchmarks/crypto-primitives/pq_bench.py target/release/xs-crypto-pq --blocks 2 > crypto-pq.json
```

The AWS-LC 1.19.0 arm uses the pinned Rust API for ML-KEM and signatures, and rustls's AWS-LC groups for the X25519 and hybrid exchanges. The hybrid and X25519 responder timings include ephemeral key generation. The Rust receiver timings exclude preparation of the one-use key pairs. OpenSSL's X25519 KEM also runs an HKDF, so its rates describe a different operation from the raw X25519 TLS group. OpenSSL supplies SLH-DSA-SHA2-128s coverage because the pinned AWS-LC API does not expose that signature. [OpenSSL X25519 KEM](https://docs.openssl.org/3.5/man7/EVP_KEM-X25519/)

| Scheme | Raw public key (bytes) | Raw private key (bytes) | Ciphertext, response share, or signature (bytes) |
|---|---:|---:|---:|
| X25519 | 32 | 32 | 32 |
| ML-KEM-768 | 1,184 | 2,400 | 1,088 |
| X25519MLKEM768 | 1,216 | 2,432 | 1,120 |
| Ed25519 | 32 | 32 | 64 |
| ML-DSA-44 | 1,312 | 2,560 | 2,420 |
| ML-DSA-65 | 1,952 | 4,032 | 3,309 |
| SLH-DSA-SHA2-128s | 32 | 64 | 7,856 |

The ML-KEM and ML-DSA private sizes are expanded keys. The hybrid private size sums the X25519 scalar and expanded ML-KEM key. The Ed25519 private size is its seed. These sizes exclude DER, SSH, and TLS framing. The benchmark reads actual lengths from AWS-LC and rustls. A generated OpenSSL key and verified signature checked the three SLH-DSA lengths.

Measured 2026-12-11 (local time). Each table cell gives the median of two paired blocks in operations per second. Freya used OpenSSL 4.1.1, Orion 3.5.7, and Apollo 3.6.5. The median absolute A/A difference across operations was 24.6% on Freya, 0.6% on Orion, and 1.9% on Apollo. One-minute load rose from 46.9 to 57.7 on Freya and from 12.1 to 42.7 on Apollo. Treat their rates as provisional and use the Orion rates as the first low-load baseline.

**Key generation / encapsulation / decapsulation**

| Host and provider | X25519 | ML-KEM-768 | X25519MLKEM768 |
|---|---:|---:|---:|
| Freya · OpenSSL | 26,400 / 13,700 / 32,300 | 30,700 / 61,700 / 39,000 | 14,000 / 11,300 / 14,500 |
| Freya · AWS-LC | 147,000 / 34,900 / 45,900 | 75,300 / 75,400 / 59,600 | 47,500 / 22,100 / 23,400 |
| Orion · OpenSSL | 6,590 / 2,010 / 3,050 | 4,270 / 6,360 / 4,200 | 2,450 / 1,590 / 1,760 |
| Orion · AWS-LC | 22,000 / 7,170 / 10,700 | 13,500 / 12,200 / 11,000 | 7,740 / 4,390 / 5,210 |
| Apollo · OpenSSL | 28,200 / 14,400 / 30,900 | 22,800 / 32,600 / 21,600 | 12,300 / 10,100 / 12,600 |
| Apollo · AWS-LC | 135,000 / 33,200 / 43,400 | 69,900 / 68,300 / 56,000 | 43,700 / 21,900 / 22,600 |

**Sign / verify**

| Host and provider | Ed25519 | ML-DSA-44 | ML-DSA-65 | SLH-DSA-SHA2-128s |
|---|---:|---:|---:|---:|
| Freya · OpenSSL | 29,800 / 8,610 | 11,600 / 45,100 | 7,340 / 32,000 | 9.30 / 8,850 |
| Freya · AWS-LC | 134,000 / 32,000 | 11,900 / 44,600 | 8,220 / 25,300 | Unavailable |
| Orion · OpenSSL | 6,860 / 3,010 | 364 / 1,870 | 226 / 1,240 | 0.338 / 336 |
| Orion · AWS-LC | 21,900 / 4,610 | 2,230 / 6,220 | 1,400 / 3,680 | Unavailable |
| Apollo · OpenSSL | 29,000 / 10,400 | 1,710 / 8,970 | 1,080 / 5,530 | 3.79 / 3,920 |
| Apollo · AWS-LC | 126,000 / 29,700 | 10,300 / 37,700 | 7,170 / 23,300 | Unavailable |

On Orion, the three AWS-LC hybrid operations total about 0.55 ms of primitive work per exchange. OpenSSL took about 3 seconds to create an SLH-DSA signature and 3 ms to verify one. Connection latency and per-transfer overhead are measured separately in K41–K45. Neo, the Mac, and an A53 endpoint remain pending.

#### SSH setup and multiplexing (K41)

The [SSH setup runner](../benchmarks/lab/ssh_setup.py) fixes the cipher to ChaCha20-Poly1305 and starts a fresh OpenSSH connection for each timed command, or opens a master before timing its reused sessions. It checks the exchange in the SSH trace and verifies every `tiny-one` push against the pinned 19-byte file. `ssh true` produces no stdout, so its value is time to exit. The other two workloads measure the first stdout byte of a one-byte marker and the first xs-wire byte from the receiver. Timings start when the SSH child launches.

Generate `tiny-one` with `xs/benchmarks/lab/corpus.py`, stage a verified `xs-rs` binary on the peer, and create an empty scratch destination beside it. Run `ssh_setup.py HOST --xs LOCAL_XS --remote-xs REMOTE_XS --remote-root REMOTE_SCRATCH --source TINY_ONE --blocks 7`. Add `--delay-ms 50` for the delayed cell. The runner reuses the controller's SSH trust and writes the samples and master traces as a JSON report.

Freya ran seven shuffled paired blocks per path on 2026-12-11, after a classical A/A block. Orion used the Wi-Fi route. The delayed run used the same host and added 50 ms RTT to bytes on the real SSH connection through a local relay. Apollo used the LAN route. The A/A difference for `true` was 77.9 ms on Orion, 85.3 ms on the delayed route, and 6.7 ms on Apollo. This pass resolves the cost of reuse and the high-RTT cell, with substantial uncertainty around small differences among key exchanges. The lab still needs Freya→Neo and Mac→Apollo measurements.

**Median elapsed milliseconds, fresh / reused**

| Path from Freya | Exchange | `true` exit | Marker first byte | `tiny-one` first byte |
|---|---|---:|---:|---:|
| Orion | ML-KEM hybrid | 323.3 / 46.5 | 321.5 / 55.0 | 372.6 / 72.6 |
| Orion | sntrup761 hybrid | 330.8 / 70.1 | 360.0 / 62.0 | 334.9 / 50.2 |
| Orion | X25519 | 356.1 / 64.2 | 329.5 / 54.6 | 380.3 / 83.7 |
| Orion +50 ms | ML-KEM hybrid | 792.3 / 266.4 | 869.5 / 195.4 | 928.5 / 260.6 |
| Orion +50 ms | sntrup761 hybrid | 797.8 / 178.2 | 860.8 / 203.2 | 864.6 / 242.0 |
| Orion +50 ms | X25519 | 759.0 / 229.2 | 771.3 / 210.5 | 897.8 / 246.0 |
| Apollo | ML-KEM hybrid | 158.5 / 11.3 | 148.4 / 12.3 | 153.9 / 12.0 |
| Apollo | sntrup761 hybrid | 156.8 / 10.6 | 158.3 / 14.9 | 157.9 / 11.4 |
| Apollo | X25519 | 150.7 / 12.0 | 157.6 / 8.9 | 155.3 / 12.4 |

**Median SSH client CPU milliseconds, fresh / reused**

Fresh timings use the SSH child's user and system CPU. Reused timings also include the Linux master process's CPU delta during that session. The delayed cell includes the relay's contribution where accounted to the SSH child.

| Path from Freya | Exchange | `true` | Marker | `tiny-one` |
|---|---|---:|---:|---:|
| Orion | ML-KEM hybrid | 7.31 / 3.39 | 7.27 / 3.48 | 7.40 / 3.91 |
| Orion | sntrup761 hybrid | 8.55 / 3.55 | 8.30 / 3.58 | 8.52 / 3.77 |
| Orion | X25519 | 7.89 / 3.52 | 7.05 / 3.49 | 7.78 / 3.80 |
| Orion +50 ms | ML-KEM hybrid | 7.81 / 4.27 | 8.36 / 3.84 | 8.27 / 4.57 |
| Orion +50 ms | sntrup761 hybrid | 9.02 / 4.32 | 9.21 / 4.47 | 8.63 / 4.69 |
| Orion +50 ms | X25519 | 7.86 / 3.86 | 7.82 / 3.81 | 8.76 / 4.21 |
| Apollo | ML-KEM hybrid | 10.56 / 5.42 | 8.68 / 5.49 | 10.01 / 5.30 |
| Apollo | sntrup761 hybrid | 10.90 / 5.16 | 9.91 / 5.03 | 10.72 / 5.41 |
| Apollo | X25519 | 8.82 / 5.71 | 8.51 / 4.72 | 9.24 / 5.74 |

**Median OpenSSH `Transferred` bytes, sent / received**

The fresh `true` totals include key exchange, authentication, the command, and shutdown. The master totals include one handshake and all three reused commands. A reused command performs no new handshake, and its mux client provides no separate network byte count.

| Path from Freya | Exchange | Fresh `true` | Fresh `tiny-one` | Master with three sessions |
|---|---|---:|---:|---:|
| Orion | ML-KEM hybrid | 3,260 / 4,016 | 3,616 / 4,152 | 3,784 / 4,532 |
| Orion | sntrup761 hybrid | 3,236 / 3,968 | 3,592 / 4,104 | 3,768 / 4,484 |
| Orion | X25519 | 2,076 / 2,928 | 2,432 / 3,064 | 2,620 / 3,444 |
| Orion +50 ms | ML-KEM hybrid | 3,240 / 4,016 | 3,624 / 4,152 | 3,784 / 4,532 |
| Orion +50 ms | sntrup761 hybrid | 3,216 / 3,968 | 3,592 / 4,104 | 3,760 / 4,484 |
| Orion +50 ms | X25519 | 2,076 / 2,928 | 2,432 / 3,064 | 2,588 / 3,444 |
| Apollo | ML-KEM hybrid | 3,260 / 5,516 | 3,644 / 5,688 | 3,844 / 5,996 |
| Apollo | sntrup761 hybrid | 3,236 / 5,468 | 3,620 / 5,640 | 3,800 / 5,948 |
| Apollo | X25519 | 2,076 / 4,428 | 2,452 / 4,564 | 2,640 / 4,908 |

On Orion and Apollo the ML-KEM exchange added about 2.27 KB to a fresh `ssh true` connection. Reuse lowered the first-byte latency of the tiny transfer in every measured arm.

**Controlled Orion server CPU, median milliseconds per physical connection**

The [peer CPU helper](../benchmarks/lab/ssh_setup_peer.py) ran Orion's OpenSSH server in inetd mode with a temporary host key and a dedicated authorized key. The test connected through an already-open outer SSH master. Only the inner server process and its waited-for children contribute to `wait4` CPU, including the shell or receiver. The bridge and outer SSH session are outside that count. Three paired blocks produced 42 CPU records, including the six A/A connections. All inner client workloads succeeded and the copied data matched. The inetd processes exited 255 on disconnect, so the recorded CPU spans the fixture's teardown. The production daemon's per-connection CPU remains unmeasured.

| Exchange | Fresh `true` | Fresh marker | Fresh `tiny-one` | Master with three sessions |
|---|---:|---:|---:|---:|
| ML-KEM hybrid | 82.99 | 82.28 | 88.33 | 99.94 |
| sntrup761 hybrid | 85.70 | 85.75 | 92.35 | 104.48 |
| X25519 | 81.11 | 81.58 | 87.96 | 99.28 |

#### Transfer throughput with hybrid SSH (K42)

[E3j's lab specification](../benchmarks/experiments/E3j-hybrid-throughput.toml) covers Freya–Neo over the lab LAN with `mixed-bimodal` and the full eight-file `large-text` corpus. It compares the default hybrid exchange with forced X25519 on fresh, warm-cache copies. The [standalone Orion runner](../benchmarks/lab/ssh_throughput.py) uses ChaCha20-Poly1305 for both arms and disables SSH compression and connection reuse. It verifies the observed exchange and cipher from xs-rs on every sample. Each transferred destination is then checked against the source manifest outside the timed interval.

The Orion run uses Freya as the SSH client for both directions over Freya's Wi-Fi route. It covers the full 20,000-file `mixed-bimodal` corpus and the pinned `large-text:test` one-file 1 GiB corpus. It starts with two default-hybrid copies as an A/A control and then shuffles the two arms within each of eight paired blocks per cell. `ssh_throughput.py summary RUN_DIRECTORY` uses the lab's paired log-ratio analysis and requires both intervals to fall inside the 3% margin for a verdict of equivalence.

The runner records wall time and process CPU on the client and receiver or sender. On Orion, it also estimates server CPU per decimal GB from the change in the SSH service and login user's CPU counters, after subtracting the measured remote xs process. The cgroup estimate includes unrelated work within those scopes when the host is busy. Its raw counters and load observations stay in the sample record so the estimate can be checked before drawing conclusions.

The first Orion controls on 2026-12-11 took 18.35 and 20.51 seconds for the 1 GiB push, and 170.49 and 282.93 seconds for the mixed-corpus pull. Each pair used identical hybrid settings. The first run verified both source manifests at startup. Its explicit warm-up skipped the symlinked mixed tree, which the current runner follows. The interruption left one complete comparison, an 82.25-second hybrid and 94.24-second classical 1 GiB pull. The replacement client binary has a different digest, so its new run has its own journal and will be analyzed independently. Neo was unreachable on the recorded wired path.

#### TLS and QUIC handshakes with iroh (K43)

The [iroh handshake benchmark](../rs/xs-helper/examples/iroh-handshake.rs) uses the helper's AWS-LC TLS provider and limits both endpoints to one group per sample. It creates fresh endpoints, alternates group order between blocks, and checks the negotiated group and selected path at both peers. It times from the start of the dial through connection completion and receipt of a one-byte marker. It also snapshots the connection's transmit and receive datagram counts when the dial completes.

Run `cargo run -p xs-helper --example iroh-handshake -- 12` for the direct loopback comparison. Supply an N0 relay URL after the block count for the relay-only comparison. Both endpoints register with that relay before each timed dial. The relay count describes datagrams seen by the end-to-end QUIC connection. The relay's underlying network transport has its own packet counts.

Freya ran 12 paired blocks per route using the same iroh 1.4.1 build. The delay controls used Linux `netem` on loopback inside separate network namespaces. The N0 run used the US East production relay. Each cell verified both endpoints' chosen group and path and the marker byte.

| Route | Exchange | Median connect | Median first byte | Client datagrams sent / received at connect, most frequent count |
|---|---|---:|---:|---:|
| Direct loopback | X25519 | 2.47 ms | 3.66 ms | 5 / 1 |
| Direct loopback | Hybrid | 1.85 ms | 2.44 ms | 8 / 3 |
| Direct, 40 ms added RTT | X25519 | 44.90 ms | 90.11 ms | 3 / 1 |
| Direct, 40 ms added RTT | Hybrid | 71.44 ms | 116.22 ms | 4 / 3 |
| Direct, 100 ms added RTT | X25519 | 103.00 ms | 212.60 ms | 3 / 1 |
| Direct, 100 ms added RTT | Hybrid | 130.68 ms | 240.75 ms | 4 / 3 |
| N0 relay | X25519 | 97.71 ms | 202.40 ms | 3 / 1 |
| N0 relay | Hybrid | 135.26 ms | 267.90 ms | 4 / 3 |

The socket trace showed two client Initial datagrams before the hybrid server's first full-sized response. The classical server produced its first full-sized response after one client Initial. Hybrid negotiation added a median 26.6 and 27.9 ms to connect in the paired 40 and 100 ms controls, respectively. The delay stayed below one added network round trip in both controls. On the real relay, the paired median increases were 37.1 ms to connect and 62.5 ms to the first byte.

#### Hybrid SSH identities and release signatures (K44)

Freya's OpenSSH 10.6p2 client connected to Apollo's OpenSSH 10.6p1 server in 24 paired blocks after an Ed25519 A/A control. The [identity benchmark](../benchmarks/lab/ssh_identity.py) uses a private server on Apollo with temporary host and user keys. Each login establishes a fresh inner connection over the same existing SSH master, with ML-KEM hybrid key exchange and ChaCha20-Poly1305 held fixed. The SSH trace confirmed the host-key algorithm and user signature on all 50 connections, and each login returned the expected byte.

| Host and user identities | Median login wall time | Median first byte | Median client CPU | SSH bytes sent / received | `known_hosts` entry | `authorized_keys` entry |
|---|---:|---:|---:|---:|---:|---:|
| Ed25519 | 167.6 ms | 165.9 ms | 12.1 ms | 2,676 / 3,208 | 99 B | 81 B |
| ML-DSA-44 + Ed25519 | 172.8 ms | 171.3 ms | 14.0 ms | 9,092 / 9,640 | 1,867 B | 1,849 B |

The paired hybrid-to-classical wall-time ratio was 1.019, with a 95% interval of 0.975 to 1.066. The two identical control logins took 180.0 and 181.2 ms. With the hostname and key formatting held fixed, the hybrid key added 1,768 bytes to each line.

The [release signature fixture](../benchmarks/lab/release_signature.py) timed 24 OpenSSL verifications per scheme against a 248-byte `SHA256SUMS` with the nightly release's three asset names. Each original signature verified, and changing one digest digit caused verification to fail. The wall times include launching OpenSSL 4.1.1 and loading the public key, manifest, and signature.

| Signature | Raw signature file | Median OpenSSL verification wall time |
|---|---:|---:|
| Ed25519 | 64 B | 3.05 ms |
| ML-DSA-65 | 3,309 B | 3.14 ms |
| SLH-DSA-SHA2-128s | 7,856 B | 3.26 ms |

K20's actual `--install -v` verifier took a median 0.094 ms for Ed25519 and 0.099 ms for ML-DSA-65 over eight fixture installs on Freya. These measurements cover parsing the embedded public key and verifying the loaded signature and manifest in process. The fixture alternated loopback HTTP and `file:` mirrors. The SLH-DSA measurement above uses the standalone OpenSSL fixture.

#### Per-file key wrapping (K45)

The [copy benchmark](../benchmarks/crypto-wrap/main.go) wraps a random 256-bit file key with an age X25519 or hybrid recipient. Its third arm wraps one random key for the run with a hybrid recipient and derives each file key from that key and the relative path using HKDF-SHA-256. All arms use the same 64 KiB AES-256-GCM chunk stream and authenticate the relative path and final chunk. The age envelopes can be decoded independently. The benchmark's encrypted files are an experimental format for the comparison. [age Go API](https://pkg.go.dev/filippo.io/age@v1.4.0)

The benchmark times construction of an encrypted file tree and records CPU and bytes. It decrypts every file and compares the result to the source outside the timed interval. Freya completed three blocks per corpus and verified all 18 copies. The mixed corpus has 20,000 files. Reconstructed W6 has 400,000 regular files in 4,000 directories and 40,000,000 bytes of plaintext. Concurrent lab work caused substantial timing variation. Use the reported wall and CPU figures as provisional.

| Key wrapping on `mixed-bimodal` | Median wall time (range) | Median process CPU | Key envelope bytes per file | Total added bytes per file |
|---|---:|---:|---:|---:|
| Per-file X25519 | 35.55 s (15.85–39.81) | 8.33 s | 236 | 267.44 |
| Per-file hybrid | 14.69 s (11.08–58.25) | 7.46 s | 1,695 | 1,726.44 |
| Hybrid once per run, derived file keys | 10.46 s (5.79–20.09) | 4.29 s | 0.085 | 31.52 |

The once-per-run arm wrote a single 1,691-byte age envelope. Total added bytes include the age envelopes, the per-file envelope length field where applicable, and the content authentication tags.

| Key wrapping on reconstructed W6 | Median wall time (range) | Median process CPU | Total encrypted bytes | Added bytes per file |
|---|---:|---:|---:|---:|
| Per-file X25519 | 353.24 s (253.50–401.35) | 124.26 s | 140,800,000 | 252.00 |
| Per-file hybrid | 181.57 s (159.56–196.70) | 102.49 s | 724,400,000 | 1,711.00 |
| Hybrid once per run, derived file keys | 47.41 s (30.22–112.23) | 24.34 s | 46,401,691 | 16.00 |

One hybrid envelope per run removes 677,998,309 B of wrapping on W6 compared with per-file hybrid envelopes. Use the run envelope as the first F7 candidate for small files. Its file-key derivation still needs nonce-safe generation binding for retries, and envelope reuse gives recipients access to the entire run.

From `xs/benchmarks/crypto-wrap`, run `go run . -scheme hybrid -source SOURCE -scratch SCRATCH`, using `x25519`, `hybrid` or `run` for the arm. The timing includes creating the output tree, wrapping keys, encrypting the file contents, and closing the output files.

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

Use the [xs crypto PR template](../../.github/PULL_REQUEST_TEMPLATE/xs-crypto.md) for a change to a key exchange, signature, or long-lived ciphertext format. Update the affected row in the same PR. State which hybrid exchange or signature it uses, or give the reason a classical option remains available.

| Path | Protection in use | Hybrid post-quantum policy and open work |
|---|---|---|
| SSH control and data | OpenSSH negotiates the exchange, symmetric cipher, and peer authentication. The measured host keys in §3 use Ed25519. | `--require-pq` requires a fresh hybrid exchange (K3, K4). Default SSH still accepts older peers. Hybrid host and user authentication is K31. |
| F9 `--direct` | AES-256-GCM or ChaCha20-Poly1305. The root key travels over SSH, and current peers derive record keys with HKDF-SHA-256. | Inherits SSH's exchange and authentication. Use `--require-pq` to require hybrid SSH. Legacy direct peers keep the original AES suite (K9, K10, K25). |
| F8 iroh/QUIC | TLS 1.3 with rustls and AWS-LC, authenticated by the Ed25519 endpoint ID. | Prefers X25519MLKEM768. `--require-pq` permits only that group. Default mode keeps classical X25519 for older peers. K13 tracks identities and revocation. |
| Encrypted `xs-helper` TCP | AES-256-GCM or ChaCha20-Poly1305, with a fresh key shared over the iroh control connection. | Inherits the control connection's key exchange. Explicit `plain-insecure` mode applies only to private or loopback peers and is refused under `--require-pq` (K38, K39). |
| Paired `xsh:` service | QUIC and TLS 1.3 lanes authenticate pinned Ed25519 endpoints. The xs service authorizes owner peers. Each TCP lane proves possession of the authorized QUIC transfer's exporter secret. | Both paths require X25519MLKEM768. A failed TCP lane setup can fall back to authenticated QUIC. The paired identity signature remains classical. K14 tracks scoped exports and signed delegation. [xsh transport decision](../../tools/xsh/adr/0001-transport.md) |
| HTTPS downloads and S3 | rustls with AWS-LC and Web PKI trust roots. The S3 client authenticates requests with SigV4 HMAC-SHA-256. | TLS uses the group the endpoint and provider agree on. S3 transfers reject `--require-pq`. Request signing is symmetric. [Provider decision](adr-crypto-provider.md) |
| Release install and self-update | Release downloads for `--install` and `--upgrade` verify an Ed25519 and ML-DSA-65 signed manifest before checking the asset digest. HTTPS is the default. | Production signing key provisioning and verification of the first signed release remain open. |
| `xs-blast` prototype | AES-256-GCM with a pre-shared symmetric key. | The operator shares the key separately. |
| Frames, delta, resume, and `-c` | XXH3 detects accidental corruption and comparison mismatches. | `--checksum-choice=blake3` replaces the file digests (K6). K7 already negotiates a fresh seed for delta block and completion checks. |
| F7 encryption at rest | Planned. | K15 and K16 specify per-file 256-bit content keys with hybrid ML-KEM-768 + X25519 wrapping for long-lived backups. |

### 7.6 How xs-rs does post-quantum

OpenSSH and AWS-LC supply the cryptographic implementations used by xs-rs. The engine selects policies, checks negotiated groups when required, and implements the transfer framing and key schedule.

**Today, a transfer over ssh is post-quantum like this:**

1. xs-rs starts `ssh HOST xs-rs --server …`, or the command `-e` names.
2. ssh's key exchange runs `mlkem768x25519-sha256`. The session key comes from both an ML-KEM-768 encapsulation and an X25519 exchange, hashed together with SHA-256. Recovering it needs both broken.
3. Every byte of the xs-wire protocol then travels under ChaCha20-Poly1305 (or AES-GCM with K1), keyed from that session key. Both ciphers are symmetric, so Grover's algorithm only halves their key strength. A 256-bit key keeps 128 bits of security, and even AES-128 is still in NIST's lowest post-quantum category.
4. The XXH3 checksums inside the protocol play no part in confidentiality, so they need no post-quantum replacement.

The confidentiality claim depends on the exchange negotiated for that session. K3 reports it and K4 refuses a classical fallback when `--require-pq` is set. Host and user authentication are separate from the exchange. K31 tracks moving them to hybrid keys.

**The rules that follow from it:**

1. **Hybrid, never PQ-only, never classical-only** for any new key exchange or long-lived key.
2. **xs-wire selects algorithm suites through HELLO** (K32). The registry maps agreed feature bits to the suite used on the connection.
3. **The inventory in §7.5 is kept current** by every PR that adds a key, signature or stored ciphertext (K30).
4. **What to do first:** make today's PQ visible and enforceable (K3, K4). Then build F7 and the new transports the hybrid way from the start. Move authentication (K31, K20) as the operating systems ship hybrid keys.

## 8. Rules for new cryptographic code

- **No home-made primitives or protocols.** Use TLS 1.3, ssh, age, or a reviewed library's AEAD and KEM. Write the framing, not the cryptography.
- **Use rustls with `aws-lc-rs` for TLS and `aws-lc-rs` for transport cryptography.** The helper, xs-blast, direct TCP, S3, and HTTP downloads use this provider. The current build uses the standard `aws-lc-rs` configuration. [Provider decision](adr-crypto-provider.md)
- **Hybrid key exchange for anything new.**
- **Algorithms are negotiated, not hardwired.** In xs-wire that means HELLO feature bits that name the suite. That way the next change is a new bit, not a new protocol version, and the C++ peer simply never sets it.
- **Use authenticated encryption by default.** For local benchmarks, `XS_HELPER_TCP=plain-insecure` enables unencrypted data streams. It requires a numeric `XS_HELPER_TCP_ADDR=IP:PORT`, limits peers to private or loopback addresses, and is incompatible with `--require-pq`. Use `XS_HELPER_TCP=aes` for encrypted TCP.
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
