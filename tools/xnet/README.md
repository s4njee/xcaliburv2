# xnet

Read-only network monitoring and link diagnostics for xcalibur. `xnet` shows who is using
the network on this machine, measures how fast a link to another machine is and what limits
it, and probes the path to a host. It needs no root: it reads what an ordinary user may read,
shows how many processes were unreadable, and lists every check it could not perform instead
of reporting a zero.

Linux is the reference platform: the traffic view uses `sock_diag` and path probes use
unprivileged ICMP sockets there, and link diagnostics use procfs/sysfs/ethtool. On macOS the
traffic view and interface rates also work through the built-in `netstat`, `ps` and `lsof`
tools as an ordinary user, and link tests run with the macOS-specific diagnostics listed as
unavailable. Path probes remain Linux-only.

## Build and run

From the xcalibur workspace:

```sh
cargo run --locked -p xnet                 # live traffic table (one sample on a pipe)
cargo run --locked -p xnet -- --json       # one traffic report as JSON
cargo run --locked -p xnet -- --help
cargo run --locked -p xnet -- test apollo
cargo run --locked -p xnet -- path example.com
```

## Traffic view (XNET-1)

With no subcommand, `xnet` samples TCP sockets and joins them to their owning processes.
On Linux it uses `sock_diag` (the shared `x-sockets` reader) and `/proc/PID/fd` owners joined
by inode. On macOS it uses the built-in `netstat -anv -p tcp` rx/tx counters and owning PID,
`ps -o lstart` for a stable process start identity, and `lsof -nP -F pcnT -iTCP` for complete
IPv6 endpoints where `netstat` abbreviates them; listening and `TIME_WAIT` sockets are
excluded. In both cases a process is identified by PID **and** start time, so a reused PID
never merges two processes' traffic; a shared Linux socket is listed for each holder and its
bytes are charged once, and sockets without a readable owner are counted and left in the
remainder.

On a terminal it redraws a live table every `--interval` seconds (default 1) until Ctrl-C.
On a pipe, or with `--once` or `--samples N`, it prints one or more static samples, so scripts
and tests get predictable output.

Columns are the process (`name`, `PID`), download and upload rates, TCP connection count and
peer addresses. The table is the dark theme from xxplorer's Blackbird design
(`xxplorer/crates/xx-ui/src/theme.rs`, `design/ds/blackbird/tokens.json`): app background
`#101214`, striped alternate rows `#121417`, chrome header/status bars `#15181b`, panels
`#0e1012`, amber accent `#f59e0b`, primary text `#e8eaed`, muted `#9aa0a7`, cyan upload rates
`#22d3ee`, green download rates `#5ecb77`, warning `#c9a86a` and error `#e0705a`. `--color`,
`NO_COLOR`, `CLICOLOR`, `TERM` and `XCAL_COLORS` follow the suite's `x-term` rules.

How to read the table:

- **Link total** in the header is the sum of interface rates from `/proc/net/dev` (Linux) or
  `netstat -ibn` (macOS). It includes
  connections that open and close between polls, which process rows cannot see.
- **Process rows** use `sock_diag` TCP byte counters. A rate with no baseline or a reset
  counter is shown as `unknown` (`null` in JSON), never as zero; a measured idle rate is
  `0 B/s`. A row marked `*` had at least one connection lacking a baseline.
- **`other users and UDP`** is the remainder: interface total minus attributed TCP. It includes
  other users' processes (whose `/proc/PID/fd` is unreadable), UDP and **QUIC** (browsers,
  `xsh`), and unreadable processes. If the counter sets change between samples, rates are
  unknown rather than guessed.
- The footer says how many processes could not be read. Running as root reads more of them.
- Reverse DNS (`--names`) sends PTR queries to the configured resolver
  (`/etc/resolv.conf`, or `XNET_RESOLV_CONF`). Without `--names`, no lookup is made, because a
  PTR query tells a DNS server what you are connected to. Lookups are cached for the run.

`xnet --json` writes one report:

```json
{
  "processes": [
    {
      "pid": 4242, "start_time": 123456, "process": "firefox",
      "download_bytes_per_second": 2097152.0, "upload_bytes_per_second": 40960.0,
      "partial": false, "connections": 6,
      "peers": [{"address": "203.0.113.5"}]
    }
  ],
  "interface_total": {"download_bytes_per_second": 3145728.0, "upload_bytes_per_second": 102400.0},
  "unattributed": {"download_bytes_per_second": 1048576.0, "upload_bytes_per_second": 61440.0},
  "unreadable_processes": 12
}
```

A resolved peer carries an additional `name` field. `xnet --interfaces` shows per-interface
rates instead (with `--json`, the original array of `interface`,
`receive_bytes_per_second` and `send_bytes_per_second` rows; missing/reset rates are `null`).
Each interface stays a separate row so virtual interfaces are not double-counted in that
view.

## Link test (XNET-2, XNET-3)

`xnet test HOST` measures throughput in both directions:

- `HOST` is resolved through `hosts.toml` (`x-hosts`), as `xtop` does: a host without `ssh` is
  this machine, `localhost`/`127.0.0.1` are local, a host with `transport = "xsh"` uses `xsh`
  and everything else uses `ssh` with the suite's shared private config. The peer command is
  `xnet __peer` on the remote machine, so `xnet` must be installed there.
- The peer runs only for this run: it binds an ephemeral port, accepts only connections that
  present a random per-run token in the handshake, and exits on completion, control
  disconnect, or when its stdin closes (ssh/xsh teardown). Nothing is left running.
- Four phases share the duration (ten seconds by default): download and upload with one
  stream, then download and upload with `--streams N` (default 4). With `--streams 1` there
  are two phases. Each phase reports receiver-counted bytes, throughput, process CPU at both
  ends, and response time (median and 95th percentile) from small PING/PONG probes on a
  separate TCP connection while the link is being filled.
- Before any test traffic, a preflight line states the phases and how much data may be sent.
  With `--limit RATE` the cap is exact enough to budget: bare `K`/`M`/`G` are bits per second
  as with `iperf3 -b` (`100M` = 100,000,000 bit/s), while `10MB/s` and `1MiB/s` are bytes per
  second. Without `--limit`, the estimate uses the local adapter speed when known and says
  when it is unknown.
- A scheduling-class check reads nice and policy from `/proc/PID/stat` at both ends and
  warns when either end is below normal priority (for example nice > 0 or `SCHED_IDLE`), as
  recorded in `tools/xsh/tuning-notes.md`.

After the phases, `test` reports what limited the link, with measured numbers at both ends:

| Check | Source (Linux) |
|---|---|
| adapter speed, duplex, MTU, state | `/sys/class/net/<if>/…`, falling back to `ethtool` |
| path MTU | `getsockopt(IP_MTU / IPV6_MTU)` on the control connection |
| Wi-Fi signal and quality | `/proc/net/wireless` (or "wired" when not a Wi-Fi interface) |
| loss and retransmits | TCP `OutSegs`/`RetransSegs` from `/proc/net/snmp` and interface drops/errors from `/proc/net/dev` over the test |
| CPU saturation | `/proc/stat` overall and busiest core, plus each end's process CPU |
| adapter offloads | `ethtool -k <if>`; features that are off are listed |

Checks whose sources are unavailable are listed under "unavailable checks" and in JSON under
`diagnostics.unavailable`; they never count as healthy or zero. Findings with `warning` status
also become top-level warnings. `--json` writes the report to stdout while preflight and
progress go to stderr.

Throughput was validated against `iperf3` on an idle 5 Gbit/s shaped link: three default
10-second `xnet` runs measured 4.990–4.993 Gbit/s across all phases, matching `iperf3`'s
4.99 Gbit/s within 0.1%. See [`docs/iperf3-validation.md`](docs/iperf3-validation.md) for the
commands and measurements.

`xnet test --hosts SELECTOR` (XNET-5) resolves a `x-hosts` selector such as `@lan`, lists every
unordered pair, prints the estimated total runtime (pairs × duration, plus connection setup),
and asks for confirmation before testing pairs one at a time. `--yes` skips the prompt. A pair
involving this machine runs a local client; a pair of two remote machines starts the peer on
the second and launches the client on the first over ssh/xsh. A pair that fails is reported as
its own row and gives exit status 1.

## Path diagnostics (XNET-4)

`xnet path HOST` probes each hop with ICMP echo requests using unprivileged datagram ICMP
sockets (`SOCK_DGRAM`, `IPPROTO_ICMP`/`IPPROTO_ICMPV6`) where the kernel permits them
(`net.ipv4.ping_group_range` on Linux). It uses no raw socket and needs no root. Time-exceeded
notices are read from the socket error queue (`IP_RECVERR`).

For each hop it prints address, loss, received/sent, best/avg/worst/last RTT. Loss at an
intermediate hop that does not persist to later hops (especially the destination) is
explained as likely ICMP rate limiting rather than path loss, because routers often
deprioritise ICMP replies. Exit status is 0 when the destination answers, 1 when it does not,
68 for an unknown host and 69 when unprivileged ICMP sockets are not permitted (with the
reason and `ping_group_range` value).

## XNET-6 kernel-access decision and other things deliberately not done

XNET-6 is closed as deferred for xnet 0.1: `xnet` stays unprivileged and adds no setuid/root
helper. Per-process attribution needs the same kind of kernel access (or privileged helper)
as a trial of its own and the backlog's owner decision (§9 question 3). Until the owner
approves that access, UDP and QUIC bytes stay clearly in the **other users and UDP** remainder
row (labeled as including QUIC); `xnet` does not guess per-process UDP numbers.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success, or a `--hosts` confirmation was declined |
| 1 | Some pairs failed, or `path` did not reach the destination |
| 2 | Usage error |
| 20 | Interrupted |
| 68 | Host could not be resolved |
| 69 | Unavailable: unsupported platform, unprivileged ICMP not permitted, or a peer could not be reached |
| 78 | `hosts.toml` missing or invalid |

Other failures use the suite's standard I/O exit codes from `x-term`.

## Environment

- `XCAL_HOSTS` — alternative `hosts.toml`; `XCAL_SSH` — ssh program for `x-hosts`.
- `XNET_PROC` — alternative procfs root for interface/traffic sampling.
- `XNET_RESOLV_CONF` — alternative `resolv.conf` for `--names`.
- `NO_COLOR`, `CLICOLOR`, `CLICOLOR_FORCE`, `COLORTERM`, `XCAL_COLORS`, `XCAL_THEME` — colour
  selection shared by xcalibur tools.

See `plan.md` for milestones and `man/xnet.1` for the generated manual page.
