# Tuning notes

What measuring `xs` and `xsh` between two busy machines has shown, for whoever tunes either next.
[backlog-tuning.md](backlog-tuning.md) holds the plan; this file holds only findings. Started
2026-12-13.

Two sessions write here: **xs** (file copies) and **xsh** (shell, pipes, forwards). Each edits its
own sections, named in their headings, with small edits. "Open questions" belongs to both.

Every number says how it was measured. Where something was not measured, it says *guess*.

## The machines and the cable (xs)

Two Ryzen 9 7950X machines, *sender* and *receiver*, joined by one 10 Gb/s cable at MTU 9000. Both encode video
all the time, with a load of 45 to 85 on 32 threads. Both use cubic and fq_codel, and allow 4 MiB socket buffers.

**The sender's network port is a USB adapter (r8152).** It has one receive queue and one transmit queue, so one
core handles all of its interrupts. It can split large TCP writes itself (TSO), but not UDP
(`tx-udp-segmentation: off [fixed]`). The receiver has a PCIe card (ixgbe) with 32 queues and UDP segmentation.
Expect different results with a better card in the sender.

`iperf3` at normal priority, median of three runs in each direction. CPU is both `iperf3` processes together, and
leaves out interrupt work that the kernel does elsewhere.

| | Sender → receiver | CPU/GiB | Lost | Receiver → sender | CPU/GiB | Lost |
|---|---|---|---|---|---|---|
| TCP | 8.36 Gb/s | 0.61 s | | 9.31 Gb/s | 0.29 s | |
| UDP, 1452-byte packets | 1.54 | 3.69 | 48% | 1.74 | 5.56 | 38% |
| the same, with GSO and GRO | 8.38 | 1.08 | 1.5% | 4.91 | 1.69 | 13% |
| UDP, 8952-byte packets | 6.12 | 0.57 | 14% | 3.48 | 0.60 | 9% |
| the same, with GSO and GRO | 8.02 | 1.15 | 0.9% | 4.13 | 1.75 | 25% |

- Batching (GSO and GRO) matters more than anything else for UDP with normal packets: three to five times the
  speed, for less than a third of the CPU. It nearly fills the cable in one direction.
- Large packets without batching use the least CPU per GiB, about as much as TCP when sending from the USB adapter,
  but lose many packets. `iperf3` does not slow down when packets are lost, and QUIC does, so read these as costs
  and not as what QUIC would reach.
- With batching, large packets gained nothing more. We do not know why.
- An earlier run from a shell in class `IDL` gave only 4.2 Gb/s for batched UDP, half of the real figure.
  See "Scheduler turns" before measuring.

## TCP lanes and sealing (xs)

This is `xs-rs --direct`, which seals file data with AES-256-GCM on its own TCP connections beside the ssh session.
The lanes that `xs-rs` uses over xsh are separate code (TLS 1.3, started one at a time) and were not tuned here.

**Use two or three connections, not eight.** Sender to receiver, both busy, 7 rounds, medians. Each cell is time,
then CPU at both ends. `-j` also sets the number of threads that read files, so it is not only the connections that
change.

| | Large (1.2 GB) | Mixed (1.3 GB) | Small (317 MB, 40,000 files) |
|---|---|---|---|
| 1 (`-j1`) | 1.63 s / 2.52 s | 1.92 / 3.17 | 1.16 / 1.79 |
| 2 (`-j2`) | 1.54 / 2.76 | 1.67 / 3.52 | 0.88 / 1.85 |
| **3, the new default** | 1.51 / 2.82 | 1.62 / 3.65 | 0.76 / 2.01 |
| 8 (`-j8`) | 1.43 / 2.95 | 1.66 / 4.40 | 0.77 / 2.38 |

Eight was the default. It is 5% faster on large files, and costs a fifth more CPU on mixed and small ones. One
connection is the cheapest, and already faster than one rsync.

**Avoid copies in memory.** Opening and sealing records in place, reading files straight into the block that is sent,
and reusing buffers, together with fewer connections, took a quarter off the CPU on large and mixed files (4.01 → 3.05 s
and 5.14 → 3.81 s, 6 rounds) at about the same speed. The table above shows what the connections alone account for. The sender's peak memory on mixed files fell from 364 to 54 MiB, because the
connections now share one 24 MiB budget for waiting data instead of having 48 MiB each.

**Wake one waiting thread, not all of them.** When a queue had room again, the writer woke every waiting thread, and
all of them wanted the lock that the writer needed next. Waking one, which wakes the next while there is room, took 9%
off mixed files over ssh (p = 0.0015 over two shuffled runs, 24 and 56 copies). It needs a test that no thread is left
asleep.

**Tried without gain:** `SO_RCVLOWAT`, to wake the reader less often, and 0.1 ms scheduler turns (5% at best over five
rounds, p = 0.21). Both are removed. An early result in favour of short turns came from runs at the wrong priority.

## ssh and rsync baselines (xs)

**rsync at its best** here is `-a -W --checksum-choice=none` over `ssh -c aes128-gcm@openssh.com`, and for the shortest
time four of those at once. `rsync` must run from a copy under another name on the sender (see "Scheduler turns").

Sender to receiver, both busy, written to memory, 6 rounds, medians. Each cell is time, then CPU at both ends with ssh
included.

| | Small | Mixed | Large |
|---|---|---|---|
| **`xs-rs --direct`** | 0.74 s / 2.2 s | 1.60 / 3.8 | 1.50 / 3.1 |
| `xs-rs` over ssh | 0.99 / 2.7 | 2.90 / 5.0 | 3.28 / 4.5 |
| one rsync | 2.27 / 3.3 | 3.57 / 4.9 | 2.88 / 3.7 |
| four rsyncs | 1.36 / 4.6 | 2.97 / 6.9 | 1.99 / 5.5 |

Receiver to sender, 6 rounds:

| | Small | Mixed | Large |
|---|---|---|---|
| **`xs-rs --direct`** | 0.56 s / 1.5 s | 1.32 / 2.4 | 1.26 / 1.9 |
| `xs-rs` over ssh | 0.68 / 1.7 | 1.64 / 3.4 | 1.64 / 2.9 |
| one rsync | 1.43 / 2.2 | 2.04 / 3.3 | 1.52 / 2.3 |

The two `xs-rs` rows are from the build with the changes above. The first table's build also had short turns, which
made no difference (see above).

- **With `--direct`, xs-rs wins every column**, in time and CPU.
- **Over plain ssh it wins on small and mixed files, and not on large ones.** There one ssh stream is the limit, the
  times overlap, and rsync uses 15–20% less CPU.
- **When nothing has changed**, xs-rs takes 0.2 s and rsync 0.3–0.4 s, but xs-rs uses about twice the CPU (0.23 against
  0.10 s on mixed, 0.47 against 0.19 s on small).
- **Times vary a lot on busy machines.** The same ssh copy took 2.4 to 5.9 s. Shuffle the order, and compare only within
  one run.

**One 2 GiB file, `xs-rs` over xsh against `scp`**, 6 rounds, MiB/s:

| `scp` | `scp -c aes128-gcm@openssh.com` | `xs-rs -e xsh` |
|---|---|---|
| 292 (254–301) | **428** (407–478) | 346 (328–382) |

The earlier 517 against 282 was measured at a low priority. xsh loses to ssh with AES-GCM here, while `--direct` copies
large files at about 800 MiB/s on the same cable, so the lanes over xsh have room to improve.

**Not measured:** writing to a disk, other networks, and quiet machines apart from one run (mixed files over ssh: xs-rs
1.5 s, rsync 2.8 s).

## Kernel TLS (xs)

Not worth building now, on these machines.

- Neither network card can encrypt TLS itself. The kernel would do the same AES on the same cores, and only save
  some copying and system calls.
- On the sender, an ordinary user cannot turn it on: the `tls` module is not loaded, and `TCP_ULP` fails with
  `ENOENT`. On the receiver the module is loaded already, and it works. A program that uses it needs the ordinary
  path as well.
- AES-256-GCM runs at about 10 GB/s on one core, so encryption is a small part of the cost (next section).

Look at it again for a machine whose network card encrypts.

## Post-quantum handshakes (xs)

The cost is too small to measure in a connection. There is no reason to make it optional.

| One core, `openssl speed` | Make a key | Server's half | Client's half |
|---|---|---|---|
| X25519 | 38 µs | 76 µs | 34 µs |
| ML-KEM-768 | 33 µs | 16 µs | 28 µs |
| X25519MLKEM768, both | 78 µs | 89 µs | 64 µs |

- `ssh HOST true`, 15 new connections each: 169 ms with `mlkem768x25519-sha256` (160–341) and 169 ms with
  `curve25519-sha256` (152–457). Client CPU was 11.8 and 10.8 ms. Both differences are noise.
- ML-KEM-768 adds 1184 bytes to the client's first message and 1088 to the answer. A QUIC client's first message
  no longer fits into one 1200-byte packet and takes two. If either is lost, the handshake waits for a resend.
  *Guess:* this shows on networks that lose packets, and not here.
- Only the handshake changes. Data is encrypted as before.

Encryption on one core, also from `openssl speed`:

| | 1400-byte records | 16 KiB | 256 KiB |
|---|---|---|---|
| AES-256-GCM | 4.6 GB/s | 10.2 GB/s | 11.8 GB/s |

A QUIC packet is encrypted alone, so QUIC pays the left column and a TLS record over TCP the middle one.
ChaCha20-Poly1305 reached 4.3 GB/s, and AES-128-GCM 11.7.

## QUIC (xsh)

Versions: iroh 1.4.2, noq 1.4.0, noq-proto 1.6.0. Unless it says otherwise: `bench/ssh.py`, freya and
apollo both encoding, 1 GiB of zeros, 8 rounds, medians, at nice 0.

**Packet size decides the speed.** Going from 1472 to 6500 bytes took pipes from 179 to 334 MiB/s down
and from 169 to 255 up. CPU at both ends fell from 5.6 to 3.4 s per GiB down, and from 5.9 to 4.4 up.
Three things make it hard to get:

1. **`MtuDiscoveryConfig::upper_bound` does nothing alone.** The receiver announces
   `max_udp_payload_size`, 1472 by default, and the sender never goes above it. noq can change it on
   `EndpointConfig`, but iroh builds that itself and offers no setting. The workspace now carries a patched
   iroh with `Builder::max_udp_payload_size` (`crates/common/x-link/vendor`), and x-link uses it on machines
   with a jumbo interface. Both ends need it, so QUIC lanes of `xs-rs` over xsh get it too.
2. **Above 6553 bytes it collapses to 1200.** noq sends up to 10 packets per system call
   (`MAX_TRANSMIT_SEGMENTS`), and UDP allows 64 KiB per call. A bigger batch gets `EMSGSIZE`, which
   noq-udp ignores on purpose because MTU probes cause it too. The loss looks like a black hole, and
   discovery restarts from 1200 a minute later. Seen on the cable: a limit of 4000 gave packets of
   about 3950 bytes, 6500 gave 5100–6200 on average, and 8952 gave 1200–1240. The cause is read from
   the code; that 6500 works and 8952 does not fits it.
3. **It costs memory.** noq's receive buffer is packet limit × 64 × 32: 3 MB at 1472 and 13 MB at 6500.
   The client's peak went from 28 to 46 MiB.

This gain is not the one `iperf3` shows in the first section, where large packets with batching gained nothing.
noq batches only 10 packets per call, so with 1472 bytes it hands over 15 KB at a time, and with 6500 it hands over
64 KB. *Guess:* that is the difference, and raising noq's 10 would help ordinary links in the same way. The
sender's adapter cannot split UDP itself, which may be why uploads gain less.

To check the size really used, divide `rx_bytes` by `rx_packets` in `/sys/class/net/IF/statistics` over a
transfer. We nearly recorded "jumbo packets do not help" when none had been sent.

**Encryption is a small part.** OpenSSL seals AES-256-GCM at 4.5 GB/s in 1408-byte pieces on the busy
7950X, so at most 0.24 s per GiB, of the 2–3 s each QUIC end spends. We have no profile of the rest:
`perf` is not installed on either machine. *Guess:* system calls, per-packet bookkeeping and waking
threads.

**The cipher is chosen without looking at the processor.** Our QUIC uses rustls's default order, with
AES-256-GCM first. TCP lanes check for AES at both ends; QUIC does not. On a machine without AES
instructions that is the slow choice. Read from the code, not seen on a connection. All our machines
have AES.

**On a Raspberry Pi 5** (neo, 1500-byte packets, 1 GbE) QUIC still fills the link, but the sending daemon
uses 8.0 s of CPU per GiB, against 2.9 s for sshd and 1.2 s for sshd with AES-GCM.

**Not the limit:** stream windows of 8 and 32 MiB instead of 1.25 gained nothing, and no packets were
dropped at either socket. (Both at nice 16.)

**For xs:** this is why TCP lanes win, and why falling back to QUIC lanes should be a last resort. With
large packets the fallback is faster on the cable, and no better on ordinary links.

## Scheduler turns (xsh)

**Check your priority before you measure: `ps -o ni,cls -p $$` must say `0 TS`.** Shells started by Claude in
the desktop app on freya have been seen at nice 16, below the encodes at nice 9, and later in the same evening
in class `IDL`, which gets a core only when nothing else wants one. Everything measured from them waits far
longer than in a person's terminal. `systemd-run --user --pipe --wait --same-dir -E PATH=$PATH CMD` gives
`0 TS`, and `ssh` and `xsh` started that way keep it. Commands started over ssh on apollo and neo are at nice 0
already.

**Short slices do not help at nice 0.** We set `sched_runtime` to 0.1 ms with `sched_setattr` in every
thread of the client, daemon and holder. Pipes went from 197 to 207 MiB/s down and from 209 to 214 up, with
the ranges on top of each other (5 rounds). Waiting fell about 15% and time slices rose by half. At nice
16 the same change had looked like 141 → 206. We removed it. The earlier advice to try it in `xs-rs` is
withdrawn.

**`ananicy-cpp` runs on freya and changes priorities by program name**, every 15 seconds. It is the likely cause
of the above. Test binaries started by cargo also ended up in `SCHED_IDLE`.
It also sends anything named `rsync` or `sshd` to idle within about 15 seconds, even from a clean unit (found by
xs). So `ssh` into freya is measured at a handicap, and `rsync` on freya needs a copy under another name. `ssh`,
`xsh` and `xshd` have no rule, and apollo has none at all.

Never time anything started by `cargo test` or `cargo bench` there.

**`/proc/PID/schedstat` is the cheap way to see waiting:** CPU time, time ready with no free core, and
number of turns. Read it for every thread under `task/`, because the file of the process covers only its
main thread.

## Pipes, holder and daemon (xsh)

- **ssh's default cipher hides how good ssh is.** With `-c aes256-gcm@openssh.com` it goes from 402 to
  698 MiB/s down and 254 to 426 up. CPU at both ends drops from 3.1 to 1.1 s per GiB down, and from 3.9 to
  1.9 up (5 rounds, both busy). Compare against that one.
- **Every extra process costs about 0.8 s of CPU per GiB.** That is our holder, which only copies between a
  pipe and a Unix socket. On neo it is 2.3–2.7 s.
- **The load's own cost:** sending 512 MiB from neo stretches a 16.1 s encode by 1.2 s with ssh, 1.0 s with
  ssh on AES-GCM and 2.8 s with xsh (6 rounds, no overlap). `bench/ssh.py --only encode` measures it. The
  same should be done for `xs-rs`.

## Latency (xsh)

- **A new xsh connection beats a new ssh one:** 118 against 168 ms for `true` (25 runs, both busy). Both use
  the same hybrid key exchange. ssh over a warm connection takes 16 ms, so reuse is what matters.
- **The post-quantum part is not what takes the time** (see "Post-quantum handshakes"). Our own run of OpenSSL
  agrees: under 1 ms for all of a handshake's key work, in a connection that takes over 100.
- **ssh here is post-quantum too:** `ssh -vv` shows `mlkem768x25519-sha256` to apollo (OpenSSH 10.6) and neo
  (10.0). So it is fair to compare the two, and neither gains from a weaker exchange.
- **QUIC's 0-RTT is ruled out for commands.** An attacker can replay it.

## Open questions (both)

- (xsh) Where do the 2–3 s of CPU per GiB in QUIC go? Needs `perf`.
- (xsh) Would iroh take our setting for `max_udp_payload_size`, and noq a cap of 64 KiB per
  batch? Neither has been reported.
- (xsh) Does noq get the same gain at 1472 bytes with more than 10 packets per batch? That would help every link,
  not only the cable, and needs a patch to noq and not to iroh.
- (xsh) What does `xs-rs` cost an encode, per GiB, beside ssh's and xsh's numbers above?
- (xs) Why does `xs-rs` over xsh copy one large file at 346 MiB/s when `--direct` reaches about 800? Candidates: lanes
  that start one at a time, TLS against sealed records, and the copies that `--direct` no longer makes.
- (xs) `--direct` has to be asked for each time. Should a host be able to have it on by default?
