# Performance: QUIC, post-quantum and ssh

xcalibur moves data between machines over ssh by default. It can also use QUIC, and both can protect
their keys against a future quantum computer. This page compares them: what each one costs, and why.

Written 2026-12-14. Every figure was measured by this project unless it says otherwise.

## The short version

- **Post-quantum key exchange costs almost nothing.** It adds about 2.3 KB and well under a millisecond of
  CPU to each new connection. The data that follows is encrypted exactly as before.
- **ssh already uses it.** OpenSSH has chosen a post-quantum exchange by default since version 10.0, so
  turning it off would not make a transfer faster.
- **Over QUIC it can add a short wait.** The larger first message no longer fits in one packet. Connecting
  took about 27 ms longer in our tests with a 40 or 100 ms round trip.
- **QUIC connects sooner than ssh, and moves bulk data less efficiently.** A new connection took 105 ms
  against ssh's 162. Streaming data was about as fast as ssh with its default cipher, and reached only half to
  three quarters of the speed of ssh with AES-GCM.
- **The reason is where the work happens, not the encryption.** The kernel and the network card handle TCP in
  large pieces. QUIC runs inside the program and handles every packet itself.
- **So we use both.** QUIC finds the peer, opens the connection and carries control messages. Large file
  data goes over encrypted TCP connections beside it.

QUIC and post-quantum cryptography are separate choices. QUIC is a way to carry data. Post-quantum is a way
to agree on keys. Either transport works with or without it, so the rest of this page looks at them one at a
time.

## The methods compared

| Method | Carries the data on | Encrypts with | Key exchange | State |
|---|---|---|---|---|
| **ssh** | One TCP connection | ChaCha20-Poly1305 by default, or AES-GCM | Post-quantum hybrid since OpenSSH 10.0 | The default |
| **`xs-rs --direct`** | Several TCP connections, set up over ssh | AES-256-GCM | Inherited from ssh | Available |
| **`xs-helper`** | QUIC, or TCP beside it with `XS_HELPER_TCP=aes` | TLS 1.3 on QUIC. AES-256-GCM or ChaCha20-Poly1305 on TCP | Post-quantum hybrid preferred | Available |
| **`xsh`** | QUIC for shells, pipes and control. TCP for file data | TLS 1.3 | Post-quantum hybrid only | In development, on the [`xsh` branch](https://github.com/s4njee/xcaliburv2/tree/xsh/xsh) |

"Hybrid" means that two exchanges run together, the classical X25519 and the post-quantum ML-KEM-768. An
attacker has to break both.

The QUIC library is [iroh](https://github.com/n0-computer/iroh) with its `noq` QUIC stack. Other QUIC libraries may
behave differently.

## Post-quantum key exchange

### What it costs

**Computing the keys.** This is the total for one exchange, adding up both sides, on one core:

| Processor | Library | X25519 | Hybrid | Added |
|---|---|---:|---:|---:|
| Ryzen 9 7950X | AWS-LC | 0.06 ms | 0.11 ms | 0.05 ms |
| Ryzen 9 7950X | OpenSSL | 0.15 ms | 0.23 ms | 0.08 ms |
| Raspberry Pi 4 | AWS-LC | 0.28 ms | 0.55 ms | 0.27 ms |

The Ryzen was busy with other work, so its figures are approximate.

**Bytes on the wire.** A new ssh connection sent 1,184 more bytes and received 1,088 more. Those are the sizes
of an ML-KEM-768 public key and its reply. For a 1 GiB copy, that is 0.0002% more data.

**A whole ssh connection.** Running `true` on the other machine over new connections:

| Network | Connections each | X25519 | Hybrid |
|---|---:|---:|---:|
| 10 GbE, both machines busy | 15 | 169 ms | 169 ms |
| LAN | 7 | 151 ms | 159 ms |
| Wi-Fi, to a Raspberry Pi 4 | 7 | 356 ms | 323 ms |
| The same, with 50 ms added | 7 | 759 ms | 792 ms |

The differences go both ways and are within the noise. Two identical sets of connections differed by 7 ms on
the LAN, and by 78 to 85 ms on the other two routes.

**A whole QUIC connection.** Here there is a difference. These are medians of 12 connections each, with iroh 1.4.1.
The direct tests ran on one machine with a simulated network delay:

| Route | X25519 | Hybrid | Typical increase |
|---|---:|---:|---:|
| Direct, 40 ms round trip | 44.9 ms | 71.4 ms | 26.6 ms |
| Direct, 100 ms round trip | 103.0 ms | 130.7 ms | 27.9 ms |
| Through a public relay | 97.7 ms | 135.3 ms | 37.1 ms |

The increase is the median difference between paired connections, so it can differ slightly from the gap between
the two columns. Over loopback, with no network delay, the hybrid connected in 1.9 ms against 2.5. We treat that as
noise.

### Why QUIC notices and ssh does not

QUIC starts with 1,200-byte packets, because that size works almost everywhere. The classical first message fits
in one. The hybrid key share alone is 1,216 bytes, so the first message needs two, and the server waited for
both before it sent its first full-sized answer.

ssh sends its keys over a TCP connection that is already open. TCP may send about ten packets before it waits for
an answer, so 1 KB more does not cost another round trip.

Two details about the QUIC delay:

- **It is not an extra round trip.** It stayed near 27 ms when the round trip grew from 40 to 100 ms. That points to
  a fixed wait somewhere in the QUIC stack. We have not found where.
- **It should matter more on a network that loses packets.** If either of the two packets is lost, the handshake
  waits for a resend. We have not measured this.

### Why transfers are not slower

The key exchange runs once, when a connection opens. Both kinds produce the same sort of key, and AES-GCM or
ChaCha20-Poly1305 then encrypts the data. Those ciphers do not change. A quantum computer weakens them far less
than it weakens key exchange, and they need no replacement.

We have not finished a full comparison of transfer speeds with and without the hybrid. The claim rests on the
protocol's design and the handshake measurements above.

### Signatures are a separate matter

Key exchange protects recorded traffic from being read later. Signatures prove which machine is at the other end,
and ours are still Ed25519, which is not post-quantum. OpenSSH 10.6 offers a hybrid signature, ML-DSA-44 with
Ed25519, and we measured it over ssh:

| Host and user keys | Login | Client CPU | Sent | Received |
|---|---:|---:|---:|---:|
| Ed25519 | 167.6 ms | 12.1 ms | 2,676 B | 3,208 B |
| ML-DSA-44 + Ed25519 | 172.8 ms | 14.0 ms | 9,092 B | 9,640 B |

The login time ratio was 1.02, with a 95% interval of 0.98 to 1.07, so no slowdown was shown. The cost is about
6.4 KB more in each direction.

QUIC will probably feel these larger messages more than ssh does, for the same reason as above. Before it knows
that a client's address is real, a QUIC server may send only three times what it has received
([RFC 9000](https://www.rfc-editor.org/rfc/rfc9000#section-8.1)). We have not tested it.

## QUIC

### Connecting

Between two busy Ryzen 9 7950X machines on 10 GbE, medians:

| | ssh | QUIC (`xsh`) |
|---|---:|---:|
| Run `true`, new connection | 162 ms | 105 ms |
| Run `true`, connection already open | 17 ms | 16 ms |
| A login shell answers, new connection | 202 ms | 138 ms |
| A typed key comes back | 9 ms | 1.5 ms |

**QUIC needs fewer round trips.** It opens the connection and agrees on keys at the same time. In our tests it
connected in one round trip and had its first byte of data after two. ssh opens TCP, agrees on keys, logs in and
then starts the command, one after another. Adding 50 ms to the network slowed a new ssh connection by
roughly eight to nine round trips. That includes starting and leaving a shell, so it is not a like-for-like count,
but the difference grows with distance.

**Keeping a connection open matters more than the protocol.** With a warm connection the two are level.

**The typing difference is partly a choice.** ssh sends keystrokes on a 20 ms clock to hide typing rhythm from
anyone watching the network. `xsh` does not, so it is faster and reveals more.

### Moving data

**Streaming through a pipe** on the same two machines, with 9,000-byte network packets enabled. CPU is the
total for both ends. This is a fair test of QUIC itself, because all the data goes through it:

| | ssh, default cipher | ssh, AES-256-GCM | QUIC (`xsh`) |
|---|---:|---:|---:|
| Speed, download | 403 MiB/s | **683 MiB/s** | 332 MiB/s |
| Speed, upload | 223 MiB/s | **402 MiB/s** | 309 MiB/s |
| CPU per GiB, download | 3.0 s | **1.0 s** | 2.8 s |
| CPU per GiB, upload | 3.2 s | **1.8 s** | 3.5 s |

The load changed a lot during this run and the ranges overlap. A later run gave ssh 418 and 291 MiB/s, and QUIC
388 and 330.

**On other machines** QUIC fell further behind:

| Machines | ssh | QUIC | TCP beside QUIC |
|---|---:|---:|---:|
| Two Macs, direct cable, push | 365–374 MB/s | 32–97 MB/s | 380–383 MB/s |
| Two Macs, direct cable, pull | 396–693 MB/s | 52–91 MB/s | 710–718 MB/s |
| Raspberry Pi 4 | 72–89 MB/s | 24–28 MB/s | |

**On a Raspberry Pi 5** both fill the 1 GbE link, but QUIC leaves less of the machine for anything else. Sending
1 GiB took 8.0 s of CPU in the QUIC process, against 2.9 s for ssh and 1.2 s for ssh with AES-GCM.

### Why QUIC costs more per byte

**1. The kernel does less of the work.** With TCP, a program hands the kernel a large block. The kernel or the
network card cuts it into packets, and the kernel handles acknowledgements and resends as they arrive. QUIC runs
on UDP, so the program cuts, numbers, encrypts, acknowledges and resends every packet itself. On a busy machine it
also has to wait for a free core before each step: 5–6 s per GiB in our client, against 0.6–1.1 s for ssh.

**2. The pieces are small.** At 10 Gb/s, ordinary packets arrive about 860,000 times a second, which leaves
1.2 µs for each one. The Macs spent about 33 µs per packet, which limits one connection to about 44 MB/s.

Packet size made the largest difference of anything we tried. This is one run between the same two machines:

| | 1,472-byte packets | 6,500-byte packets |
|---|---:|---:|
| Speed, download | 179 MiB/s | 334 MiB/s |
| Speed, upload | 169 MiB/s | 255 MiB/s |
| CPU per GiB, download | 5.6 s | 3.4 s |
| CPU per GiB, upload | 5.9 s | 4.4 s |

Large packets only work where every device on the path allows them, which rules out the internet and most home
networks. They also needed a small patch to iroh.

**3. Packets are handed over in small batches.** Linux can accept many UDP packets in one call. The QUIC library
sends at most 10 at a time, or about 15 KB with ordinary packets. In a raw network test, larger batches raised
UDP from 1.5 to 8.4 Gb/s in one direction, the same speed as TCP, and cut its CPU time to a third. In the other
direction UDP reached 4.9 Gb/s and TCP 9.3. Even in batches, UDP used two to six times as much CPU per GiB as TCP.

**4. Encryption is a small part.** QUIC encrypts each packet separately, which is less efficient than the 16 KiB
records that TLS uses over TCP: 4.6 GB/s against 10.2 for AES-256-GCM on one core. That is still at most 0.24 s
per GiB at each end, out of the 2–3 s that QUIC spent with ordinary packets.

This changes on a processor without AES instructions, such as the Raspberry Pi 4. There, ChaCha20-Poly1305 is about
5.5 times faster than AES-256-GCM, and choosing the wrong cipher is expensive.

We have not profiled the remaining CPU time. System calls, bookkeeping for each packet and waking threads are the
likely causes.

### Why file copies use TCP beside QUIC

Moving file data to TCP keeps QUIC's fast start and its way of finding peers, and gives the bulk work back to the
kernel. Both connections use the same post-quantum key exchange, or take their keys from one that did. Several
TCP connections can also use several cores, where ssh encrypts everything in one stream.

Copying one 2 GiB file between the two Ryzen machines, medians of 6 rounds:

| `scp` | `scp` with AES-128-GCM | `xs-rs` over `xsh` |
|---:|---:|---:|
| 292 MiB/s | **428 MiB/s** | 346 MiB/s |

This is not won yet: ssh with a fast cipher is still ahead. The same approach without QUIC does better. In a separate
test, `xs-rs --direct` copied 1.2 GB of large files in 1.50 s, about 800 MB/s, where `xs-rs` over ssh took 3.28 s.
We do not yet know why the TCP connections beside QUIC are slower than `--direct`.

## Which one to use

| You want to | Use | Why |
|---|---|---|
| Copy files on a fast local network | `xs-rs --direct` | The fastest way we have, and the least CPU in our tests |
| Copy files with nothing to set up | ssh | It works everywhere and is already post-quantum |
| Speed up ssh between machines with AES instructions | `ssh -c aes256-gcm@openssh.com` | 1.7 to 1.8 times the speed of the default cipher here |
| Reach a machine behind a home router | `xs-helper` | QUIC can find a direct path, or use a relay |
| Copy a lot between machines that both allow TCP | `xs-helper` with `XS_HELPER_TCP=aes` | Avoids QUIC's cost for each packet |
| Send from a Raspberry Pi 4 | ssh with its default cipher | QUIC was about a third of the speed |
| Refuse a connection that is not post-quantum | `--require-pq` | It costs little itself, but with ssh it always opens a new connection instead of reusing one |

Keep post-quantum key exchange on everywhere. Nothing we measured is a reason to turn it off.

## How far to trust these figures

- **The machines were busy.** Most of the 10 GbE tests ran on two machines under heavy load. This shows how the
  methods behave when the processor is in demand, and favours whatever needs the least CPU. Idle machines
  may give different results.
- **Compare within a table, not between tables.** The same ssh pipe measured 402 MiB/s in one run and 314 in the
  next.
- **One machine's network adapter is unusual.** It is a USB adapter that can split large TCP writes but not UDP
  ones, which may hold QUIC back when that machine sends.
- **The Mac and Raspberry Pi 4 figures are older.** They come from early versions of the QUIC helper, with
  ordinary packets.
- **Disks are left out.** The pipes and the copies over 10 GbE never wrote to a disk.

**Not measured yet:**

- QUIC against ssh on a long or lossy internet path, where QUIC's design should help most. Copies over `xsh` have
  been checked with added delay and loss, but only for correct results and not against ssh.
- Transfer speed with and without the post-quantum exchange, as a completed test.
- Post-quantum signatures over QUIC.
- Two idle machines on 10 GbE.
- Where QUIC's CPU time goes, with a profiler.

## Where the figures come from

- [Cryptography in xs-rs](xs/docs/crypto.md) covers the ciphers, the post-quantum algorithms and the Mac and
  Raspberry Pi 4 transfers.
- [`quic-bench.sh`](xs/rs/xs-helper/quic-bench.sh) and [`linux-bench.sh`](xs/rs/xs-helper/linux-bench.sh) compare
  ssh, QUIC and TCP beside QUIC for file copies.
- [Tuning notes](https://github.com/s4njee/xcaliburv2/blob/xsh/xsh/tuning-notes.md) and the [tuning backlog](https://github.com/s4njee/xcaliburv2/blob/xsh/xsh/backlog-tuning.md), on the `xsh` branch, hold the
  tests between the two Ryzen machines: pipes, packet sizes, waiting, file copies and raw network speed.
- [How xsh is built](https://github.com/s4njee/xcaliburv2/blob/xsh/xsh/ARCHITECTURE.md), on the same branch, explains the choice of QUIC and the libraries.
- The connection tests with X25519 and the hybrid, the signature test, and the latest `xsh` connection times were
  made between 2026-12-11 and 2026-12-14. Their notes are not on GitHub yet.

To repeat a measurement, alternate the methods instead of running each one in a block, give every program the same
priority, and check the interface's packet counters to see which link and packet size were really used. The
last two each misled us once.
