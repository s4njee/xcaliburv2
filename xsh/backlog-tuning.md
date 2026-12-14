# xsh tuning backlog

Make `xsh` at least as quick as `ssh`, and use less of the machine doing it. Written 2026-12-13,
after the first runs between two real machines. [backlog-daemon.md](backlog-daemon.md) covers
what xsh does; this file covers only how fast and how cheaply.

The hard case comes first: **freya and apollo are joined by a 10 GbE cable, and both are busy
encoding video. xsh must beat ssh there**, not only on idle machines.

## The bar

"Now" was measured on freya → apollo under the encoding load. "Target" is for the same conditions.

| | ssh | xsh now | Target |
|---|---|---|---|
| `true`, new connection | 165 ms | 143 ms | under 80 ms |
| `true`, warm connection | 18 ms | none exists | under 15 ms |
| Login shell answers its first command, new connection | 209 ms | 180 ms | under 110 ms |
| The same, warm connection | 54 ms | none exists | under 50 ms |
| Keystroke and its echo | 21 ms ¹ | 2.5 ms | stay under 5 ms, also during a copy |
| Pipe, apollo → freya | 436 MiB/s | 244 MiB/s | 500 MiB/s |
| Pipe, freya → apollo | 295 MiB/s | 142 MiB/s | 350 MiB/s |
| `-L` forward, 1 GiB | 397 MiB/s | 276 MiB/s | 450 MiB/s |
| File copy, 2 GiB | 282 MiB/s (`scp`) | 517 MiB/s (`xs-rs`) | keep the lead |
| CPU per GiB piped, both ends | about 3–4 s ² | 5–6.5 s | no more than ssh |
| Daemon at rest | | 27 MiB, about 20 wakeups/s | 15 MiB, under 1 wakeup/s |

¹ ssh sends keystrokes on a 20 ms clock on purpose, to hide typing rhythm (`ObscureKeystrokeTiming`).
xsh does not hide it. See LT5.<br>
² An estimate. Other ssh traffic was using the cable, and its CPU had to be subtracted.

Every target is for medians, and the worst run must also beat ssh's median. Today xsh varies far
more than ssh: 58–232 MiB/s in one set of runs where ssh stayed within 400–433.

## How it was measured

- Both machines: Ryzen 9 7950X, 32 threads, load average 45–100, four ffmpeg encodes each (nice 9
  on freya, nice 0 on apollo). 10 GbE, MTU 9000. `iperf3` got 9.78 Gb/s, so the cable is not the
  limit.
- Release builds of 2026-12-13, with `lan_only = true`. Runs alternated between xsh and ssh.
- ssh used its default cipher, ChaCha20-Poly1305. AES-GCM is faster on these processors, so it
  still has to be compared (TB2).
- Pipes carried zeros from `head` to `/dev/null`.
- Bulk rows have 3–4 runs each and latency rows 12–20. The load changed during the day, so compare
  numbers only within one table.
- **Nothing has been measured on idle machines yet.**

## What the measurements say

### Bulk data is waiting for a core

Per GiB piped. "Waiting" is time when the process was ready to run and no core was free, from
`/proc/PID/schedstat`.

| | CPU | Waiting | Time slices |
|---|---|---|---|
| Upload: `xsh` client | 3.0 s | **9.8 s** | 67,700 |
| Upload: `xshd serve` | 2.7 s | 2.3 s | 50,700 |
| Upload: session holder | 0.9 s | 0.6 s | 27,900 |
| Upload: `ssh` client ² | 2.3 s | 1.7 s | 24,700 |
| Upload: `sshd-session` ² | 2.7 s | 0.8 s | 32,800 |
| Download: `xsh` client | 2.1 s | **4.6 s** | 22,100 |
| Download: `xshd serve` | 2.2 s | 2.1 s | 27,000 |
| Download: session holder | 0.8 s | 0.6 s | 15,700 |
| Download: `ssh` client ² | 2.0 s | 1.2 s | 12,000 |
| Download: `sshd-session` ² | 2.3 s | 0.8 s | 34,200 |

² Not corrected for the other ssh traffic, so ssh's real figures are lower.

No xsh process used as much as 60% of a core. ssh's packets, acknowledgements and retransmissions
are handled by the kernel as they arrive. QUIC does that work in the process, so each step waits
its turn behind ffmpeg. Data also crosses one more process than with ssh: program → pipe → holder →
Unix socket → daemon → QUIC → client.

### A command waits before it sends anything

With light tracing, `xsh apollo true` took 235 ms. The first packet left at 149 ms, the last at
229 ms. About two thirds of the time is therefore spent on the client's own machine, in setting up
an endpoint that the local daemon already has. On apollo, the systemd scope costs 8 ms and a login
shell's start-up files 28 ms.

### What was tried

| Change | Result |
|---|---|
| The client asks for 0.1 ms scheduler slices (`chrt -o -T 100000 0`) | **Upload 141 → 206 MiB/s**, with ranges that barely overlap. `true` 141 → 107 ms, with overlap. ssh gained nothing |
| QUIC packets up to 8952 bytes, where the default stops at 1452 | Download 108 → 165 MiB/s. Ranges overlap. Upload unchanged |
| QUIC stream windows of 8 and 32 MiB, where the default is 1.25 MiB | No gain. Not the limit on this cable |
| Skipping NetworkManager lookups, and listing the 20 interfaces once | About 10 ms of 143, within the noise. A full trace made this look like the main cost, because tracing slows every system call |
| Looking for lost packets | None dropped at either socket, and 5–7% overhead on the cable |

---

## TB: a benchmark to trust

**TB1 · One command that fills in the bar.** S
- **Why:** these numbers came from throwaway scripts, under a load nobody controlled.
- **Done when:**
  - `xsh/bench/ssh.py HOST` alternates xsh and ssh and reports every row of the bar: median, range,
    CPU, waiting, time slices and peak memory, on both ends.
  - It separates its own processes from other ssh traffic, and records the load, the cable's other
    traffic and the versions.
  - It can make the load itself (a fixed number of ffmpeg encodes) so that runs can be compared.

**TB2 · The missing rows.** S
- **Done when:** the bar has idle machines, a 1 GbE host, Wi-Fi, and ssh with AES-GCM. The targets
  then apply to ssh at its best cipher.

## RS: use less of the machine

The epic for busy machines: xsh should need little CPU, wait little for it, and never slow the
encode more than ssh does.

**RS1 · Ask for short turns.** S
- **Why:** the cheapest large gain so far, tested on the client only. Linux gives a process with a
  short slice its turn sooner, without a larger share and without privileges.
- **Done when:**
  - The client, the daemon and the holder set a slice with `sched_setattr`. Older kernels ignore it.
  - Programs started in a session get the default back. A shell must not pass it on to a build.
  - 0.1, 0.5 and 1 ms are compared on both ends, including what each does to the encode (RS6).

**RS2 · Fewer hand-overs.** M
- **Why:** an upload takes 67,700 time slices per GiB in the client, or one for every 16 KiB.
- **Done when:**
  - The client reads, encrypts and sends on one thread. It has two worker threads today, plus one
    that reads stdin.
  - Each wake-up handles as much as is ready. Frames are written together, and the program's pipe is
    enlarged from 64 KiB. Acknowledgements already wait for an eighth of a window.
  - Time slices per GiB fall by at least half on both ends.

**RS3 · Take the daemon or the holder out of the data path.** L
- **Why:** the holder costs 0.8 s of CPU per GiB and one more wait for a core.
- **Done when:** one of these is chosen by measurement, with sessions still surviving a daemon
  restart:
  - the holder passes the program's pipes to the daemon for as long as it is connected;
  - the daemon passes the connection's lane to the holder (BW1), which then talks to the client.

**RS4 · Cheaper bytes.** M
- **Done when:**
  - CPU per GiB is no more than ssh's on both ends.
  - AES-256-GCM is confirmed in use between machines that have it.
  - kTLS is measured on lanes. The module ships with apollo's and freya's kernel but is not loaded,
    and lanes report "kTLS off".
  - Copies between framing, QUIC and TLS are counted, and the avoidable ones removed.

**RS5 · Quiet at rest.** M
- **Why:** with no connections the daemon wakes about 20 times a second, and holds 27 MiB, of
  which 8 MiB is its own memory.
- **Done when:**
  - The source of the wakeups is found, and an idle daemon wakes less than once a second.
  - The daemon's memory at rest is under 15 MiB, and an idle session's holder under 5 MiB. An idle
    holder has not been measured; one moving bulk data peaks at 12–16 MiB.
  - `xshd` and `xsh` are 26 MB each. What the holder does not need is kept out of its memory.

**RS6 · Leave the encode alone.** S
- **Why:** beating ssh by taking cores from ffmpeg is no win, and the cost is unmeasured.
- **Done when:** the benchmark encodes a fixed clip during a transfer, and the encode slows no more
  with xsh than with ssh for the same data.

**RS7 · A fair share under systemd.** S
- **Done when:**
  - `xsh.service` and `xsh.slice` have CPU weights chosen by measurement, so keystrokes stay under
    5 ms when a session itself runs an encode.
  - An encode started from an `xsh` session gets the same share as one started over ssh.

## BW: match ssh in bulk

**BW1 · Pipes and forwards over a TCP lane.** L
- **Why:** the strongest lead. `xs-rs` already sends its data over authenticated TLS lanes on TCP
  and reached 517 MiB/s on these busy machines, where pipes through QUIC reached 142–244. With TCP
  the kernel does the work that now waits for a core.
- **Done when:**
  - A command without a terminal, and a `-L`, `-R`, `-D` or `-W` connection, moves to a lane once
    it has carried a few MiB. Short ones never pay for the lane's handshake.
  - Terminals stay on QUIC, where they roam and keep their priority.
  - Offsets and acknowledgements still hold, so a broken lane falls back to QUIC and nothing is
    lost or repeated. The survival tests run on both routes.
  - The bar's pipe and forward rows are met.

**BW2 · Larger packets where the path allows.** S
- **Why:** possibly 50% on downloads. The cable takes 9000 bytes and QUIC stops at 1452.
- **Done when:** path discovery goes up to the interface's MTU, TB1 confirms the gain, and a path
  with a smaller MTU in the middle still works (`tests/netem.py`).

**BW3 · The best path, soon.** S
- **Why:** the first `xsh ping` reported apollo's Wi-Fi address and not the cable, and the first
  1 GiB forward got 99 MiB/s, about what 1 GbE gives, where later ones got 276. The link between
  the two is a guess.
- **Done when:** the cause is known, and a transfer that starts on a slower path moves to the
  cable within a second.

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

**LT2 · A quicker first packet.** M
- **Why:** for machines without a daemon, and for the first connection. 149 of 235 ms pass before
  the first packet, and listing interfaces explains only about 10.
- **Done when:**
  - Each phase is timed from inside the program, without a tracer.
  - With a known address, the client dials at once. mDNS, interface listing and path discovery
    start beside the dial and not before it.
  - The first packet leaves within 30 ms under load.

**LT3 · Leave at once.** S
- **Done when:** `xsh` exits as soon as it has the exit status and has written the output. Closing
  the connection does not hold up the prompt. How long that takes today is not yet known.

**LT4 · Less to do on the far side.** S
- **Done when:**
  - The scope's 8 ms no longer delays the program, for example because a holder is kept ready or
    the scope is created over D-Bus.
  - The shell request travels with the stream's first bytes, so a session starts after one round
    trip on a warm connection.

**LT5 · Keep keystrokes quick, and say what they reveal.** S
- **Why:** xsh is ahead here, partly because ssh hides typing rhythm and xsh does not.
- **Done when:** a keystroke stays under 5 ms during a copy on the same connection, not only on
  another one as measured so far. The owner decides whether xsh should hide the rhythm too, and
  the choice is documented.

---

## Order of work

| Step | Stories | Why then |
|---|---|---|
| 1 | TB1, RS1, BW2 | A day or two. A measured gain from a few lines, and a benchmark to prove the rest |
| 2 | LT1 | The largest gain in latency, and the base for LT4 |
| 3 | BW1 | The largest gain in bulk speed, and the only lead that clearly beats ssh |
| 4 | RS2, RS6, LT2, LT3, BW3 | What remains once the new routes are in place |
| 5 | RS3, RS4, RS5, RS7, LT4, LT5, TB2 | Cost per byte, quiet at rest, and the other networks |

RS2 and RS3 come after BW1 because it changes what there is to remove.

## Rules

- A change stays only if TB1 shows a gain outside the noise and no row gets worse.
- Never trade away what xsh is for: no unauthenticated work, no clear text, no session lost on a
  reconnect. QUIC's 0-RTT data can be replayed by an attacker, so a command is never sent in it.
- Profile with light tools. Full tracing pointed at the wrong cause once already.
