# xsh tuning backlog

Make `xsh` at least as quick as `ssh`, and use less of the machine doing it. Written 2026-12-13,
after the first runs between two real machines. [backlog-daemon.md](backlog-daemon.md) covers
what xsh does; this file covers only how fast and how cheaply. Findings that help beyond xsh are
in [tuning-notes.md](tuning-notes.md).

The hard case comes first: **freya and apollo are joined by a 10 GbE cable, and both are busy
encoding video. xsh must beat ssh there**, not only on idle machines.

## Where it stands

| Story | State, 2026-12-14 |
|---|---|
| TB1 | **Mostly done.** `bench/ssh.py` fills in the latency, pipe and encode rows |
| TB2 | **Done.** Over Wi-Fi and to an idle Pi, xsh leads ssh on everything but a login shell on a warm connection. On the Pi it costs more CPU than ssh with AES-GCM (RS8) |
| RS1 | **Dropped.** No gain at normal priority |
| BW2 | **Done.** Pipes are about 50% faster on the cable, with a patched iroh |
| LT1 | **Done, with the bar nearly met.** `xsh` uses a connection that the local daemon keeps: about as quick as warm ssh |
| BW1 | **Done.** Pipes and forwards that carry a lot go over TCP: 735 MiB/s down and 534 up, about twice as fast as before. Their CPU came down with RS3 and RS2 |
| RS2 | **Done.** The client works on one thread. A download costs it 40% less CPU, and both ends together now cost as much as ssh with AES-GCM |
| RS3 | **Done.** The holder serves a command's TCP lane itself. The far end now costs as much CPU as sshd with AES-GCM |
| RS7 | **Done.** An encode in an xsh session gets as many cores as one in an ssh login. Each session now has a CPU share of its own |
| RS5 | **Done.** An idle daemon wakes 1.5 times a second instead of 14, and other devices on the LAN no longer wake it. After heavy use it keeps 5 MiB of its own instead of 17–42 |
| BW3 | **Done.** On several links to one peer, xsh uses the fastest. It had picked Wi-Fi or 1 GbE by chance |
| LT2 | **Done.** A client dials at once, and the random seed comes from the kernel. A new connection takes 21 ms instead of 68, and ssh 156 |
| LT3 | **Done.** It had cost every command 20–40 ms |
| LT4 | **Done.** A session starts one round trip after the client asks, and a waiting holder hides the scope's 8 ms |
| RS4 | **Done.** QUIC is confirmed on AES-256-GCM, and picks ChaCha20 where either end lacks AES. Kernel TLS and the copies left are not worth changing |
| RS8 | **Partly done.** Records are sealed from where the data is, one copy fewer at every lane's sender: 3–4% less CPU on the cable and the Pi. On the Pi both ends still cost 2.5–2.7 s per GiB against ssh's 2.2–2.4 with AES-GCM |
| LT5 | **Done.** A keystroke takes 2.4–3.1 ms beside a pipe on the same connection. At password prompts keys go on a 20 ms clock with dummy frames, as with ssh |
| RS6 | **Done.** BW1 and RS3 fixed it. xsh slows an encode less than ssh does, and about as much as ssh with AES-GCM |

## The bar

Medians, freya → apollo, both encoding, everything at normal priority. ssh now has two columns: it
picks ChaCha20-Poly1305 by default, and is far better with AES-256-GCM. The target is to beat the
better one.

| | ssh | ssh, AES-GCM | xsh now | Target |
|---|---|---|---|---|
| `true`, new connection ⁸ | 156 ms | | 21 ms | under 80 ms ✓ |
| `true`, warm connection ¹¹ | 10.8 ms | | 8.5 ms | under 15 ms ✓ |
| Login shell answers, new connection ⁸ | 186 ms | | 53 ms | under 110 ms ✓ |
| The same, warm connection ¹¹ | 39.8 ms | | 46.0 ms | under 50 ms ✓, but behind ssh |
| Keystroke and its echo ¹ | 9 ms | 10 ms | 1.5 ms | stay under 5 ms |
| The same, beside another client's bulk pipe | 11 ms | 10 ms | 2.8 ms | stay under 5 ms |
| Pipe, apollo → freya ⁶ | 547 MiB/s | 837 MiB/s | 1,120 MiB/s | 700 MiB/s ✓ |
| Pipe, freya → apollo ⁶ | 382 MiB/s | 652 MiB/s | 895 MiB/s | 450 MiB/s ✓ |
| CPU per GiB, apollo → freya, both ends ⁶ | 2.79 s | 1.13 s | 1.15 s | no more than ssh ✓ |
| CPU per GiB, freya → apollo, both ends ⁶ | 3.59 s | 1.66 s | 1.62 s | no more than ssh ✓ |
| A 16 s encode on neo, while 512 MiB is sent from it ⁷ | +1.3 s | +0.9 s | +0.9 s | no more than ssh ✓ |
| The same, while 512 MiB is sent to it ⁷ | +1.5 s | +1.2 s | +1.3 s | no more than ssh ✓ |
| `-L` forward, apollo → freya ⁶ | 600 MiB/s | 1,049 MiB/s | 914 MiB/s | 450 MiB/s ✓ |
| `-L` forward, freya → apollo ⁶ | 490 MiB/s | 922 MiB/s | 833 MiB/s | 450 MiB/s ✓ |
| File copy, 2 GiB ⁴ | 292 MiB/s (`scp`) | 428 MiB/s | 346 MiB/s (`xs-rs`) | 450 MiB/s |
| Daemon at rest, on apollo: its own memory ⁹ | | | 4.5 MiB | 15 MiB ✓ |
| Daemon at rest: thread turns, with relays and discovery ⁹ | | | 1.5/s | under 1 wakeup/s, nearly |
| Cores for an encode that the session runs, on apollo ¹⁰ | 21.8 | | 21.3 | as many as ssh ✓ |
| Keystroke beside that encode ¹⁰ | 10.9 ms | | 2.2 ms | stay under 5 ms ✓ |

¹ ssh sends keystrokes on a 20 ms clock on purpose, to hide typing rhythm (`ObscureKeystrokeTiming`).
xsh hides it only at password prompts. See LT5.<br>
⁴ By the session that tunes `xs`, 6 rounds at normal priority. Its `scp` used AES-128-GCM. An earlier 517
against 282 came from clients at nice 16.<br>
⁵ With LT1 and BW3, on 2026-12-14, with a load of 50 on freya and 45 on apollo (32 cores each). The ssh,
AES-GCM column is from the day before.<br>
⁶ With RS2, on 2026-12-14: 8 rounds of 1 GiB, with a load of 41–72 on freya and 26 on apollo. The download's 0.02 s
against AES-GCM is within the ranges. The build before RS2 reached 935 and 857 MiB/s with forwards, also within them.<br>
⁷ With RS6, on 2026-12-14: 7 rounds. The upload's 0.1 s against AES-GCM is within the ranges.<br>
⁸ With LT2, on 2026-12-14: 40 runs, with a load of 38–57 on freya and 26–28 on apollo.<br>
⁹ With RS5, on 2026-12-14: memory after 21 GiB of transfers, turns over 330 s on freya. One wake-up can take several turns: in
`epoll_wait` calls it is about 0.9 per second.<br>
¹⁰ With RS7, on 2026-12-14: 5 rounds of 12 s, with a load of 24–70 on apollo. `bench/ssh.py --only share`.<br>
¹¹ With LT4, on 2026-12-15: 40 runs of each, with a load of 52 on freya and 24–26 on apollo. The ssh column is ssh over
a warm master connection. Both rows were lower for everyone than on 2026-12-14 (⁵), when apollo's load was 45.

Every target is for medians, and the worst run must also beat ssh's median.

### Other links (TB2)

Medians (range) on 2026-12-15, `bench/ssh.py` with 8 rounds and 256 MiB pipes, the RS4 build. **Wi-Fi:** freya → apollo,
both encoding (load 38–53 and 37–38). freya's 1 GbE port goes to the router, and apollo answers over its Wi-Fi; both daemons
were bound to those addresses, so xsh could not take the cable. **Idle Pi:** freya, encoding (load 49–54), → neo, a
Raspberry Pi 5 on 1 GbE with one of its four cores on a kiosk browser (load 1.2–1.9).

| | Wi-Fi: ssh | ssh, AES-GCM | warm ssh | xsh | Pi: ssh | ssh, AES-GCM | warm ssh | xsh |
|---|---|---|---|---|---|---|---|---|
| `true`, ms ¹² | 121 | 122 | 13.3 | 12.1 | 128 | 126 | 9.3 | 9.1 |
| Login shell answers, ms ¹² | 163 | 160 | 51.4 | 58.7 | 177 | 172 | 53.1 | 66.6 |
| Keystroke and its echo, ms | 9.8 | 10.4 | | 1.8 | 9.4 | 10.5 | | 1.0 |
| The same, beside a transfer, ms | 12.4 (2.0–37) | 13.0 (2.4–44) | | 7.9 (1.5–108) | 9.5 | 9.8 | | 3.9 |
| Pipe down, MiB/s | 65 | 67 | | 72 | 105 | 105 | | 110 |
| Pipe up, MiB/s | 82 | 84 | | 93 | 106 | 106 | | 111 |
| CPU per GiB down, both ends, s | 3.98 | 2.06 | | 1.77 | 4.97 | 2.33 | | 3.01 |
| CPU per GiB up, both ends, s | 4.98 | 3.22 | | 3.13 | 5.38 | 2.55 | | 2.94 |
| `-L` forward down / up, MiB/s | 67 / 89 | 69 / 89 | | 72 / 92 | 111 / 112 | 111 / 112 | | 111 / 111 |

¹² ssh's two columns open a new connection, as xsh's daemon keeps one; warm ssh uses a master connection.<br>
- **Wi-Fi:** the link sets the speed, and xsh is 8–13% faster. A keystroke beside a transfer takes 7.9 ms against 2.8 on the
  cable, with one of 8 at 108 ms: the transfer fills the Wi-Fi queue and the echo waits behind it, as ssh's does. A TCP
  congestion control that keeps queues short (BBR) needs a kernel module that only root can load, on both machines.
- **The Pi:** 1 GbE sets the speed. The holder costs 1.8 s per GiB against sshd's 1.3–1.6 with AES-GCM. A profile of it
  sending: 58% AES-GCM and 33% `memcpy`. 20 points of that copy output into the buffer kept for reconnects, and 13 copy it
  into the sealed record. On freya copies are 3% (RS4); the Pi's memory is slower. RS8 removed the second.
- **A login shell on a warm connection** is 7–13 ms behind warm ssh, here as on the cable.

## How it was measured

- freya and apollo: Ryzen 9 7950X, 32 threads, load average 44–76, ffmpeg encodes on both (nice 9
  on freya, nice 0 on apollo). 10 GbE with MTU 9000, 9.78 Gb/s in `iperf3`.
- neo: Raspberry Pi 5, 1 GbE with MTU 1500, load about 1.3. Its client was freya, which was busy.
- `bench/ssh.py`, with contestants taking turns. On apollo 5 rounds of 1 GiB pipes, 25 runs of each
  latency row and 300 keystrokes. On neo 5 rounds of 512 MiB pipes and 7 encodes.
- Pipes carried zeros from `head` to `/dev/null`.
- The load changes by the hour: the same ssh pipe had a median of 402 MiB/s in one run and 314 in
  the next. **Compare numbers only within one table.**

**The first version of this file was wrong in places.** Its clients on freya ran at nice 16, because
the program that started them did. They waited behind the encodes far longer than a person's own
terminal would. Everything above was measured again at nice 0, and `bench/ssh.py` now
refuses to run at any other priority or scheduling class.

## What the measurements say

### QUIC in small packets is the cost

Medians per GiB, apollo → freya and back, in one run of 8 rounds:

| | ssh | ssh, AES-GCM | xsh, 1472-byte packets | 4000 | 6500 |
|---|---|---|---|---|---|
| Down, MiB/s | 314 | 539 | 179 (167–220) | 306 (259–337) | **334 (264–431)** |
| Up, MiB/s | 224 | 347 | 169 (150–205) | 248 (172–313) | **255 (212–277)** |
| Down, CPU at both ends | 3.1 s | 1.1 s | 5.6 s | 3.7 s | 3.4 s |
| Up, CPU at both ends | 3.9 s | 1.9 s | 5.9 s | 4.5 s | 4.4 s |

- Encryption is not the reason: AES-256-GCM needs at most 0.24 s per GiB and end, even in
  1408-byte pieces.
- With large packets xsh passes ssh's default cipher, but not ssh with AES-GCM.
- The holder costs 0.8–0.9 s of CPU per GiB whatever the packet size. That alone is most of what
  ssh with AES-GCM spends on a whole download.

### A busy client still waits

At normal priority the `xsh` client waits 5–6 s per GiB for a core, where `ssh` waits 0.6–1.1 s.
ssh's packets and acknowledgements are handled by the kernel as they arrive. QUIC does that work in
the process, so each step waits its turn. Data also crosses one more process than with ssh:
program → pipe → holder → Unix socket → daemon → QUIC → client.

### On a small machine the cost shows

neo reaches the limit of its 1 GbE with every contestant. But to send 1 GiB it spends 8.0 s of CPU in
the daemon and 2.3 s in the holder, where ssh spends 2.9 s and ssh with AES-GCM 1.2 s.

### A command waits before it sends anything

With light tracing, `xsh apollo true` took 235 ms. The first packet left at 149 ms, the last at
229 ms. About two thirds of the time is therefore spent on the client's own machine, in setting up
an endpoint that the local daemon already has. On apollo, the systemd scope costs 8 ms and a login
shell's start-up files 28 ms. (Measured at nice 16, so the share is right at best.)

### What was tried

| Change | Result |
|---|---|
| Scheduler slices of 0.1 ms in client, daemon and holder | **No gain.** Pipes 207 and 214 MiB/s against 197 and 209, with the ranges on top of each other. Waiting falls about 15%, time slices rise by half. The first result, 141 → 206 MiB/s, came from a client at nice 16 |
| Raising only our own packet limit | **No effect at all.** Packets stayed at 1472 bytes. See BW2 |
| QUIC packets up to 6500 bytes at both ends | **The gain shown above** |
| QUIC packets up to 8952 bytes | **Worse.** They collapse to 1200 bytes. See BW2 |
| QUIC stream windows of 8 and 32 MiB, where the default is 1.25 MiB | No gain. Not the limit on this cable |
| Skipping NetworkManager lookups, and listing the 20 interfaces once | About 10 ms of 143, within the noise. A full trace made this look like the main cost, because tracing slows every system call |
| Looking for lost packets | None dropped at either socket, and 5–7% overhead on the cable |

---

## TB: a benchmark to trust

**TB1 · One command that fills in the bar.** S
- **Why:** these numbers came from throwaway scripts, under a load nobody controlled.
- **Done:** `bench/ssh.py HOST` alternates xsh and ssh and reports median, range, CPU, waiting, time
  slices and peak memory on both ends. `--add` compares builds or settings, `--only encode` slows a
  fixed encode, and `--lock` shares the cable with other benchmarks. It follows only the processes
  that carried the measured command, so other ssh traffic is left out.
- **Still to do:** CPU of a client that is not named `xsh` and of forwards, the file copy row, the versions and the
  cable's other traffic in the report, and a load of its own making.

**TB2 · The missing rows.** S, done
- **Done:** ssh with AES-GCM, a 1 GbE host (neo), Wi-Fi, and an idle far end. See "Other links" under the bar.
- **Changed:** two idle machines became freya and an idle neo, by the owner's choice on 2026-12-15. freya and apollo are
  always encoding, the MacBook was busy and has no xsh build, and the Windows machine could not be reached.
- **How:** test daemons with `bind` set to each machine's LAN address keep xsh on Wi-Fi; apollo's counters showed 272 MB
  leaving on Wi-Fi and 10 MB on the cable during a 256 MiB pipe. neo ran an arm64 build of the same tree.

## RS: use less of the machine

The epic for busy machines: xsh should need little CPU, wait little for it, and never slow the
encode more than ssh does.

**RS1 · Ask for short turns.** Dropped
- Built and measured in client, daemon and holder, then removed: see "What was tried". It may matter
  for a client that itself runs at a low priority, which is not a case worth code.

**RS2 · Fewer hand-overs.** M
- **Why:** an upload took 50,000–75,000 time slices per GiB in the client. BW1 left 5,400, and 24,000 for a download.
- **Done when:**
  - The client reads, encrypts and sends on one thread. It had two worker threads, one that read stdin and one for each
    output.
  - Each wake-up handles as much as is ready. Done with BW1: the program's pipe grows to 1 MiB once it has carried
    4 MiB, and frames hold up to 256 KiB.
  - Time slices per GiB fall by at least half on both ends.
- **Done:**
  - **One thread** for the whole client. A pipe or a file is read and written with `RWF_NOWAIT`: the kernel gives up
    a call that would have to wait, and the pipe stays as it is for other programs that share it. Terminals, named
    pipes and some file systems cannot do that, so there a thread waits as before.
  - **The lane leaves rustls** after the handshake, as it already did for the holder (RS3). rustls reads 4 KiB at a
    time and copies the data twice more.
  - **Buffers are used again.** Every frame of 256 KiB took new memory from the kernel and gave it back, which cost as much
    as the first two steps had saved.
- **Result:** medians and ranges of 8 rounds of 1 GiB, freya ↔ apollo, both encoding, in turns.

  | | ssh | ssh, AES-GCM | xsh before | xsh |
  |---|---|---|---|---|
  | Pipe down, MiB/s | 547 (518–562) | 837 (682–895) | 1,058 (970–1,115) | **1,120 (862–1,137)** |
  | Pipe up, MiB/s | 382 (197–400) | 652 (576–720) | 840 (736–957) | **895 (787–965)** |
  | Client's CPU, down | 1.38 s | 0.47 s | 0.66 s | **0.39 s** |
  | Client's CPU, up | 1.72 s | 0.70 s | 0.86 s | 0.70 s |
  | CPU at both ends, down | 2.79 s | 1.13 s | 1.39 s | 1.15 s (1.10–1.22) |
  | CPU at both ends, up | 3.59 s | 1.66 s | 1.70 s | 1.62 s (1.49–1.72) |
  | Client's time slices, down | 1,876 | 10,144 | 22,318 | 10,438 |
  | Client's time slices, up | 14,137 | 10,877 | 5,431 | 5,534 |

  These write to `/dev/null`. Into a pipe, where the reader wants a processor too, it was 776 MiB/s for 0.75 s in the client, against
  458 for 1.17 s with ssh on AES-GCM and 546 for 1.49 s before (8 rounds, load 58).

  Uploads and the far end were already past the goal of half as many slices, thanks to BW1 and RS3. New connections (24 ms),
  commands and shells on a kept one, and 1,200 keystrokes (median 1.6 ms, longest 8.6) are as before.
- **On neo** the holder that receives takes 1.62 s per GiB instead of 1.98, as it uses its buffers again too. sshd with
  AES-GCM takes 1.55.
- **Forwards** use the same code for their lanes, and are as fast as before. Their lanes now also end after 256 GiB in one
  direction, and the forward takes a new one.
- **What is left:** on a 1 GbE link the client wakes for every few packets, about 82,000 times per GiB.

**RS3 · Take the daemon or the holder out of the data path.** L
- **Why:** the holder costs 0.8 s of CPU per GiB and one more wait for a core. On neo it costs
  2.3–2.7 s, nearly as much as all of `sshd-session`.
- **Done when:** one of these is chosen, with sessions still surviving a daemon restart:
  - the holder passes the program's pipes to the daemon for as long as it is connected;
  - the daemon passes the connection's lane to the holder (BW1), which then talks to the client.
- **Chosen:** the second one. With the first, a daemon that is killed takes with it what it had read from the pipe
  and not sent yet. Both leave one process that reads, encrypts and sends, so we did not build the first to compare.
- **Result:** medians and ranges of 8 rounds of 1 GiB, freya ↔ apollo, both encoding. The far end is apollo.

  | | ssh | ssh, AES-GCM | xsh | xsh before |
  |---|---|---|---|---|
  | Pipe down, MiB/s | 489 (441–522) | 788 (743–841) | 883 (778–1,027) | **939 (786–1,040)** |
  | Pipe up, MiB/s | 327 (292–350) | 557 (444–617) | **750 (594–810)** | 711 (666–844) |
  | Pipe down, CPU at the far end | 1.48 s | **0.66 s** | 0.73 s | 1.11 s |
  | Pipe up, CPU at the far end | 1.86 s | 0.99 s | **0.94 s** | 1.52 s |
  | Pipe down, CPU at both ends | 2.91 s | **1.11 s** | 1.48 s | 1.77 s |
  | Pipe up, CPU at both ends | 3.70 s | **1.76 s** | 1.96 s | 2.54 s |

  When the encodes paused, xsh filled the link in both directions (1,131 and 1,070 MiB/s) as it did before, against
  1,009 and 946 for ssh with AES-GCM. New commands and shells take as long as before. The client got slightly cheaper
  after these runs.
- **How it works:** the daemon accepts the lane and checks whose it is, as before. Then it takes the keys and counters
  out of rustls and gives them to the holder, with the socket, over the holder's private socket. Their connection stays open:
  when it ends, the holder drops the lane. So a stopped daemon or a revoked grant still ends it at once. The holder
  reports its bytes, so `xsh status` counts them. Its own code for TLS records is in `x-link/src/records.rs`.
- **Older holders** say nothing of lanes, so a new daemon carries their bytes as before. Tested by exchanging the daemon in
  the middle of a transfer, both ways.
- **Limits:** where TCP is blocked, a command stays on QUIC and both processes are in its way. After 256 GiB in one
  direction the lane's key is worn, and the command takes a new lane.
- **Found on the way, and fixed:** every change of carrier allowed another full window of data. If the program at the
  end read slowly, a forward broke with "too much of a forward is on its way", and a command reconnected until the
  program went on. Both came with BW1. The window now counts from what was passed on, not from what is held.
- **What was left against ssh with AES-GCM** was in the client for downloads: 0.75 s per GiB against 0.44. RS2 did that.

**RS4 · Cheaper bytes.** M
- **Done when:**
  - CPU per GiB is no more than ssh's on both ends. Done with RS2, taking both ends together. The sending holder still
    takes 0.74 s, and sshd with AES-GCM 0.65.
  - AES-256-GCM is confirmed in use between machines that have it. By the code, QUIC picks it
    everywhere, also where the processor has no AES; nobody has looked at a live connection.
  - kTLS is measured on lanes. The module ships with apollo's and freya's kernel but is not loaded,
    and lanes report "kTLS off".
  - Copies between framing, QUIC and TLS are counted, and the avoidable ones removed.
- **The cipher, 2026-12-15:**
  - `xsh -v` and the daemon's log now name QUIC's cipher; noq hands it over in a field our patched copy adds. Between
    freya and apollo: `X25519MLKEM768, AES-256-GCM`, through the local daemon and dialed directly.
  - Before, QUIC offered AES-GCM first on every machine. Now a machine without AES offers ChaCha20-Poly1305 first
    (QUIC's first packets need AES-128-GCM, so that stays, last). A server with AES takes the client's first choice, and
    our patched iroh lets a server whose list starts with ChaCha20 keep its own. So ChaCha20 whenever either end lacks AES,
    and AES-256-GCM otherwise; a test checks all four pairs. TCP lanes already chose this way.
- **Kernel TLS: measured, and slower.** The `tls` module is loaded on apollo only, and loading it needs root, so it was
  measured there over loopback: Python's `ssl` on OpenSSL 3.6, TLS 1.3 with AES-256-GCM, 2 GiB, 3 rounds each. The
  kernel's counters confirm software kTLS in both directions.

  | | MiB/s | CPU per GiB, sender | CPU per GiB, receiver |
  |---|---|---|---|
  | TLS in the program | 2,072–2,219 | 0.34–0.35 s | 0.39–0.40 s |
  | Kernel TLS | 1,371–1,610 | 0.43–0.44 s | 0.55–0.57 s |

  Neither card can encrypt, so the kernel does the same AES with more overhead. Not worth building here.
- **Copies, counted from the code** for a pipe that downloads on a lane. Far side: program → pipe, pipe → the holder's
  read buffer, that buffer → the output kept for reconnects, output → record (sealed in place), record → TCP. Near side:
  TCP → record (opened in place), record → frame, frame → stdout. Two could go: read buffer → output in the holder, and
  record → frame in the client. One copy of a GiB takes about 0.02 s of CPU on busy freya, 3% of the holder's 0.74 s, and
  less than runs vary. Both stay; the holder's gap to sshd is elsewhere.

**RS5 · Quiet at rest.** M
- **Why:** with no connections the daemon woke about 20 times a second, and held 27 MiB, of
  which 8 MiB was its own memory. With BW2 it held 35.
- **What woke it:**
  - *mDNS.* Every daemon asked the LAN for peers every 0.7 s, and all the others answered. Each also woke for every
    packet that a printer or phone sent. x-link now has its own small mDNS (`mdns.rs`). It asks only during a lookup and
    announces itself only when its addresses change. On Linux the kernel drops packets that are not about xsh.
  - *A bug in iroh.* It meant to keep one connection to a relay for its regular checks, but never recorded that
    the connection worked. So it dialled all four relays again about every 23 s, not every 5 minutes.
  - *A bug in noq.* A connection closed during its handshake sent its last packet about 100 times, over 3 s.
    Together with iroh's bug that happened four times in every check. Both fixes are in the patched copies in
    `crates/common/x-link/vendor`, each with a test.
- **What held the memory:** buffers kept for the next transfer, the allocator, and a 13 MiB receive buffer for
  QUIC. Three seconds after a large transfer the daemon, holder and client now drop their buffers and return free
  memory (`rest.rs`). The daemon's threads share one arena, because glibc only returns the end of the first. The
  receive buffer is as large as one batch can be, not 6 times that.
- **Result:** the build before RS5 against this one, side by side.

  | | Before | RS5 |
  |---|---|---|
  | Turns per second, with relays and discovery, no mDNS | 14.1 | **1.5** |
  | CPU of the same | 1.11 ms/s | **0.15 ms/s** |
  | Turns per second, `lan_only`, 3 daemons and 2 other mDNS packets a second | 14.8 | **0.3** |
  | Daemon's own memory, fresh | 5.1 MiB | **2.3 MiB** |
  | The same after 21 GiB of transfers, freya and apollo | 17.3 and 41.8 MiB | **5.2 and 4.5 MiB** |
  | Idle terminal's holder, own memory | | 1.1 MiB |
  | Holder after 1 GiB down, and up | 12.8 and 9.9 MiB | **1.8 and 1.4 MiB** |
  | Client after 1 GiB down, and up | 2.6 and 19.4 MiB | **1.6 and 3.0 MiB** |

  Pipes, forwards and warm commands are as fast as before, with the same CPU (7 rounds). A lookup over mDNS takes about
  0.1 s instead of 0.75. Old and new versions find each other; an old client needs about 0.85 s for a new daemon.
- **How to read the memory:** the figures are memory that only this process needs. `ps` shows 17–23 MiB for the
  daemon, as it counts the pages of the program file. The system shares those between processes and drops
  them when it needs room. An idle holder shows 10 MiB, of which 1.1 is its own.
- **Limits:**
  - As long as an older `xshd` runs on the LAN it asks every 0.7 s, and the new one answers. With two of them, freya counted
    10–11 turns a second instead of 28–41.
  - With relays on, what is left is iroh's: a ping every 15 s, a keep-alive every 25 s and an address check about every
    23 s. The checks stay, because they notice a changed public address.
  - The packet filter is for Linux only. The macOS code was type-checked but not run.

**RS6 · Leave the encode alone.** S
- **Why:** beating ssh by taking cores from ffmpeg is no win. Before BW1 xsh failed: sending 512 MiB from
  neo stretched a 16.1 s encode to 17.3 s with ssh, 17.1 s with ssh on AES-GCM and 18.9 s with xsh.
  Over 6 rounds each, no ranges overlapped.
- **Done when:** the benchmark encodes a fixed clip during a transfer, and the encode slows no more
  with xsh than with ssh for the same data.
- **Result:** medians and ranges on neo, over a 1 GbE link that every contestant fills. The encodes are 7 rounds of 900
  frames beside 512 MiB, the CPU is from 5 rounds of 512 MiB alone.

  | | no transfer | ssh | ssh, AES-GCM | xsh | xsh, BW1 and RS3 only |
  |---|---|---|---|---|---|
  | Encode, data from neo | 16.2 s (16.1–16.6) | 17.5 s (17.4–17.7) | **17.1 s (17.0–17.3)** | **17.1 s (16.9–17.2)** | 17.1 s (16.9–17.2) |
  | Encode, data to neo | 16.2 s (16.1–16.5) | 17.7 s (17.6–17.8) | **17.4 s (17.3–17.5)** | 17.5 s (17.4–17.6) | 17.6 s (17.4–17.6) |
  | sshd or the holder, data from neo, per GiB | | 2.86 s | **1.19 s** | 1.56 s | 1.55 s |
  | sshd or the holder, data to neo, per GiB | | 3.28 s | **1.59 s** | 1.98 s (1.94–1.99) | 2.46 s (2.41–2.50) |

  The build from before BW1 took 19.2 s (19.1–19.4) in a shorter run on the same day, with data from neo.
- **What did it:** BW1 and RS3. RS6 added the benchmark's upload direction and one fix: frames are read into memory
  that is not zeroed first, which saves the receiving holder a fifth of its CPU. The encode itself shows that only
  within the noise.
- **Not covered:** only `xsh` pipes were measured, not forwards or `xs-rs`, and only on neo.

**RS7 · A fair share under systemd.** S
- **Done when:**
  - `xsh.service` and `xsh.slice` have CPU weights chosen by measurement, so keystrokes stay under
    5 ms when a session itself runs an encode.
  - An encode started from an `xsh` session gets the same share as one started over ssh.
- **Where the processes are:** an ssh login gets a scope of its own (`session-N.scope`) at the top of the user's
  tree, beside `user@1000.service`, which holds all of the user's services. xsh's daemon is in
  `user@1000.service/app.slice`, its sessions in `user@1000.service/xsh.slice`. The CPU controller was not on below
  `xsh.slice`, so all xsh sessions shared one group, thread by thread. On freya the encodes run in
  `app.slice/xcalibur-xq.service`; on apollo in an ssh login.
- **Change:** each session's scope has `CPUWeight=100`, as an ssh login's has. That turns the controller on in
  `xsh.slice`, and each session gets a share of its own.
- **Weights chosen:** systemd's 100 for `xsh.service`, `xsh.slice` and each session. The measurements leave nothing to
  win with others. Keystrokes, which pass through the daemon and the holder, take 2 ms beside an encode, so neither waits for a core. A
  heavier `xsh.slice` would give no more against ssh logins, which compete with `user@1000.service` as a whole; it
  would only take from the user's other services, such as freya's encodes.
- **Result:** `bench/ssh.py --only share`, 5 rounds. The session encodes with one single-threaded `ffmpeg`
  per core, so that it wants every core. "Beside": a second session of the same kind runs 8 of them at the same time.

  | apollo | ssh | before | RS7 |
  |---|---|---|---|
  | Cores for the session's encode | 21.8 (20.7–22.8) | 21.1 (20.2–21.3) | 21.3 (20.9–21.7) |
  | Keystroke beside it | 10.9 ms | 1.8 ms | 2.2 ms |
  | Cores for 8 encodes beside another session's 32 | 7.9 (7.7–8.0) | 4.2 (3.8–4.3) | **6.8 (6.5–7.2)** |
  | Cores for the other session's 32 | 17.1 | 17.7 | 15.6 |
  | Keystroke beside the other session's encode | 9.2 ms | 1.9 ms | 2.6 ms |

  On freya, where the client was apollo, xsh had 23.2 cores before and after. The small job got 4.4 and 4.2 cores, so
  there RS7 changed nothing.
- **Limits:**
  - The sessions of one user share `user@1000.service`'s place at the top, where every ssh login has its own. Two busy
    sessions got 22 cores together on apollo, and two ssh logins 25. Only root can change that, with a weight for
    `user@.service`, and that would favour all of the user's services, not only xsh.
  - The 8 encodes got 6.8 cores, not 8. A group's weight is spread over the CPUs by its load, so its own share counts only
    where its threads meet those of the other session.
    *Guess:* that is also why freya showed no gain, where `app.slice` is busy too.
  - ssh could not be measured on freya: apollo has no ssh login there.
  - A shell's processes and its holder share one group. The holder still answered in 2 ms, so there was no reason to
    separate them.
- **Checked:** all 17 suites. `phase1` failed once, with a connection's path "unknown" in `status`, and passed the next six
  times with this build and the one before. It runs without systemd, so it does not reach this change.

**RS8 · One copy fewer in the holder.** S, partly done
- **Why:** on a Raspberry Pi 5 the holder costs 1.8 s per GiB against sshd's 1.3–1.6, and a third of its time is
  `memcpy` (TB2). Output is read into a buffer, copied into the buffer kept for reconnects, and copied again into the
  sealed record.
- **Done when:** the holder reads output straight into the kept buffer, and both ends together cost no more CPU per GiB
  than ssh with AES-GCM on neo, with no row on the cable worse.
- **Changed:** the copy into the sealed record went instead. Reading straight into the kept buffer cost more (below).
- **Done:** a lane's writer seals a record from where its data is (`seal_out_of_place_scatter` in aws-lc-rs, with the
  record's type as the extra byte). Pieces under 512 bytes, such as frame headers and keys, are gathered and copied
  as before, so a record now ends where a long piece ends. The buffer of records keeps its bytes between sends, so
  nothing is zeroed first. This helps the holder, the client sending up, and every forward.
- **Measured** on 2026-12-16 against the RS4 build, 8 rounds each, medians:

  | CPU per GiB, s | ssh, AES-GCM | before | after |
  |---|---|---|---|
  | Pi down, both ends (far holder) | 2.24 | 2.73 (1.64) | 2.66 (1.60) |
  | Pi up, both ends (near client) | 2.38 | 2.56 (0.64) | 2.53 (0.62) |
  | Cable down, both ends (far holder) | 1.11 | 1.04 (0.71) | 1.01 (0.68) |
  | Cable up, both ends (near client) | 1.57 | 1.48 (0.52) | 1.42 (0.50) |

  The cable's pipes went from 1,051 to 1,075 MiB/s down and 867 to 881 up; keystrokes stayed at 0.8–1.2 ms, and 4–5
  beside a transfer on the Pi. A profile of the holder on the Pi: AES-GCM 69%, `memcpy` 21%, all of it into the kept
  buffer.
- **Tried and dropped:** reading output straight into a ring buffer, under the lock with `readv`. The holder cost more
  on the Pi (1.81–1.86 s per GiB against 1.66–1.71) with twice the time slices. Clearing readiness after a short read,
  as tokio does, fixed nothing; neither did leaving its memory unzeroed. `strace` showed the same number of reads, each
  taking 59 µs against 24: the kernel's copy into the large, cold ring costs more than a copy into a small buffer
  that stays in cache, plus `memcpy` from there.
- **Left:** both ends on the Pi still cost 13–19% more than ssh with AES-GCM. Two thirds of the holder's time there is
  its own code, and most of that is AES-GCM. The copy into the kept buffer is the last one; it could only go with a
  kept buffer small enough to stay in cache.

## BW: match ssh in bulk

**BW1 · Pipes and forwards over a TCP lane.** L
- **Why:** the strongest lead. `xs-rs` already sends its data over authenticated TLS lanes on TCP
  and reaches 346 MiB/s on these busy machines. Pipes through QUIC reach 309–332 since BW2, so lanes as
  they are gain little, and have to be tuned too (`xs --direct` is a model, see
  [tuning-notes.md](tuning-notes.md)). With TCP the kernel does the work that now waits for a core. ssh
  with AES-GCM shows what that route can do: 1.1 s of CPU per GiB for both ends together.
- **Done when:**
  - A command without a terminal, and a `-L`, `-R`, `-D` or `-W` connection, moves to a lane once
    it has carried a few MiB. Short ones never pay for the lane's handshake.
  - Terminals stay on QUIC, where they roam and keep their priority.
  - Offsets and acknowledgements still hold, so a broken lane falls back to QUIC and nothing is
    lost or repeated. The survival tests run on both routes.
  - The bar's pipe and forward rows are met.
- **Result:** medians and ranges of 6 rounds of 1 GiB, freya ↔ apollo, both encoding. "Kept" uses the local daemon's
  connection and "alone" its own (`-S none`). "Before" is the build with LT1 and BW3.

  | | ssh | ssh, AES-GCM | xsh, kept | xsh, alone | xsh before |
  |---|---|---|---|---|---|
  | Pipe down, MiB/s | 433 (417–461) | 683 (629–739) | **735 (604–857)** | 671 (557–700) | 361 (354–386) |
  | Pipe up, MiB/s | 279 (250–297) | 445 (290–478) | **534 (495–586)** | 547 (506–665) | 321 (306–327) |
  | `-L` down, MiB/s | 521 (468–540) | **811 (698–1054)** | 585 (478–774) | 688 (488–722) | 412 (378–495) |
  | `-L` up, MiB/s | 403 (356–419) | **649 (598–734)** | 586 (523–723) | 652 (538–834) | 422 (329–506) |
  | Pipe down, CPU at both ends | 3.3 s | **1.3 s** | 2.1 s | 2.0 s | 3.7 s |
  | Pipe up, CPU at both ends | 4.1 s | **2.1 s** | 2.9 s | 2.6 s | 4.4 s |

  New commands and shells take as long as before (16.7 against 15.9 ms and 61.1 against 61.8 ms on a kept connection, 70
  runs each). Keystrokes stay at 2 ms, and took 2.8 ms beside a bulk pipe (2.0 before, with ranges on top of each other). A
  forward always has a connection of its own, so its two columns measure the same thing twice.
- **How it works:** after 4 MiB the client asks for the service again, with a lane, on the same QUIC connection. The
  daemon offers one, the client dials it, and the session or forward goes on there from the last byte that the
  other end has. The stream that the lane belongs to stays open beside it. Forwards got numbered bytes for this
  (version 2 of the service). An older xsh at either end is recognized and keeps its streams.
- **When a lane breaks** or falls silent for 5 s, the transfer returns to QUIC and tries a lane again after twice as
  much data. Where TCP is blocked it stays on QUIC, or leaves the local daemon's connection for one of its own.
- **Half of the gain is not the lane.** Larger steps on the way (256 KiB at a time, pipes of 1 MiB, windows of
  8 MiB) and fewer copies took uploads on a lane from 215 to 421 MiB/s. See [tuning-notes.md](tuning-notes.md).
- **Tested:** 48 MiB each way through a command, `-W`, `-L` and `-R`, with the lane working, reset and silent, on both routes
  (`shell.py --only lanes`), refused lanes, a guest, killed clients, and old and new builds together.
- **Open:** CPU against ssh with AES-GCM. The holder alone costs 0.7–0.8 s per GiB, nearly the whole gap. RS3 closed that part.

**BW2 · Larger packets where the path allows.** Done
- **Result:** installed on freya and apollo, pipes went from 217 to 332 MiB/s down and from 200 to 309
  up (6 rounds). The sending or receiving daemon uses 40–50% less CPU. It helps terminals, pipes,
  forwards and the QUIC fallback alike, but only between two machines with a jumbo interface.
- **What stood in the way:**
  - Each end tells the other the largest packet it accepts. That is 1472 bytes by default, and iroh
    1.4.2 has no way to change it. We carry a copy of iroh with one more builder setting, off by
    default: `crates/common/x-link/vendor/iroh-1.4.2`, with the change beside it as a `.patch`.
    `xsend` and `xv` build against the same copy and behave as before.
  - noq hands the kernel 10 packets at a time, and one hand-over must stay under 64 KiB. Above 6553
    bytes the whole batch is refused and thrown away without an error. QUIC then takes the path for
    dead and falls back to 1200 bytes. So the limit is 6500, also where the cable takes 9000.
- `tests/mtu.py` covers a jumbo path, a path that silently drops large packets, one that starts to do
  so in the middle of a transfer, and a peer with the ordinary limit. Old and new versions of `xsh` also
  worked together on the cable.
- **Cost:** the larger receive buffer. The daemon on apollo held 35 MiB after use, where it was 27. RS5 fixed that.
- **Left over:** the patch has not been offered to iroh. When iroh is updated, apply it again or drop it.
  A machine that gets its first jumbo interface while `xshd` runs uses it after a restart. Only Linux
  looks for jumbo interfaces.

**BW3 · The best path, soon.** S
- **Why:** the first `xsh ping` reported apollo's Wi-Fi address and not the cable, and the first
  1 GiB forward got 99 MiB/s, about what 1 GbE gives, where later ones got 276. The link between
  the two is a guess.
- **Done when:** the cause is known, and a transfer that starts on a slower path moves to the
  cable within a second.
- **Cause:** iroh compares round trips only, and leaves a path only for one that is 5 ms quicker. On a LAN
  none is, so the first path to answer stayed. It was the 1 GbE port at the start of 2 of 3 new connections.
  A connection that the daemon keeps made it last: one gave 59 MiB/s, probably over apollo's Wi-Fi.
- **Result:** x-link has its own rule (`x-link/src/paths.rs`). Among paths with similar round trips it takes
  the local interface with the highest speed, then the largest MTU. A faster link may take 20 ms longer, and
  50 ms while it is in use, because a transfer fills its queues. Of 30 transfers of 512 MiB over 6 new
  connections all used the cable, one of them with 55 MiB over the 1 GbE port first.
- **Checked:** `tests/paths.py` has two links and dials the worse one. It covers new and kept connections, the loss
  of the better link and its return. It fails with iroh's rule.
- **Left over:** only Linux tells the speeds. Elsewhere the rule compares round trips alone. Each end looks at
  its own interfaces only, so a fast port towards a switch with a slow peer behind it counts as fast.

## LT: less latency

**LT1 · Use the daemon's connection.** L
- **Why:** this removes most of a command's time. It is how ssh gets from 162 to 18 ms. This is
  [DM2.1 and DM2.3](backlog-daemon.md), and the shell should be its first user.
- **Done when:**
  - `xsh HOST` asks the local daemon for a stream over its private socket. The daemon keeps the
    connection warm for `idle_timeout_secs`.
  - With no local daemon, `xsh` connects by itself, as now.
  - Ctrl-C, forwards, reconnecting and the audit log behave the same on both routes.
  - A local user other than the daemon's owner cannot use it.
  - The warm rows of the bar are met.
- **How it works now:** the client sends its request to the daemon's control socket, which checks the uid. The
  daemon dials as the client would, keeps the connection, and copies the stream's bytes (`src/shared.rs`). If
  the peer sends nothing within a second of a request, the daemon takes the connection for dead and dials
  again. If the daemon itself stops, running sessions reconnect on their own.
- **Measured, freya → apollo, both busy, with BW3:**

  | Median (range) | ssh | ssh, warm | xsh before | xsh, new | xsh, warm |
  |---|---|---|---|---|---|
  | `true`, ms | 162 (147–471) | 17 (9–132) | 126 (73–212) | 105 (53–190) | 16 (9–139) |
  | Login shell answers, ms | 202 (182–2026) | 58.5 (33–93) | 142 (96–259) | 138 (99–232) | 56.5 (41–90) |
  | Pipe down, MiB/s | 418 (384–454) | | 400 (357–517) | 388 (320–437) | 401 (348–449) |
  | Pipe up, MiB/s | 291 (241–322) | | 320 (266–371) | 330 (288–392) | 323 (264–374) |
  | CPU per GiB, down and up, s | 3.1, 3.8 | | 3.1, 3.6 | 3.2, 3.9 | 3.3, 3.8 |

  LT1 alone brought `true` to 34 ms. A trace then showed two waits of 20 ms while leaving (LT3) and 17 ms
  on the far side, half of it for the scope (LT4).
- **The targets of 15 and 50 ms are not met.** xsh is level with warm ssh: the ranges lie on top of each other.
  Both wait for bash, which takes 28–41 ms to start on apollo at this load.
- **Large transfers leave the kept connection.** The extra copy made pipes slower (293 and 215 MiB/s, where a
  connection of their own gave 331 and 270) and cost 0.8 s of CPU per GiB. So after 16 MiB a command without a
  terminal dials its own and goes on there, as it would after a lost connection. That takes 35–76 ms beside
  the transfer. A command that was sent a signal stays where it is, so that the signal is not lost.
- **Left out:** commands with `-L`, `-R` or `-D` keep their own connection. `xs-rs` does not use this yet (DM2.1).
- **Checked:** `tests/shell.py` passes on both routes, and its `sharing` check covers 20 clients on one
  connection, another user's access, a killed client, the end of either daemon, idle and removed peers, and
  transfers and signals while a command changes its connection.

**LT2 · A quicker first packet.** M
- **Why:** for machines without a daemon, and for the first connection. 149 of 235 ms pass before
  the first packet, and listing interfaces explains only about 10.
- **Done when:**
  - Each phase is timed from inside the program, without a tracer.
  - With a known address, the client dials at once. mDNS, interface listing and path discovery
    start beside the dial and not before it.
  - The first packet leaves within 30 ms under load.
- **Where the time went** on freya, at a load of 72, until the first packet after 54 ms:
  - **About 30 ms: a seed for random numbers.** AWS-LC times the processor to make one, the first time a process
    needs a random number. It is all processor time. The key exchange itself, with its post-quantum part, takes
    0.2 ms.
  - **About 15 ms: the list of interfaces.** iroh reads it before it lets anyone dial. freya has 19, mostly Docker's.
    The search for a router that can forward ports read the same list once more.
  - **About 5 ms:** loading the program, the settings and the sockets.
- **Done:**
  - A client's endpoint is ready before the interfaces are known (`discover_interfaces_later`, in our patched iroh).
    They are listed on a thread of their own, and the other paths follow as before. A daemon still waits for
    them, as it has to announce its addresses.
  - With `lan_only`, nobody asks the router to forward ports.
  - `xsh -v` says when the socket was there and when the first packet left.
- **Decided on 2026-12-14: the seed comes from the kernel.** `AWS_LC_SYS_NO_JITTER_ENTROPY = "1"` is set in the workspace's
  `.cargo/config.toml`. ssh gets its seed from the kernel too, and AWS-LC mixes in the processor's generator if it has
  one. The switch works for a whole build, so it also changes `xs-rs`, `xc`, `xdis`, `xv` and the others. Without it 30 ms
  cannot be met, as the seed alone takes longer. The [README](README.md#security) explains it to users. Your own Cargo overrides
  now go in `.cargo/local.toml`, as git tracks `config.toml`.
- **Result:** medians and ranges, freya → apollo, both encoding, in turns.

  | | ssh | xsh before | xsh | xsh, with the switch |
  |---|---|---|---|---|
  | First packet, ms ¹ | | 53.6 (40.8–77.5) | 38.3 (26.8–96.9) | **4.7 (3.5–10.8)** |
  | `true`, new connection, ms | 156 (140–373) | 68 (48–91) | 58 (39–80) | **21 (14–36)** |
  | Login shell answers, new connection, ms | 186 (168–320) | 98 (83–159) | 81 (65–149) | **53 (40–163)** |
  | Client's CPU for `true`, ms ¹ | 10 | 70 | 50 | 20 |

  ¹ A run of its own, with 40 of each. The kernel counts this CPU in steps of 10 ms.

  On the daemon's connection nothing changed: `true` takes 10 ms and a shell 48–52, in all three builds. Keystrokes and
  pipes are the same within their ranges.
- **Checked:** every suite passes with and without the switch, including a peer found by mDNS alone (`lan.py`) and the move to a
  faster link (`paths.py`). Not checked: macOS, and dialing through iroh's public relays.

**LT3 · Leave at once.** S
- **Done when:** `xsh` exits as soon as it has the exit status and has written the output. Closing
  the connection does not hold up the prompt.
- **Result:** the client polled its two output threads every 20 ms, usually once each after they had ended.
  It now waits for them directly, and no longer for the runtime's threads. On a connection of its own it still
  says goodbye to the peer, which takes a round trip.

**LT4 · Less to do on the far side.** S
- **Done when:**
  - The scope's 8 ms no longer delays the program, for example because a holder is kept ready or
    the scope is created over D-Bus.
  - The shell request travels with the stream's first bytes, so a session starts after one round
    trip on a warm connection.
- **The holder:** after the first session the daemon keeps one holder waiting in a scope of its own, and
  drops it after 10 quiet minutes. It uses 1.1 MiB of private memory. A burst of commands still starts holders
  the slow way.
- **One round trip, done on 2026-12-15:**
  - Before, a command asked for a stream, waited for the far side's yes, and only then sent what to run. That is two
    round trips, and on the kept connection each also crossed the local daemon twice.
  - x-link's `Connection::open_with` sends a service's first bytes right behind the request. A service that refuses
    never reads them. The far side needed no change: it reads the request, answers, and finds the start waiting.
  - Through the local daemon, the client writes its ask and the first frame in one go. The ask says how long that frame
    is (`first`), and the daemon sends it with the request. An older daemon ignores the field and carries the frame
    after its answer, as before, so old and new mix freely.
  - When the daemon finds a kept connection silent, it sends the request again on a new one, now with the start.
    The start already carried an id chosen by the client, and a second copy attaches to the session of the first.
    Two copies that arrive at the same moment now wait for each other, so the second never starts a command of its own.
  - The client knows what it will send before it connects (`Plan` in `shell/client.rs`), and so do reconnects and the
    return from a lane. `xsh --sessions` sends its list request the same way.
- **Result:** freya → apollo, both busy, over a kept connection. A trace shows the client sending its ask and the start in
  one write, then reading the far side's yes and the started session without writing in between.

  | | xsh before | xsh | ssh, warm |
  |---|---|---|---|
  | `true`, 300 runs each, median (10th–90th percentile), ms | 9.4 (7.6–13.4) | **8.8 (6.8–13.4)** | |
  | `true`, 40 runs each, median (range), ms | 9.9 (6.3–16.0) | **8.5 (6.5–17.9)** | 10.8 (7.3–24.8) |
  | Login shell answers, 40 runs each, ms | 45.4 (34.9–63.5) | 46.0 (35.9–59.5) | 39.8 (30.8–55.8) |

  The gain is small because the round trip on the cable is: 0.7 ms. What is left of a warm `true`, in a trace: about 3.5 ms
  for the client to start and read its settings, 1.4 ms until the far side's yes, 1.6 ms until the session runs, and
  1.2 ms for the command.
- **Limits:**
  - A late copy can take a session over. If a kept connection was silent for over a second and still delivers its copy
    of the start after the new connection's copy attached, the client is detached with "taken over by another client".
    That needs a far side that stalled for over a second, and then delivered the old copy after the new one.
  - Each start asks every running session of the far side whether it has this id, one after another. With many
    sessions open on a busy machine that adds up. A file per id would answer at once.
  - Warm ssh reached a login shell's prompt sooner in this run. That was so before LT4 as well, and a login shell starts
    as quickly under both. See the open questions in [tuning-notes.md](tuning-notes.md).
- **Checked:** unit tests for the first bytes (they arrive before the answer, and a refusing service ignores them) and
  for two starts of one id. Every mix of old and new client and daemon runs a command, a terminal and `--sessions`.
  All 17 suites pass, including `shared`, which restarts either daemon and kills clients while their commands start.
  Clippy is clean.

**LT5 · Keep keystrokes quick, and say what they reveal.** S
- **Why:** xsh is ahead here, partly because ssh hides typing rhythm and xsh does not.
- **Done when:** a keystroke stays under 5 ms during a copy on the same connection, not only on
  another one as measured so far. The owner decides whether xsh should hide the rhythm too, and
  the choice is documented.
- **Which copies share a connection, 2026-12-15:** almost none. A pipe through the local daemon moves to a TCP lane, or to a
  connection of its own, after 4 MiB; `xs-rs` and forwards dial their own. Only a pipe's first 4 MiB, or one with no way off,
  shares the terminal's QUIC connection. To measure that case, a test-only build kept pipes on the daemon's connection.
- **Result:** freya → apollo, both encoding, 2 GiB pipes of zeros over and over beside a terminal in raw mode, 3 rounds of 150
  keys. ssh shares one master connection; its 20 ms clock stops while other data flows.

  | Keystroke, median (90th percentile), ms | xsh, same connection | xsh, pipe on its lane | ssh, one master |
  |---|---|---|---|
  | Alone | 1.6 (3.5) | 1.7 (4.1) | 10.1 (11.8) |
  | Beside a pipe down | 3.1 (7.0) | 1.8 (5.2) | 1.8 (5.1) |
  | Beside a pipe up | 2.5 (5.5) | 1.7 (4.3) | 2.2 (6.7) |

  Under 5 ms everywhere, but about 1 ms behind ssh on a shared connection: the echo waits behind the copy's data in flight.
  A second run gave 2.4 and 2.3 ms.
- **BBR instead of cubic: dropped.** noq's BBR3 halved pipes on QUIC (about 285 against 560 MiB/s down, 165 against 475 up)
  and made keystrokes slower, alone as well (90th percentile 16 ms).
- **Typing rhythm, the owner's choice on 2026-12-15: hide it at password prompts.**
  - The holder reads the terminal's modes after each output and each input. No echo but whole lines (sudo, passwd, ssh
    passphrases, `read -s`, getpass) means a prompt; editors and pagers turn echo off too, but read each key. It tells the
    client with a QUIET frame, sent before the prompt's text.
  - There, the first key goes at once and starts a 20 ms clock. Each tick sends one PADDED frame of 30 bytes, with up to 16
    keys or none (a paste takes several). The clock stops a random 1–2 s after the last key. The holder acknowledges input
    only every 32 KiB, so nothing answers real keys alone.
  - Elsewhere keys go at once, as before. ssh hides all typing, at about 9 ms a key.
  - Old and new mix: an older client ignores QUIET, and a client sends PADDED only to a holder that said QUIET.
- **Checked:** a trace of the client at a getpass prompt shows one 30-byte frame every 20 ms (median gap 20.0 ms), going on
  1.3–2.0 s after the last key, and the password arrives whole; with an older client or far side it arrives as before. Unit
  tests for the prompt check on a real pseudo-terminal and for the frames; `shell` checks a burst and a 40-key paste at a
  `read -s` prompt. Raw-mode typing costs the same with and without LT5 (51 and 52 slow keys of 400).
- **Slow keys, found on the way and solved on 2026-12-15: a leftover test change, not the code.** The LT5 build and the
  others built from 06:11 to 06:33 still had BBR3 from the test above, which had stayed in the private build tree. With
  BBR3 about 10–20 keys in 100 echo in over 8 ms, up to 110 ms. With Cubic, which the code uses, a few in a thousand.
  - How: gdb on apollo's daemon counted 1,050 pacing holds and no congestion holds. BBR3 hands noq a pacing rate, and noq's
    pacer then waits until it may send a whole 6,500-byte packet, even for a 46-byte echo. On a typing connection BBR's rate
    is low, so the wait is 15–45 ms. Each hold came just after a spurious probe timeout (48 of 53): freya's delayed ACK, up
    to 25 ms on a busy machine, arrived after apollo's timer.
  - The LT5 timings above came from the LT4 build and a test build made before BBR3, so they stand; the two counts of 51 and
    52 slow keys do not. RS4's suites ran on Cubic.

---

## Order of work

| Step | Stories | Why then |
|---|---|---|
| 1 | TB1, BW2 | Done, apart from the rows TB1 still lacks |
| 2 | LT1, LT3, BW3, half of LT4 | Done |
| 3 | BW1 | Done. The CPU rows were met later, with RS3 and RS2 |
| 4 | RS3 | Done. The far end costs as much as sshd |
| 5 | RS6 | Done. BW1 and RS3 had fixed most of it |
| 6 | LT2 | Done |
| 7 | RS2 | Done. The bar's pipe rows are all met |
| 8 | RS5 | Done. The daemon rests |
| 9 | RS7 | Done. Each session has a share of its own |
| 10 | LT4 | Done. A session starts one round trip after the client asks |
| 11 | LT5 | Done. Keystrokes stay quick beside a copy, and password prompts hide their rhythm |
| 12 | RS4 | Done. The cipher is checked and chosen by processor; kTLS and copies are not worth it |
| 13 | TB2 | Done. Wi-Fi and an idle Pi: ahead of ssh, but costlier on the Pi |
| 14 | RS8 | Partly done. One copy fewer at every sender; the Pi is still 13–19% behind ssh with AES-GCM |

## Rules

- A change stays only if TB1 shows a gain outside the noise and no row gets worse.
- Never trade away what xsh is for: no unauthenticated work, no clear text, no session lost on a
  reconnect. QUIC's 0-RTT data can be replayed by an attacker, so a command is never sent in it.
- Profile with light tools. Full tracing pointed at the wrong cause once already.
- Check that a setting took effect before judging it. Larger packets were nearly written off here
  when none had been sent.
