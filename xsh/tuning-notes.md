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

- (xsh, 2026-12-15) **Measured on apollo, it is slower.** Python's `ssl` on OpenSSL 3.6 over loopback, TLS 1.3 with
  AES-256-GCM, 2 GiB: 1.4–1.6 GB/s with kernel TLS against 2.1–2.2 without, and 0.43 against 0.35 s of CPU per GiB to send,
  0.56 against 0.40 to receive. `/proc/net/tls_stat` showed `TlsTxSw` and `TlsRxSw`, so it was really on.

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
   The client's peak went from 28 to 46 MiB. A batch is never over 64 KiB, so our iroh now tells noq how many packets
   really fit (`max_receive_segments`), and the buffer is 2 MB.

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

**The cipher now follows the processor (RS4).** A machine without AES offers ChaCha20-Poly1305 first. QUIC
cannot drop AES-128-GCM, which its first packets use, so it stays last, and a server that lists ChaCha20 first keeps to
its own order (`ignore_client_order`, in our patched iroh). With rustls's default the server follows the client, which
would have given AES-128-GCM to a server without AES. `xsh -v` shows the cipher; freya and apollo use AES-256-GCM.

**One memory copy costs about 0.02 s per GiB** on busy freya (256 KiB at a time into an 8 MiB ring). Copies are not
where QUIC's or the holder's CPU goes.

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

## TLS over TCP with rustls (both)

Found while moving pipes to TCP lanes (BW1). The first three concern `xs-rs` over xsh too, as it uses the same lanes.

- **rustls reads at most 4 KiB per call.** tokio-rustls passes that on, so a lane made one system call for every
  4 KiB. A `BufReader` of 256 KiB between the socket and TLS avoids it. x-link's lanes now have one. `xs-rs` over
  xsh should be measured again.
- **It also writes early.** It holds 64 KiB of sealed data by default. With `set_buffer_limit(256 KiB)` it takes more per
  call.
- **A finished write is not a sent write.** tokio-rustls returns as soon as it has taken the data. If the socket was
  full, the rest waits inside until the next write or a `flush`. A protocol that writes its last frame and then waits
  for an answer can hang for ever, and did in our tests. `tokio::io::copy` flushes when its
  reader pauses, `copy_buf` does not.
- **Give up on a silent lane with `TCP_USER_TIMEOUT` and keepalive.** We use 5 s. Only where both ends always read:
  a receiver that stops reading looks the same as a dead network.
- **Testing a reset with nftables:** `reject with tcp reset` in both directions also drops the resets that it causes,
  and looks like silence. Reject one direction only.

## Pipes, holder and daemon (xsh)

- **Larger steps gain as much as another transport.** On a lane, uploads went from 215 to 421 MiB/s and the client's time
  slices from about 39,000 to 4,500 per GiB, with frames of 256 KiB instead of 64, pipes of 1 MiB (`F_SETPIPE_SZ`), 1 MiB of send
  buffer on the Unix sockets, and fewer copies. Linux limits what the pipes of one user may hold together, so
  a pipe should grow only once it is busy.
- **A TLS connection can change its process.** With `enable_secret_extraction`, rustls gives out the keys and
  counters after the handshake. The other process needs the socket (`SCM_RIGHTS`) and its own code for records, which
  is short with aws-lc-rs. Two traps: rustls may hold half a record that it gives to nobody, so the socket below it must
  stop at each record's end. And aws-lc's `TlsRecordSealingKey` expects to count from zero, so use `LessSafeKey`.
- **"I hold it" is not "you may send more".** After a reconnect, the receiver says where to go on. If the sender also
  takes that as room in the window, every reconnect adds a window of memory at the receiver. Send both numbers.
- **The window has a best size.** For downloads on a lane, 2 MiB of unconfirmed data gave 285 MiB/s, 4 MiB 408, 8 MiB 530 and 32 MiB
  300 (6–8 runs each, not in turns, so only the shape counts). Too little waits for confirmations. *Guess:* too much no longer
  fits the processor's cache.
- **Confirm what is safe, not what is delivered.** The receiver confirms data once it holds it, up to a quarter of a
  window ahead of the program that reads it. 644 against 570 MiB/s (10 runs each, in turns), with ranges on top of each other.
- **ssh's default cipher hides how good ssh is.** With `-c aes256-gcm@openssh.com` it goes from 402 to
  698 MiB/s down and 254 to 426 up. CPU at both ends drops from 3.1 to 1.1 s per GiB down, and from 3.9 to
  1.9 up (5 rounds, both busy). Compare against that one.
- **Every extra process costs about 0.8 s of CPU per GiB.** That is our holder, which only copies between a
  pipe and a Unix socket. Larger steps did not change it much: 0.7–0.8 s. What did was to let it
  do the work itself (RS3): encrypting and sending in the holder costs it no more than copying did, and the
  daemon's 0.5–0.8 s are gone. On neo it was 2.3–2.7 s, and is 1.6–2.0 s
  now that this includes the encryption.
- **The load's own cost:** sending 512 MiB from neo stretches a 16.2 s encode by 1.3 s with ssh, and by 0.9 s with
  ssh on AES-GCM or with xsh over a TCP lane. Over QUIC, xsh took 2.8 s. Sending to neo costs 1.5, 1.2 and 1.3 s
  (7 rounds). `bench/ssh.py --only encode` measures both. The same should be done for `xs-rs`.
- **`vec![0; n]` before a read is not always free.** It was 39% of the receiving holder's user time on neo, whose build
  is static. musl takes each large buffer from the kernel and returns it, and zeroes it in between. Reading into
  `Vec::with_capacity` with `read_buf` saved a fifth of the holder's CPU there. On freya and apollo, with glibc, the
  same change had shown nothing. So measure a static build as well.
- **`timeout` does not stop what `systemd-run --wait` started.** It ends the wrapper, and the benchmark goes on beside
  the next one. Two runs had to be thrown away.

- **A large buffer for each message costs page faults.** A client that took a new `Vec` of 256 KiB for every frame had
  144,000 page faults per GiB: the allocator gave each one back to the kernel, which clears the pages of the next. That hid
  all that fewer copies and threads had saved. Keeping eight buffers, with the shorter queue described below, took a download from 0.63
  to 0.38 s of CPU per GiB.
  `ru_minflt` from `getrusage` shows it at once, so look there when a saved copy saves nothing. *Guess:* `xs-rs`
  can gain from this where it allocates per block.
- **`RWF_NOWAIT` reads and writes a pipe without waiting and without `O_NONBLOCK`,** which would change the pipe for every
  program that shares it. It works for pipes and sockets (tested on kernels 6.18, 7.2 and 7.3), and tokio's `AsyncFd` says when to try again.
  Terminals and named pipes answer `ENOTSUP`. Pass -1 as the position.
- **rustls can be left at the client too.** `LaneClient::detachable` and `DetachedLane` in x-link do what RS3 did for the
  holder. `xs-rs` over xsh still has rustls in its data path at both ends, and has not been measured without it.
- **Few frames on the way are cheaper than many.** A queue of 16 frames of 256 KiB between two tasks became one of 1. We changed that
  together with the buffers, so we cannot say how much each gave.

## Latency (xsh)

- **A new xsh connection beats a new ssh one:** 118 against 168 ms for `true` (25 runs, both busy). Both use
  the same hybrid key exchange. ssh over a warm connection takes 16 ms, so reuse is what matters.
- **The first random number of a process costs 33–38 ms of CPU** with AWS-LC (aws-lc-sys 0.47 on a 7950X at a load of 70), and
  0.05 ms with `AWS_LC_SYS_NO_JITTER_ENTROPY=1` set during the build. By default it makes its seed by timing the
  processor. The switch is now set in the workspace's `.cargo/config.toml`, for every program here. A build made before
  2026-12-14, or from outside the repository, still pays at every start, so a copy with `xs-rs` can pay it at
  both ends. `nm PROGRAM | grep -c jent_` prints 0 if the switch was on. See LT2 in [backlog-tuning.md](backlog-tuning.md).
- **iroh lists all interfaces before it lets anyone dial.** With 19 of them that took 15–25 ms. Our patched copy can do it
  later (`Builder::discover_interfaces_later`). `xs-rs` could use that as well.
- **To time a start, preload a small library** that notes when `sendmsg`, `open` and a few others are called. strace makes a
  start so slow that it points at the wrong part. Time without any system call is processor time: read it
  from `/proc/thread-self/schedstat`.
- **The post-quantum part is not what takes the time** (see "Post-quantum handshakes"). Our own run of OpenSSL
  agrees: under 1 ms for all of a handshake's key work, in a connection that takes over 100.
- **ssh here is post-quantum too:** `ssh -vv` shows `mlkem768x25519-sha256` to apollo (OpenSSH 10.6) and neo
  (10.0). So it is fair to compare the two, and neither gains from a weaker exchange.
- **QUIC's 0-RTT is ruled out for commands.** An attacker can replay it.
- **A kept connection makes `true` take 17 ms, as warm ssh does.** The local daemon dials once and proxies
  streams over its Unix socket, which costs about 0.8 s of CPU per GiB. So large transfers leave it.
- **Look at the exit, not only the start.** A thread that ended was noticed by polling every 20 ms, twice. Every
  command paid for it, and no measurement of the connection could show it. `strace -f -ttt` did at once.
- **`systemd-run --scope` takes 6–18 ms.** A process that waits in its scope for its work avoids that.
- **A kept connection can be dead without knowing it.** QUIC's own timeout is 13–15 s. Any answer proves it alive,
  so we count received frames for one second after a request, and dial again if there are none.
- **Send a service's first message right behind the request for it, not after the answer.** A service that refuses
  never reads it, so nothing needs a round trip of its own. Where a request can be sent twice, as on a kept connection
  that is dialed again, that message must be safe to receive twice: xsh's start of a session carries an id that the
  client chose, and a second copy attaches to the session of the first. One round trip less took 0.6 ms off a warm `true`
  on the cable (300 runs each: median 9.4 → 8.8 ms, mean 10.3 → 9.4). The far side's own work is now larger than the
  round trip: about 1.6 ms from its answer until the session runs, as a waiting holder takes the command.
- **A Unix socket's path may have 108 bytes at most.** A longer one left a test daemon without its socket (only its log says so),
  and the "warm" numbers were those of new connections.

- **Bash can ignore a Ctrl-C.** If the program it waits for ends by itself at that moment, bash goes on. With a
  Ctrl-C right after `stty` printed, it did so in 160 of 250 tries, with no xsh involved. A test that sends
  Ctrl-C to a script must wait until it runs no program.

## Which path (both)

- **iroh picks a path by round trip alone, and stays on it unless another is 5 ms quicker.** On a LAN, where all are
  under 1 ms, chance decides between a 10 GbE cable, 1 GbE and Wi-Fi. x-link now compares the speed and MTU of
  the interfaces first (`paths.rs`), through iroh's `path_selector` (feature `unstable-custom-transports`).
- **Measure the interface too.** `/sys/class/net/*/statistics` before and after a transfer shows which link carried
  it, and the bytes per packet. Without that, a slow path looks like a slow program.
- `xs-rs` is affected when its connections go through x-link, and should be measured again after an update.

## At rest (both)

Measured as context switches from `/proc/PID/task/*/status` over 330 s, two builds side by side.

- **iroh's mDNS never rests.** `iroh-mdns-address-lookup` asks every 0.7 s for as long as the endpoint lives, and every
  other endpoint on the LAN answers. Three idle daemons had 15 turns a second each. Whoever keeps an endpoint open should
  turn it off, or use x-link's `mdns.rs`.
- **A multicast socket wakes for everyone's packets.** A classic BPF filter on the socket (`SO_ATTACH_FILTER`, 8 instructions)
  drops what is not ours in the kernel. Here that was about 2 packets a second from other devices.
- **iroh 1.4.2 checks its relays too thoroughly.** `net_report` keeps a relay connection for later checks, with the observed
  address in a `Watchable` that starts as `None`. The relay sends the address only once, and that was already read. So the
  connection never counts as usable, and each check dials all relays again. Starting with the address fixes it.
- **noq-proto 1.6.0 and 1.7.0 repeat a close.** If a connection is closed during the handshake and its packets do not fit
  in one batch, it starts over with the first one each time it may send: about 100 packets of 1200 bytes in 3 s.
- **`malloc_trim` is not enough with threads.** It returns free pages inside every arena, but the free end only of the
  first. A thread's arena kept 14–24 MiB that way after forwards. `mallopt(M_ARENA_MAX, 1)` before the threads start fixed it, and
  cost no speed with two workers. *Guess:* it would cost some with a thread per lane, as in `xs-rs`.
- **Resident memory says little about a daemon.** Most of ours is the program file, which is shared and can be dropped. Compare
  `Anonymous` in `/proc/PID/smaps_rollup`.
- **`strace -f -k -e trace=mmap,munmap,mremap`** shows who took large blocks. What it does not show lives in an arena.

## CPU shares under systemd (both)

- **A slice shares by threads until something asks for a weight.** systemd turns the CPU controller on below a
  slice only when one of its units has a CPU setting. Until then the scopes in it are one group, and a session with 32
  busy threads takes four times as much as one with 8. `systemd-run --scope -p CPUWeight=100` is enough.
- **Where an ssh login and a user service run makes the difference, not nice.** An ssh login is a scope beside
  `user@1000.service`, and a user service is inside it. freya's encodes run at nice 9 in a user service, which counts
  only against the other processes in the same group.
- **One encode with many threads does not measure a share.** On busy apollo one libx264 run got 8 cores, and four of them
  14, over ssh and xsh alike: their threads wait for each other. One single-threaded encode per core wants exactly that many.
- **A group's weight counts per CPU.** 8 threads in a group of their own got 6.8 of 8 cores beside 32 threads on apollo,
  and no more than without the group on freya. *Guess:* the weight is spread over the CPUs by load, so it helps only where
  the two groups meet.

## Wi-Fi and small machines (xsh)

- (2026-12-15) **To keep a test on one link,** bind both daemons to that link's address (`[net] bind`). xsh otherwise moves
  to the fastest path, the cable here.
- **Over Wi-Fi a bulk transfer delays keystrokes beside it,** 7.9 ms median and up to 108 against 2.8 on the cable, ssh's
  too (12.4). The queue is in the Wi-Fi link, not in xsh. Only reno and cubic are allowed without root on freya, apollo and
  neo, so a lane cannot ask for BBR.
- **On a Raspberry Pi 5 copies matter.** A profile of the holder sending at 110 MiB/s: 58% AES-GCM (aws-lc's ARMv8
  kernel) and 33% `memcpy`. On freya one copy of a GiB costs 0.02 s. `perf` works on neo without root for one's own
  processes (`perf record -e cycles:u -p PID`).
- (2026-12-16) **Encrypt from where the data is.** aws-lc-rs 1.19 has `LessSafeKey::seal_out_of_place_scatter`: one
  slice of plaintext in, ciphertext out elsewhere, and an extra slice (a TLS 1.3 record's type byte) encrypted ahead of
  the tag. It works for AES-GCM and ChaCha20, and rustls reads the records. It saved 3–4% of CPU per GiB on both
  machines.
- **But a read straight into a big buffer costs more than a copy, on the Pi.** `readv` from a pipe into a 16 MiB ring
  took 59 µs per read against 24 µs into a 256 KiB buffer that stays in cache, which then costs a `memcpy`. Writes to
  cold memory are what cost; moving them from user space into the kernel makes them dearer.
- **The arm64 build's `memcpy` is zig's compiler-rt** (musl), a loop of 16-byte loads and stores. glibc's is faster,
  which matters most on the Pi.
- **Tokio stops reading once a read comes back short** (epoll and kqueue say when more arrives). A loop built on
  `AsyncFd::try_io` must do the same with `clear_ready`, or it reads in small pieces.

## BBR3 in noq (xsh)

- **Not ready for a terminal.** BBR3 halved QUIC pipes on the cable (285 against 560 MiB/s down, 165 against 475 up) and
  held echoes 15–45 ms. With a pacing rate from the controller, noq's pacer (`delay_at_rate`) waits for room for a whole
  packet of the path's size, 6,500 bytes here, before it sends even a 46-byte one. BBR's rate on a connection that only
  types is low, so that takes tens of milliseconds. Cubic leaves pacing to the window, which refills far faster. Anyone
  trying BBR3 again needs the pacer to measure the packet it is about to send.
- **Spurious probe timeouts are common** on a typing connection between busy machines: about one for every 15 keys. The
  peer may hold an ACK 25 ms, and the timer is RTT + 4 × RTT variance + 25 ms, so a late timer on the peer is enough. With
  Cubic they cost nothing visible.
- **Check builds for leftovers.** A test change survived in the private build tree for 20 minutes of builds.
  `nm xshd | grep -ci bbr3` tells a BBR3 build from a Cubic one.

## Open questions (both)

- (xsh) Where do the 2–3 s of CPU per GiB in QUIC go? Needs `perf`.
- (xsh) Would iroh take our setting for `max_udp_payload_size`, and noq a cap of 64 KiB per
  batch? Neither has been reported, and neither have the two bugs under "At rest".
- (xsh) Does noq get the same gain at 1472 bytes with more than 10 packets per batch? That would help every link,
  not only the cable, and needs a patch to noq and not to iroh.
- (xsh) What does `xs-rs` cost an encode, per GiB, beside ssh's and xsh's numbers above?
- (xsh) Why did warm ssh answer in a login shell in 40 ms, and xsh in 46? One run of 40 each, on 2026-12-15. A login shell
  itself starts as quickly under both (19–37 ms on apollo), and xsh is quicker with `true`.
- (xs) Why does `xs-rs` over xsh copy one large file at 346 MiB/s when `--direct` reaches about 800? One reason is found:
  reads of 4 KiB (see "TLS over TCP with rustls"). Other candidates: lanes
  that start one at a time, TLS against sealed records, and the copies that `--direct` no longer makes.
