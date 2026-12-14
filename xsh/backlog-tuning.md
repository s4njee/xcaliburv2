# xsh tuning backlog

Make `xsh` at least as quick as `ssh`, and use less of the machine doing it. Written 2026-12-13,
after the first runs between two real machines. [backlog-daemon.md](backlog-daemon.md) covers
what xsh does; this file covers only how fast and how cheaply. Findings that help beyond xsh are
in [tuning-notes.md](tuning-notes.md).

The hard case comes first: **freya and apollo are joined by a 10 GbE cable, and both are busy
encoding video. xsh must beat ssh there**, not only on idle machines.

## Where it stands

| Story | State, 2026-12-13 |
|---|---|
| TB1 | **Mostly done.** `bench/ssh.py` fills in the latency, pipe and encode rows |
| RS1 | **Dropped.** No gain at normal priority |
| BW2 | **Done.** Pipes are about 50% faster on the cable, with a patched iroh |
| RS6 | **Measured: xsh fails.** It slows an encode more than twice as much as ssh |

## The bar

Medians, freya → apollo, both encoding, everything at normal priority. ssh now has two columns: it
picks ChaCha20-Poly1305 by default, and is far better with AES-256-GCM. The target is to beat the
better one.

| | ssh | ssh, AES-GCM | xsh now | Target |
|---|---|---|---|---|
| `true`, new connection | 168 ms | 169 ms | 118 ms | under 80 ms |
| `true`, warm connection | 16 ms | | none exists | under 15 ms |
| Login shell answers, new connection | 208 ms | 212 ms | 159 ms | under 110 ms |
| The same, warm connection | 59 ms | | none exists | under 50 ms |
| Keystroke and its echo ¹ | 9 ms | 10 ms | 1.5 ms | stay under 5 ms |
| The same, beside another client's bulk pipe | 11 ms | 10 ms | 1.8 ms | stay under 5 ms |
| Pipe, apollo → freya ³ | 403 MiB/s | 683 MiB/s | 332 MiB/s | 700 MiB/s |
| Pipe, freya → apollo ³ | 223 MiB/s | 402 MiB/s | 309 MiB/s | 450 MiB/s |
| CPU per GiB, apollo → freya, both ends ³ | 3.0 s | 1.0 s | 2.8 s | no more than ssh |
| CPU per GiB, freya → apollo, both ends ³ | 3.2 s | 1.8 s | 3.5 s | no more than ssh |
| A 16 s encode on neo, while 512 MiB is sent from it | +1.2 s | +1.0 s | **+2.8 s** | no more than ssh |
| `-L` forward, 1 GiB ² | 397 MiB/s | | 276 MiB/s | 450 MiB/s |
| File copy, 2 GiB ⁴ | 292 MiB/s (`scp`) | 428 MiB/s | 346 MiB/s (`xs-rs`) | 450 MiB/s |
| Daemon at rest, on apollo | | | 35 MiB, about 20 wakeups/s | 15 MiB, under 1 wakeup/s |

¹ ssh sends keystrokes on a 20 ms clock on purpose, to hide typing rhythm (`ObscureKeystrokeTiming`).
xsh does not hide it. See LT5.<br>
² From the first measurements, with the clients at nice 16. Not repeated yet.<br>
³ With BW2, in a later run of 6 rounds. The load on apollo rose from 3 to 163 during it, so ranges are
wide: 218–519 MiB/s down and 115–1049 up for xsh, 174–860 and 153–572 for ssh.<br>
⁴ By the session that tunes `xs`, 6 rounds at normal priority. Its `scp` used AES-128-GCM. An earlier 517
against 282 came from clients at nice 16.

Every target is for medians, and the worst run must also beat ssh's median.

## How it was measured

- freya and apollo: Ryzen 9 7950X, 32 threads, load average 44–76, ffmpeg encodes on both (nice 9
  on freya, nice 0 on apollo). 10 GbE with MTU 9000, 9.78 Gb/s in `iperf3`.
- neo: Raspberry Pi 5, 1 GbE with MTU 1500, load about 1.3. Its client was freya, which was busy.
- `bench/ssh.py`, with contestants taking turns. On apollo 5 rounds of 1 GiB pipes, 25 runs of each
  latency row and 300 keystrokes. On neo 4 rounds of 512 MiB pipes and 6 encodes.
- Pipes carried zeros from `head` to `/dev/null`.
- The load changes by the hour: the same ssh pipe had a median of 402 MiB/s in one run and 314 in
  the next. **Compare numbers only within one table.**

**The first version of this file was wrong in places.** Its clients on freya ran at nice 16, because
the program that started them did. They waited behind the encodes far longer than a person's own
terminal would. Everything above without a ² was measured again at nice 0, and `bench/ssh.py` now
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
- **Still to do:** CPU of a client that is not named `xsh`, the `-L` and file copy rows, the versions and the cable's other traffic in the
  report, and a load of its own making.

**TB2 · The missing rows.** S
- **Done:** ssh with AES-GCM, and a 1 GbE host (neo).
- **Done when:** the bar also has Wi-Fi, and two idle machines.

## RS: use less of the machine

The epic for busy machines: xsh should need little CPU, wait little for it, and never slow the
encode more than ssh does.

**RS1 · Ask for short turns.** Dropped
- Built and measured in client, daemon and holder, then removed: see "What was tried". It may matter
  for a client that itself runs at a low priority, which is not a case worth code.

**RS2 · Fewer hand-overs.** M
- **Why:** an upload takes 50,000–75,000 time slices per GiB in the client, or one for every 14–21 KiB.
- **Done when:**
  - The client reads, encrypts and sends on one thread. It has two worker threads today, plus one
    that reads stdin.
  - Each wake-up handles as much as is ready. Frames are written together, and the program's pipe is
    enlarged from 64 KiB. Acknowledgements already wait for an eighth of a window.
  - Time slices per GiB fall by at least half on both ends.

**RS3 · Take the daemon or the holder out of the data path.** L
- **Why:** the holder costs 0.8 s of CPU per GiB and one more wait for a core. On neo it costs
  2.3–2.7 s, nearly as much as all of `sshd-session`.
- **Done when:** one of these is chosen by measurement, with sessions still surviving a daemon
  restart:
  - the holder passes the program's pipes to the daemon for as long as it is connected;
  - the daemon passes the connection's lane to the holder (BW1), which then talks to the client.

**RS4 · Cheaper bytes.** M
- **Done when:**
  - CPU per GiB is no more than ssh's on both ends.
  - AES-256-GCM is confirmed in use between machines that have it. By the code, QUIC picks it
    everywhere, also where the processor has no AES; nobody has looked at a live connection.
  - kTLS is measured on lanes. The module ships with apollo's and freya's kernel but is not loaded,
    and lanes report "kTLS off".
  - Copies between framing, QUIC and TLS are counted, and the avoidable ones removed.

**RS5 · Quiet at rest.** M
- **Why:** with no connections the daemon wakes about 20 times a second, and held 27 MiB, of
  which 8 MiB was its own memory. With BW2 it holds 35.
- **Done when:**
  - The source of the wakeups is found, and an idle daemon wakes less than once a second.
  - The daemon's memory at rest is under 15 MiB, and an idle session's holder under 5 MiB. An idle
    holder has not been measured; one moving bulk data peaks at 12–16 MiB.
  - `xshd` and `xsh` are 26 MB each. What the holder does not need is kept out of its memory.

**RS6 · Leave the encode alone.** S
- **Why:** beating ssh by taking cores from ffmpeg is no win. Today xsh fails: sending 512 MiB from
  neo stretches a 16.1 s encode to 17.3 s with ssh, 17.1 s with ssh on AES-GCM and 18.9 s with xsh.
  Over 6 rounds each, no ranges overlap.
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
- **Cost:** the larger receive buffer. The daemon on apollo holds 35 MiB after use, where it was 27.
- **Left over:** the patch has not been offered to iroh. When iroh is updated, apply it again or drop it.
  A machine that gets its first jumbo interface while `xshd` runs uses it after a restart. Only Linux
  looks for jumbo interfaces.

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
| 1 | TB1, BW2 | Done, apart from the rows TB1 still lacks |
| 2 | LT1 | The largest gain in latency, and the base for LT4 |
| 3 | BW1 | The best lead for reaching ssh with AES-GCM, but its gain is less sure since BW2 |
| 4 | RS2, RS6, LT2, LT3, BW3 | What remains once the new routes are in place |
| 5 | RS3, RS4, RS5, RS7, LT4, LT5, TB2 | Cost per byte, quiet at rest, and the other networks |

RS2 and RS3 come after BW1 because it changes what there is to remove.

## Rules

- A change stays only if TB1 shows a gain outside the noise and no row gets worse.
- Never trade away what xsh is for: no unauthenticated work, no clear text, no session lost on a
  reconnect. QUIC's 0-RTT data can be replayed by an attacker, so a command is never sent in it.
- Profile with light tools. Full tracing pointed at the wrong cause once already.
- Check that a setting took effect before judging it. Larger packets were nearly written off here
  when none had been sent.
